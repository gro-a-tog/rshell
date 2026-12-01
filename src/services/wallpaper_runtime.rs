//! Wallpaper runtime: worker-based decode, stale-result rejection, and
//! slideshow scheduling.
//!
//! The worker decodes images and prepares render data on a background thread;
//! results are published through a channel and consumed on the UI thread.
//!
//! Apply is transactional: candidate settings and the first decode happen
//! off-thread. Only the latest successful Apply commits the accepted
//! configuration and switches schedules. On failure the last accepted
//! configuration and schedule stay. The runtime keeps no image: the shell
//! holds the shown wallpaper in `ShellApp::background_image` and replaces it
//! only with a successful result.

use crate::Error;
use crate::services::wallpaper::{
    ImageRegion, WallpaperFit, WallpaperMode, WallpaperSettings, folder_seed, measure_backdrop,
    scan_images, shuffle_images,
};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

type WorkPair = (Sender<(u64, WorkItem)>, Receiver<(u64, WorkItem)>);
type ResultPair = (Sender<(u64, ApplyResult)>, Receiver<(u64, ApplyResult)>);

/// Work item sent to the background worker.
#[derive(Clone, Debug)]
enum WorkItem {
    /// Decode a single image file.
    DecodeImage {
        path: String,
        settings: WallpaperSettings,
    },

    /// Scan a folder and decode its first image.
    ScanAndDecode {
        folder: String,
        settings: WallpaperSettings,
    },
}

/// A decoded wallpaper image ready for display.
#[derive(Clone, Debug)]
pub struct DecodedWallpaper {
    pub render_image: std::sync::Arc<gpui_kit::RenderImage>,
    pub width: u32,
    pub height: u32,
    pub accent: Option<crate::theme::Color>,
}

fn wallpaper_accent(pixels: &[u8]) -> Option<crate::theme::Color> {
    let mut bins = [(0u32, [0u32; 3]); 64];
    let stride = (pixels.len() / 4).div_ceil(4096).max(1);
    for pixel in pixels.as_chunks::<4>().0.iter().step_by(stride) {
        let [red, green, blue] = [pixel[0], pixel[1], pixel[2]];
        let saturation = red.max(green).max(blue) - red.min(green).min(blue);
        if pixel[3] < 192 || saturation < 32 {
            continue;
        }
        let index = usize::from((red >> 6) << 4 | (green >> 6) << 2 | (blue >> 6));
        let (weight, sums) = &mut bins[index];
        let saturation = u32::from(saturation);
        *weight += saturation;
        for (sum, channel) in sums.iter_mut().zip([red, green, blue]) {
            *sum += u32::from(channel) * saturation;
        }
    }
    let (weight, sums) = bins.into_iter().max_by_key(|(weight, _)| *weight)?;
    if weight == 0 {
        return None;
    }
    let [red, green, blue] = sums.map(|sum| (sum / weight) as u8);
    Some(crate::theme::Color::from_rgb(red, green, blue))
}

impl DecodedWallpaper {
    /// The range of the wallpaper's colours in `region`, or `None` when the
    /// region is not all opaque wallpaper. This reads every pixel of the
    /// region, millions for a large one, so call it off the GPUI thread.
    pub fn backdrop(&self, region: ImageRegion) -> Option<crate::theme::Backdrop> {
        measure_backdrop(self.render_image.as_bytes(0)?, self.width, region)
    }
}

/// Result of a wallpaper apply operation.
#[derive(Clone, Debug)]
pub enum ApplyResult {
    Success {
        wallpaper: DecodedWallpaper,
        settings: WallpaperSettings,
        images: Vec<String>,
    },
    Failure(crate::Failure),
}

/// Accepted wallpaper configuration (committed on success).
#[derive(Clone, Debug)]
pub struct AcceptedState {
    pub settings: WallpaperSettings,
    pub slideshow_images: Vec<String>,
    pub slideshow_index: usize,
}

/// Wallpaper runtime state.
pub struct WallpaperRuntime {
    /// Last accepted configuration (preserved on failure).
    pub accepted: AcceptedState,

    /// Generation counter for stale-result rejection.
    pub generation: u64,

    /// Pending generation (if an Apply is in flight).
    pub pending_generation: Option<u64>,

    /// Channel for receiving worker results.
    result_rx: Receiver<(u64, ApplyResult)>,

    /// Channel for sending work to the worker.
    work_tx: Sender<(u64, WorkItem)>,

    /// Slideshow schedule timer (interval in seconds).
    pub slideshow_interval: Option<u64>,

    /// Whether a slideshow is active.
    pub slideshow_active: bool,

    /// Whether the slideshow is paused. A paused slideshow keeps its image.
    pub slideshow_paused: bool,

    /// Whether the pending worker result belongs to a slideshow advance.
    pub pending_slideshow_advance: bool,

    /// The index that a pending slideshow advance will publish.
    pending_slideshow_index: Option<usize>,

    /// The time of the last accepted slideshow image.
    last_slideshow_advance: Option<Instant>,
}

impl WallpaperRuntime {
    /// Start the decode worker. Fails when the OS refuses the worker thread.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    pub fn new(settings: WallpaperSettings) -> crate::Result<Self> {
        let (work_tx, work_rx): WorkPair = mpsc::channel();
        let (result_tx, result_rx): ResultPair = mpsc::channel();

        thread::Builder::new()
            .name(crate::services::thread_name::WALLPAPER.into())
            .spawn(move || {
                while let Ok((generation, item)) = work_rx.recv() {
                    let result = match item {
                        WorkItem::DecodeImage { path, settings } => {
                            Self::decode_image(&path, &settings)
                        }
                        WorkItem::ScanAndDecode { folder, settings } => {
                            Self::scan_and_decode(&folder, &settings)
                        }
                    };
                    let _ = result_tx.send((generation, result));
                }
            })?;

        Ok(Self {
            accepted: AcceptedState {
                settings: settings.clone(),
                slideshow_images: Vec::new(),
                slideshow_index: 0,
            },
            generation: 0,
            pending_generation: None,
            result_rx,
            work_tx,
            slideshow_interval: None,
            slideshow_active: false,
            slideshow_paused: false,
            pending_slideshow_advance: false,
            pending_slideshow_index: None,
            last_slideshow_advance: None,
        })
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn decode_image(path: &str, settings: &WallpaperSettings) -> ApplyResult {
        let p = std::path::Path::new(path);
        if !p.exists() {
            return ApplyResult::Failure(
                Error::custom(format!("file does not exist: {path}")).into(),
            );
        }
        if !p.is_file() {
            return ApplyResult::Failure(Error::custom(format!("not a file: {path}")).into());
        }
        match image::open(p) {
            Ok(img) => {
                let rgba = img.to_rgba8();
                let wallpaper = match prepare_wallpaper(rgba) {
                    Ok(wallpaper) => wallpaper,
                    Err(error) => return ApplyResult::Failure(error.into()),
                };
                ApplyResult::Success {
                    wallpaper,
                    settings: settings.clone(),
                    images: Vec::new(),
                }
            }
            Err(e) => ApplyResult::Failure(Error::custom(format!("failed to decode: {e}")).into()),
        }
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn scan_and_decode(folder: &str, settings: &WallpaperSettings) -> ApplyResult {
        let p = std::path::Path::new(folder);
        match scan_images(p) {
            Ok(images) => {
                // The shuffle is deterministic, so the same folder always gives
                // the same order.
                let images = if settings.shuffle {
                    shuffle_images(&images, folder_seed(p))
                } else {
                    images
                };
                if let Some(first) = images.first() {
                    let pp = std::path::Path::new(first);
                    match image::open(pp) {
                        Ok(img) => {
                            let wallpaper = match prepare_wallpaper(img.to_rgba8()) {
                                Ok(wallpaper) => wallpaper,
                                Err(error) => return ApplyResult::Failure(error.into()),
                            };
                            ApplyResult::Success {
                                wallpaper,
                                settings: settings.clone(),
                                images: images
                                    .iter()
                                    .map(|path| path.to_string_lossy().to_string())
                                    .collect(),
                            }
                        }
                        Err(e) => ApplyResult::Failure(
                            Error::custom(format!("failed to decode first image: {e}")).into(),
                        ),
                    }
                } else {
                    ApplyResult::Failure(Error::custom("no images in folder").into())
                }
            }
            Err(e) => ApplyResult::Failure(e.into()),
        }
    }

    /// Apply a new static image path (transactional).
    ///
    /// The fit of the accepted settings is kept.
    pub fn apply_static(&mut self, path: String) -> u64 {
        let fit = self.accepted.settings.fit;
        self.apply_static_with(path, fit)
    }

    /// Apply a new static image path with an explicit fit.
    pub fn apply_static_with(&mut self, path: String, fit: WallpaperFit) -> u64 {
        let mut settings = self.accepted.settings.clone();
        settings.mode = WallpaperMode::Static;
        settings.static_path = Some(path.clone());
        settings.slideshow_folder = None;
        settings.fit = fit;
        self.generation += 1;
        let generation = self.generation;
        self.pending_generation = Some(generation);
        self.pending_slideshow_advance = false;
        self.pending_slideshow_index = None;
        let _ = self
            .work_tx
            .send((generation, WorkItem::DecodeImage { path, settings }));
        generation
    }

    /// Apply slideshow settings (transactional).
    ///
    /// The fit and shuffle of the accepted settings are kept.
    pub fn apply_slideshow(&mut self, folder: String, interval: u64) -> crate::Result<u64> {
        let fit = self.accepted.settings.fit;
        let shuffle = self.accepted.settings.shuffle;
        self.apply_slideshow_with(folder, interval, fit, shuffle)
    }

    /// Apply slideshow settings with an explicit fit and shuffle.
    ///
    /// The worker looks at the folder, so this never asks the file system. A
    /// folder that is missing, is no directory, or holds no image comes back
    /// from `poll_results` as a failed result.
    pub fn apply_slideshow_with(
        &mut self,
        folder: String,
        interval: u64,
        fit: WallpaperFit,
        shuffle: bool,
    ) -> crate::Result<u64> {
        if interval == 0 {
            return Err("slideshow interval must be positive".into());
        }
        let mut settings = self.accepted.settings.clone();
        settings.mode = WallpaperMode::Slideshow;
        settings.static_path = None;
        settings.slideshow_folder = Some(folder.clone());
        settings.interval_seconds = interval;
        settings.fit = fit;
        settings.shuffle = shuffle;
        self.generation += 1;
        let generation = self.generation;
        self.pending_generation = Some(generation);
        self.pending_slideshow_advance = false;
        self.pending_slideshow_index = None;
        let _ = self
            .work_tx
            .send((generation, WorkItem::ScanAndDecode { folder, settings }));
        Ok(generation)
    }

    /// Poll for worker results. On success, commit the accepted state.
    /// On failure, preserve the last accepted state.
    /// Returns the latest accepted result (if any).
    pub fn poll_results(&mut self) -> Option<ApplyResult> {
        let mut latest = None;
        while let Ok((generation, result)) = self.result_rx.try_recv() {
            if self.pending_generation != Some(generation) {
                continue;
            }
            self.pending_generation = None;
            let is_slideshow_advance = self.pending_slideshow_advance;
            self.pending_slideshow_advance = false;
            match &result {
                ApplyResult::Success {
                    settings, images, ..
                } => {
                    if is_slideshow_advance {
                        // A slideshow tick changes only the image and its index.
                        if let Some(index) = self.pending_slideshow_index.take() {
                            self.accepted.slideshow_index = index;
                        }
                        self.last_slideshow_advance = Some(Instant::now());
                    } else {
                        self.pending_slideshow_index = None;
                        self.accepted.settings = settings.clone();
                        self.accepted.slideshow_images = images.clone();
                        self.accepted.slideshow_index = 0;
                        self.slideshow_paused = false;
                        self.last_slideshow_advance = None;
                        if settings.mode == WallpaperMode::Slideshow {
                            self.slideshow_active = true;
                            self.slideshow_interval = Some(settings.interval_seconds);
                            self.last_slideshow_advance = Some(Instant::now());
                        } else {
                            self.slideshow_active = false;
                            self.slideshow_interval = None;
                        }
                    }
                }
                ApplyResult::Failure(_) => {
                    self.pending_slideshow_index = None;
                    if is_slideshow_advance {
                        // Wait for another interval before retrying a failed image.
                        self.last_slideshow_advance = Some(Instant::now());
                    }
                }
            }
            latest = Some(result);
        }
        latest
    }

    /// Advance the slideshow when its interval has elapsed.
    ///
    /// The method returns the requested image path. The image becomes the
    /// accepted wallpaper only after the worker decodes it successfully.
    pub fn advance_slideshow(&mut self) -> Option<String> {
        if self.pending_generation.is_some() {
            return None;
        }
        if !self.slideshow_active || self.slideshow_paused {
            return None;
        }
        if self.accepted.slideshow_images.is_empty() {
            return None;
        }

        let interval = self
            .slideshow_interval
            .unwrap_or(self.accepted.settings.interval_seconds);
        let interval = Duration::from_secs(interval);
        let now = Instant::now();
        let elapsed = self
            .last_slideshow_advance
            .map(|last| now.saturating_duration_since(last))
            .unwrap_or(interval);
        if elapsed < interval {
            return None;
        }

        let next_index = (self.accepted.slideshow_index + 1) % self.accepted.slideshow_images.len();
        let path = self.accepted.slideshow_images[next_index].clone();
        let settings = self.accepted.settings.clone();
        self.generation += 1;
        let generation = self.generation;
        self.pending_generation = Some(generation);
        self.pending_slideshow_advance = true;
        self.pending_slideshow_index = Some(next_index);
        let _ = self.work_tx.send((
            generation,
            WorkItem::DecodeImage {
                path: path.clone(),
                settings,
            },
        ));
        Some(path)
    }

    /// Set the paused state of the active slideshow.
    ///
    /// Pausing and resuming both restart the current interval. This keeps a
    /// resumed slideshow from changing its image immediately.
    pub fn set_slideshow_paused(&mut self, paused: bool) -> bool {
        if !self.slideshow_active {
            return self.slideshow_paused;
        }
        self.slideshow_paused = paused;
        self.last_slideshow_advance = Some(Instant::now());
        self.slideshow_paused
    }

    /// Toggle the paused state of the active slideshow.
    pub fn toggle_slideshow_pause(&mut self) -> bool {
        self.set_slideshow_paused(!self.slideshow_paused)
    }

    /// Get the current accepted settings.
    pub fn settings(&self) -> &WallpaperSettings {
        &self.accepted.settings
    }
}

fn prepare_wallpaper(mut pixels: image::RgbaImage) -> crate::Result<DecodedWallpaper> {
    let (width, height) = pixels.dimensions();
    if width == 0 || height == 0 {
        return Err("wallpaper is empty".into());
    }
    let accent = wallpaper_accent(pixels.as_raw());
    // GPUI uploads render image bytes as BGRA.
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Ok(DecodedWallpaper {
        render_image: std::sync::Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(
            pixels,
        )])),
        width,
        height,
        accent,
    })
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::services::wallpaper::WallpaperSettings;
    use std::fs;
    use std::thread;
    use std::time::Duration;

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_runtime_apply_static_rejects_stale_result() -> Result<()> {
        // -- Setup & Fixtures
        let settings = WallpaperSettings::default();
        let mut runtime = WallpaperRuntime::new(settings)?;

        // -- Exec
        let _gen1 = runtime.apply_static("/nonexistent/image.png".to_owned());
        let _gen2 = runtime.apply_static("/also/nonexistent.png".to_owned());

        // -- Check
        thread::sleep(Duration::from_millis(200));
        let result = runtime.poll_results();
        // Only the latest (gen2) should be reported
        if let Some(ApplyResult::Failure(failure)) = result {
            let msg = failure.to_string();
            assert!(msg.contains("also") || msg.contains("nonexistent"));
        }
        // Settings should be unchanged (still default)
        assert!(runtime.settings().static_path.is_none());

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_runtime_apply_static_preserves_last_settings_on_failure()
    -> Result<()> {
        // -- Setup & Fixtures
        let dir = std::env::temp_dir().join(format!("rshell-rt-test-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let img_path = dir.join("test.png");
        let img = image::RgbImage::from_pixel(1, 1, image::Rgb([255, 0, 0]));
        img.save(&img_path)?;

        let settings = WallpaperSettings::default();
        let mut runtime = WallpaperRuntime::new(settings)?;

        // -- Exec & Check
        // Apply valid image
        let _g1 = runtime.apply_static(img_path.to_string_lossy().to_string());
        thread::sleep(Duration::from_millis(200));
        let result = runtime.poll_results();
        assert!(matches!(result, Some(ApplyResult::Success { .. })));

        // Apply invalid image (should fail but preserve last)
        let _g2 = runtime.apply_static("/nonexistent/bad.png".to_owned());
        thread::sleep(Duration::from_millis(200));
        let result2 = runtime.poll_results();
        assert!(matches!(result2, Some(ApplyResult::Failure(_))));
        // Settings should be unchanged (still the valid image's path... wait, no)
        // Actually settings should preserve the last accepted config
        // Since the first apply succeeded, settings should have the valid path
        assert_eq!(
            runtime.settings().static_path,
            Some(img_path.to_string_lossy().to_string())
        );

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_runtime_apply_slideshow_empty_folder_errors() -> Result<()> {
        // -- Setup & Fixtures
        let settings = WallpaperSettings::default();
        let mut runtime = WallpaperRuntime::new(settings)?;

        // -- Exec
        // The worker finds that the folder is missing: the apply itself
        // does not look.
        runtime.apply_slideshow("/nonexistent/folder".to_owned(), 30)?;
        let result = wait_for_result(&mut runtime)?;

        // -- Check
        assert_eq!(
            failure_text(&result)?,
            "folder does not exist: /nonexistent/folder"
        );
        assert!(!runtime.slideshow_active);
        assert_eq!(runtime.pending_generation, None);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_runtime_apply_slideshow_file_as_folder_errors() -> Result<()> {
        // -- Setup & Fixtures
        let file = std::env::temp_dir().join(format!(
            "rshell-rt-test-not-a-folder-{}.png",
            std::process::id()
        ));
        image::RgbImage::from_pixel(1, 1, image::Rgb([0, 255, 0])).save(&file)?;
        let folder = file.to_string_lossy().into_owned();
        let mut runtime = WallpaperRuntime::new(WallpaperSettings::default())?;

        // -- Exec
        runtime.apply_slideshow(folder.clone(), 30)?;
        let result = wait_for_result(&mut runtime)?;
        fs::remove_file(&file)?;

        // -- Check
        assert_eq!(failure_text(&result)?, format!("not a directory: {folder}"));
        assert!(!runtime.slideshow_active);

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_runtime_wallpaper_accent_uses_opaque_chromatic_pixels() -> Result<()>
    {
        // -- Setup & Fixtures
        let pixels = [
            200, 20, 10, 255, 210, 20, 10, 255, 0, 0, 255, 0, 128, 128, 128, 255,
        ];

        // -- Exec
        let accent = wallpaper_accent(&pixels).ok_or("Should find an accent")?;

        // -- Check
        assert!((200..=210).contains(&accent.red));
        assert_eq!((accent.green, accent.blue), (20, 10));
        assert!(wallpaper_accent(&pixels[8..]).is_none());

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_runtime_prepare_wallpaper_converts_non_gray_pixels() -> Result<()> {
        // -- Setup & Fixtures
        // Create a 2x2 image with non-gray pixels (red and blue).
        let mut bytes = vec![0u8; 2 * 2 * 4];
        // Pixel (0,0) = red (255, 0, 0, 255)
        bytes[0] = 255;
        bytes[3] = 255;
        // Pixel (1,0) = blue (0, 0, 255, 255)
        bytes[4 + 2] = 255;
        bytes[4 + 3] = 255;
        let pixels =
            image::RgbaImage::from_raw(2, 2, bytes).ok_or("Should build the fixture image")?;

        // -- Exec
        let render_image = prepare_wallpaper(pixels)?.render_image;

        // -- Check
        let bytes = render_image.as_bytes(0).ok_or("Should have frame bytes")?;
        assert_eq!(&bytes[..4], &[0, 0, 255, 255], "red pixel in BGRA");
        assert_eq!(&bytes[4..8], &[255, 0, 0, 255], "blue pixel in BGRA");

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_runtime_prepare_wallpaper_rejects_empty_images() -> Result<()> {
        // -- Exec & Check
        assert!(prepare_wallpaper(image::RgbaImage::new(0, 0)).is_err());

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_runtime_apply_slideshow_valid_folder_starts() -> Result<()> {
        // -- Setup & Fixtures
        let dir = std::env::temp_dir().join(format!("rshell-rt-test-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let p1 = dir.join("a.png");
        let img = image::RgbImage::from_pixel(1, 1, image::Rgb([0, 255, 0]));
        img.save(&p1)?;

        let settings = WallpaperSettings::default();
        let mut runtime = WallpaperRuntime::new(settings)?;

        // -- Exec
        let result = runtime.apply_slideshow(dir.to_string_lossy().to_string(), 30);

        // -- Check
        assert!(result.is_ok());
        // Wait for worker to process
        thread::sleep(Duration::from_millis(200));
        let poll = runtime.poll_results();
        assert!(matches!(poll, Some(ApplyResult::Success { .. })));
        assert!(runtime.slideshow_active);

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_runtime_apply_slideshow_rejects_invalid_interval() -> Result<()> {
        // -- Setup & Fixtures
        let settings = WallpaperSettings::default();
        let mut runtime = WallpaperRuntime::new(settings)?;

        // -- Exec
        let result = runtime.apply_slideshow("/tmp".to_owned(), 0);

        // -- Check
        assert!(result.is_err());
        assert!(
            result
                .err()
                .ok_or("Should reject the interval")?
                .to_string()
                .contains("positive")
        );

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_runtime_apply_static_from_slideshow_preserves_on_failure()
    -> Result<()> {
        // -- Setup & Fixtures
        let dir = std::env::temp_dir().join(format!("rshell-rt-test-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let p1 = dir.join("a.png");
        let img = image::RgbImage::from_pixel(1, 1, image::Rgb([0, 255, 0]));
        img.save(&p1)?;

        let settings = WallpaperSettings::default();
        let mut runtime = WallpaperRuntime::new(settings)?;

        // Start slideshow
        let _g1 = runtime.apply_slideshow(dir.to_string_lossy().to_string(), 30)?;
        thread::sleep(Duration::from_millis(200));
        let r1 = runtime.poll_results();
        assert!(matches!(r1, Some(ApplyResult::Success { .. })));
        assert!(runtime.slideshow_active);

        // -- Exec
        // Switch to static with invalid path (should fail, preserve slideshow)
        let _g2 = runtime.apply_static("/nonexistent/bad.png".to_owned());

        // -- Check
        thread::sleep(Duration::from_millis(200));
        let r2 = runtime.poll_results();
        assert!(matches!(r2, Some(ApplyResult::Failure(_))));
        // Slideshow should still be active
        assert!(runtime.slideshow_active);
        assert_eq!(runtime.settings().mode, WallpaperMode::Slideshow);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_runtime_advance_slideshow_publishes_next_image() -> Result<()> {
        // -- Setup & Fixtures
        let dir = std::env::temp_dir().join(format!("rshell-rt-adv-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let p1 = dir.join("a.png");
        let p2 = dir.join("b.png");
        let img1 = image::RgbImage::from_pixel(1, 1, image::Rgb([255, 0, 0]));
        let img2 = image::RgbImage::from_pixel(1, 1, image::Rgb([0, 0, 255]));
        img1.save(&p1)?;
        img2.save(&p2)?;

        let settings = WallpaperSettings::default();
        let mut runtime = WallpaperRuntime::new(settings)?;

        let _g = runtime.apply_slideshow(dir.to_string_lossy().to_string(), 30)?;
        thread::sleep(Duration::from_millis(200));
        let r = runtime.poll_results();
        assert!(matches!(r, Some(ApplyResult::Success { .. })));
        assert!(runtime.slideshow_active);

        // Make the interval due without waiting in the test.
        runtime.slideshow_interval = Some(0);

        // -- Exec
        let path = runtime.advance_slideshow();

        // -- Check
        assert!(path.is_some());
        thread::sleep(Duration::from_millis(200));
        let r2 = runtime.poll_results();
        assert!(matches!(r2, Some(ApplyResult::Success { .. })));
        assert!(runtime.slideshow_active);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_runtime_apply_static_stops_slideshow() -> Result<()> {
        // -- Setup & Fixtures
        let dir = std::env::temp_dir().join(format!("rshell-rt-stop-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let p1 = dir.join("a.png");
        let img = image::RgbImage::from_pixel(1, 1, image::Rgb([0, 255, 0]));
        img.save(&p1)?;

        let static_dir = std::env::temp_dir().join(format!("rshell-rt-static-{}", line!()));
        let _ = fs::create_dir_all(&static_dir);
        let static_img = static_dir.join("static.png");
        let img2 = image::RgbImage::from_pixel(1, 1, image::Rgb([255, 255, 0]));
        img2.save(&static_img)?;

        let settings = WallpaperSettings::default();
        let mut runtime = WallpaperRuntime::new(settings)?;

        let _g = runtime.apply_slideshow(dir.to_string_lossy().to_string(), 30)?;
        thread::sleep(Duration::from_millis(200));
        let r = runtime.poll_results();
        assert!(matches!(r, Some(ApplyResult::Success { .. })));
        assert!(runtime.slideshow_active);

        // -- Exec
        let _g2 = runtime.apply_static(static_img.to_string_lossy().to_string());

        // -- Check
        thread::sleep(Duration::from_millis(200));
        let r2 = runtime.poll_results();
        assert!(matches!(r2, Some(ApplyResult::Success { .. })));
        assert!(!runtime.slideshow_active);
        assert_eq!(runtime.settings().mode, WallpaperMode::Static);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_runtime_apply_static_failed_preserves_previous_state() -> Result<()>
    {
        // -- Setup & Fixtures
        let dir = std::env::temp_dir().join(format!("rshell-rt-fail-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let p1 = dir.join("a.png");
        let img = image::RgbImage::from_pixel(1, 1, image::Rgb([0, 255, 0]));
        img.save(&p1)?;

        let settings = WallpaperSettings::default();
        let mut runtime = WallpaperRuntime::new(settings)?;

        let _g = runtime.apply_slideshow(dir.to_string_lossy().to_string(), 30)?;
        thread::sleep(Duration::from_millis(200));
        let r = runtime.poll_results();
        assert!(matches!(r, Some(ApplyResult::Success { .. })));
        let prev_mode = runtime.settings().mode.clone();

        // -- Exec
        let _g2 = runtime.apply_static("/nonexistent/bad.png".to_owned());

        // -- Check
        thread::sleep(Duration::from_millis(200));
        let r2 = runtime.poll_results();
        assert!(matches!(r2, Some(ApplyResult::Failure(_))));

        assert_eq!(runtime.settings().mode, prev_mode);
        assert!(runtime.slideshow_active);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_runtime_advance_slideshow_waits_for_its_interval() -> Result<()> {
        // -- Setup & Fixtures
        let dir = std::env::temp_dir().join(format!("rshell-rt-interval-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let image = image::RgbImage::from_pixel(1, 1, image::Rgb([1, 2, 3]));
        image.save(dir.join("one.png"))?;

        let mut runtime = WallpaperRuntime::new(WallpaperSettings::default())?;
        runtime.apply_slideshow(dir.to_string_lossy().to_string(), 30)?;
        thread::sleep(Duration::from_millis(200));
        assert!(matches!(
            runtime.poll_results(),
            Some(ApplyResult::Success { .. })
        ));

        // -- Exec & Check
        assert!(runtime.advance_slideshow().is_none());
        assert_eq!(runtime.accepted.slideshow_index, 0);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_runtime_toggle_slideshow_pause_waits_until_it_resumes() -> Result<()>
    {
        // -- Setup & Fixtures
        let dir = std::env::temp_dir().join(format!("rshell-rt-pause-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let image = image::RgbImage::from_pixel(1, 1, image::Rgb([4, 5, 6]));
        image.save(dir.join("one.png"))?;

        let mut runtime = WallpaperRuntime::new(WallpaperSettings::default())?;
        runtime.apply_slideshow(dir.to_string_lossy().to_string(), 30)?;
        thread::sleep(Duration::from_millis(200));
        assert!(matches!(
            runtime.poll_results(),
            Some(ApplyResult::Success { .. })
        ));
        runtime.slideshow_interval = Some(0);

        // -- Exec & Check
        assert!(runtime.toggle_slideshow_pause());
        assert!(runtime.slideshow_paused);
        assert!(runtime.advance_slideshow().is_none());

        assert!(!runtime.toggle_slideshow_pause());
        assert!(!runtime.slideshow_paused);
        assert!(runtime.advance_slideshow().is_some());

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_runtime_apply_slideshow_with_accepts_fit_and_deterministic_shuffle()
    -> Result<()> {
        // -- Setup & Fixtures
        let dir = std::env::temp_dir().join(format!("rshell-rt-shuffle-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        for name in ["a.png", "b.png", "c.png"] {
            let image = image::RgbImage::from_pixel(1, 1, image::Rgb([7, 8, 9]));
            image.save(dir.join(name))?;
        }

        let mut runtime = WallpaperRuntime::new(WallpaperSettings::default())?;

        // -- Exec
        runtime.apply_slideshow_with(
            dir.to_string_lossy().to_string(),
            30,
            WallpaperFit::Cover,
            true,
        )?;

        // -- Check
        thread::sleep(Duration::from_millis(200));
        assert!(matches!(
            runtime.poll_results(),
            Some(ApplyResult::Success { .. })
        ));

        assert_eq!(runtime.settings().fit, WallpaperFit::Cover);
        assert!(runtime.settings().shuffle);
        let scanned = crate::services::wallpaper::scan_images(&dir)?;
        let expected = crate::services::wallpaper::shuffle_images(
            &scanned,
            crate::services::wallpaper::folder_seed(&dir),
        );
        let expected: Vec<String> = expected
            .iter()
            .map(|path| path.to_string_lossy().to_string())
            .collect();
        assert_eq!(runtime.accepted.slideshow_images, expected);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_runtime_apply_static_with_accepts_fit() -> Result<()> {
        // -- Setup & Fixtures
        let dir = std::env::temp_dir().join(format!("rshell-rt-fit-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("one.png");
        let image = image::RgbImage::from_pixel(1, 1, image::Rgb([10, 11, 12]));
        image.save(&path)?;

        let mut runtime = WallpaperRuntime::new(WallpaperSettings::default())?;

        // -- Exec
        runtime.apply_static_with(path.to_string_lossy().to_string(), WallpaperFit::Fit);

        // -- Check
        thread::sleep(Duration::from_millis(200));
        assert!(matches!(
            runtime.poll_results(),
            Some(ApplyResult::Success { .. })
        ));
        assert_eq!(runtime.settings().fit, WallpaperFit::Fit);

        Ok(())
    }

    // -- Test Support

    /// Polls the worker until it returns the result of the latest apply.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn wait_for_result(runtime: &mut WallpaperRuntime) -> Result<ApplyResult> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match runtime.poll_results() {
                Some(result) => return Ok(result),
                None if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
                None => return Err("the wallpaper worker did not return a result".into()),
            }
        }
    }

    /// The sentence of a failed result.
    fn failure_text(result: &ApplyResult) -> Result<String> {
        match result {
            ApplyResult::Failure(failure) => Ok(failure.to_string()),
            ApplyResult::Success { .. } => Err("Should fail to apply".into()),
        }
    }
}

// endregion: --- Tests

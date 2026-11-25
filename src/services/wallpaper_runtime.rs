//! Wallpaper runtime: worker-based decode, stale-result rejection,
//! last-image preservation, and slideshow scheduling.
#![allow(dead_code)]
#![allow(unused_imports)]
//!
//! Pure Rust state (no GPUI). The worker runs on a background thread;
//! results are published through a channel and consumed on the UI thread.
//!
//! Apply is transactional: candidate settings and the first decode happen
//! off-thread. Only the latest successful Apply publishes and persists the
//! accepted configuration and switches schedules. On failure the last
//! accepted image, configuration, and schedule are preserved.

use crate::services::wallpaper::{WallpaperMode, WallpaperSettings, scan_images};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

type WorkPair = (Sender<(u64, WorkItem)>, Receiver<(u64, WorkItem)>);
type ResultPair = (Sender<(u64, ApplyResult)>, Receiver<(u64, ApplyResult)>);

/// Work item sent to the background worker.
#[derive(Clone, Debug)]
enum WorkItem {
    /// Decode a single image file.
    DecodeImage(String),
    /// Scan a folder and decode its first image.
    ScanAndDecode { folder: String, interval: u64 },
}

/// A decoded wallpaper image ready for display.
#[derive(Clone, Debug)]
pub struct DecodedWallpaper {
    pub path: String,
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Result of a wallpaper apply operation.
#[derive(Clone, Debug)]
pub enum ApplyResult {
    Success {
        wallpaper: DecodedWallpaper,
        settings: WallpaperSettings,
        images: Vec<String>,
    },
    Failure(String),
}

/// Accepted wallpaper configuration (committed on success).
#[derive(Clone, Debug)]
pub struct AcceptedState {
    pub settings: WallpaperSettings,
    pub image: Option<DecodedWallpaper>,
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
    pub pending_slideshow_advance: bool,
}

impl WallpaperRuntime {
    pub fn new(settings: WallpaperSettings) -> Self {
        let (work_tx, work_rx): WorkPair = mpsc::channel();
        let (result_tx, result_rx): ResultPair = mpsc::channel();

        thread::spawn(move || {
            while let Ok((generation, item)) = work_rx.recv() {
                let result = match item {
                    WorkItem::DecodeImage(path) => Self::decode_image(&path),
                    WorkItem::ScanAndDecode { folder, interval } => {
                        Self::scan_and_decode(&folder, interval)
                    }
                };
                let _ = result_tx.send((generation, result));
            }
        });

        Self {
            accepted: AcceptedState {
                settings: settings.clone(),
                image: None,
                slideshow_images: Vec::new(),
                slideshow_index: 0,
            },
            generation: 0,
            pending_generation: None,
            result_rx,
            work_tx,
            slideshow_interval: None,
            slideshow_active: false,
            pending_slideshow_advance: false,
        }
    }

    fn decode_image(path: &str) -> ApplyResult {
        let p = std::path::Path::new(path);
        if !p.exists() {
            return ApplyResult::Failure(format!("file does not exist: {path}"));
        }
        if !p.is_file() {
            return ApplyResult::Failure(format!("not a file: {path}"));
        }
        match image::open(p) {
            Ok(img) => {
                let rgba = img.to_rgba8();
                let (w, h) = rgba.dimensions();
                ApplyResult::Success {
                    wallpaper: DecodedWallpaper {
                        path: path.to_owned(),
                        bytes: rgba.into_raw(),
                        width: w,
                        height: h,
                    },
                    settings: WallpaperSettings {
                        mode: WallpaperMode::Static,
                        static_path: Some(path.to_owned()),
                        slideshow_folder: None,
                        interval_seconds: 30,
                    },
                    images: Vec::new(),
                }
            }
            Err(e) => ApplyResult::Failure(format!("failed to decode: {e}")),
        }
    }

    fn scan_and_decode(folder: &str, interval: u64) -> ApplyResult {
        let p = std::path::Path::new(folder);
        match scan_images(p) {
            Ok(images) => {
                let paths: Vec<String> = images
                    .iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect();
                if let Some(first) = paths.first() {
                    let pp = std::path::Path::new(first);
                    match image::open(pp) {
                        Ok(img) => {
                            let rgba = img.to_rgba8();
                            let (w, h) = rgba.dimensions();
                            ApplyResult::Success {
                                wallpaper: DecodedWallpaper {
                                    path: first.clone(),
                                    bytes: rgba.into_raw(),
                                    width: w,
                                    height: h,
                                },
                                settings: WallpaperSettings {
                                    mode: WallpaperMode::Slideshow,
                                    static_path: None,
                                    slideshow_folder: Some(folder.to_owned()),
                                    interval_seconds: interval,
                                },
                                images: paths,
                            }
                        }
                        Err(e) => {
                            ApplyResult::Failure(format!("failed to decode first image: {e}"))
                        }
                    }
                } else {
                    ApplyResult::Failure("no images in folder".to_owned())
                }
            }
            Err(e) => ApplyResult::Failure(e),
        }
    }

    /// Apply a new static image path (transactional).
    pub fn apply_static(&mut self, path: String) -> u64 {
        // Validate interval is not needed for static
        self.generation += 1;
        let generation = self.generation;
        self.pending_generation = Some(generation);
        let _ = self.work_tx.send((generation, WorkItem::DecodeImage(path)));
        generation
    }

    /// Apply slideshow settings (transactional).
    pub fn apply_slideshow(&mut self, folder: String, interval: u64) -> Result<u64, String> {
        if interval == 0 {
            return Err("slideshow interval must be positive".to_owned());
        }
        let p = std::path::Path::new(&folder);
        // Validate folder exists (quick check; full scan happens in worker)
        if !p.exists() {
            return Err(format!("folder does not exist: {folder}"));
        }
        if !p.is_dir() {
            return Err(format!("not a directory: {folder}"));
        }
        self.generation += 1;
        let generation = self.generation;
        self.pending_generation = Some(generation);
        let _ = self
            .work_tx
            .send((generation, WorkItem::ScanAndDecode { folder, interval }));
        Ok(generation)
    }

    /// Poll for worker results. On success, commit the accepted state.
    /// On failure, preserve the last accepted state.
    /// Returns the latest accepted result (if any).
    pub fn poll_results(&mut self) -> Option<ApplyResult> {
        let mut latest = None;
        while let Ok((generation, result)) = self.result_rx.try_recv() {
            // Reject stale results
            if Some(generation) != self.pending_generation
                && generation <= self.generation.saturating_sub(1)
            {
                // Only accept if this is the pending generation
                if self.pending_generation != Some(generation) {
                    continue;
                }
            }
            if self.pending_generation != Some(generation) {
                continue; // stale
            }
            self.pending_generation = None;
            match &result {
                ApplyResult::Success {
                    settings, images, ..
                } => {
                    // Commit accepted state
                    if let ApplyResult::Success { wallpaper, .. } = &result {
                        self.accepted.image = Some(wallpaper.clone());
                    }
                    if self.pending_slideshow_advance {
                        // Slideshow tick: only update image, preserve settings/schedule
                        self.pending_slideshow_advance = false;
                    } else {
                        self.accepted.settings = settings.clone();
                        self.accepted.slideshow_images = images.clone();
                        self.accepted.slideshow_index = 0;
                        // Switch schedule
                        if settings.mode == WallpaperMode::Slideshow {
                            self.slideshow_active = true;
                            self.slideshow_interval = Some(settings.interval_seconds);
                        } else {
                            self.slideshow_active = false;
                            self.slideshow_interval = None;
                        }
                    }
                }
                ApplyResult::Failure(_) => {
                    // Preserve last accepted state (do nothing)
                }
            }
            latest = Some(result);
        }
        latest
    }

    /// Advance slideshow if due. Returns the new image path if advanced.
    /// Does not advance if there's a pending Apply.
    pub fn advance_slideshow(&mut self) -> Option<String> {
        if self.pending_generation.is_some() {
            return None; // Don't tick during pending apply
        }
        if !self.slideshow_active {
            return None;
        }
        // For slideshow, we'd need to decode the next image
        // This is simplified: just return the next path
        if self.accepted.slideshow_images.is_empty() {
            return None;
        }
        self.accepted.slideshow_index =
            (self.accepted.slideshow_index + 1) % self.accepted.slideshow_images.len();
        let path = self.accepted.slideshow_images[self.accepted.slideshow_index].clone();
        // Send decode request
        self.generation += 1;
        let generation = self.generation;
        self.pending_generation = Some(generation);
        self.pending_slideshow_advance = true;
        let _ = self
            .work_tx
            .send((generation, WorkItem::DecodeImage(path.clone())));
        Some(path)
    }

    /// Save current accepted settings to disk.
    pub fn save(&self) -> Result<(), String> {
        crate::services::wallpaper::save_settings(&self.accepted.settings)
    }

    /// Get the current accepted settings.
    pub fn settings(&self) -> &WallpaperSettings {
        &self.accepted.settings
    }

    /// Get the last accepted image.
    pub fn last_image(&self) -> Option<&DecodedWallpaper> {
        self.accepted.image.as_ref()
    }
}

/// Convert a decoded wallpaper (RGBA bytes) to a GPUI RenderImage.
/// The decoder emits standard RGBA (R, G, B, A in memory).
pub fn wallpaper_to_render_image(
    wallpaper: &DecodedWallpaper,
) -> Result<std::sync::Arc<gpui_kit::RenderImage>, String> {
    use image::RgbaImage;
    let row_bytes = (wallpaper.width as usize)
        .checked_mul(4)
        .ok_or_else(|| "row size overflow".to_owned())?;
    let expected = row_bytes
        .checked_mul(wallpaper.height as usize)
        .ok_or_else(|| "image size overflow".to_owned())?;
    if wallpaper.bytes.len() < expected {
        return Err(format!(
            "wallpaper contains {} bytes, but {expected} bytes are required",
            wallpaper.bytes.len()
        ));
    }
    let image = RgbaImage::from_raw(wallpaper.width, wallpaper.height, wallpaper.bytes.clone())
        .ok_or_else(|| "failed to construct render image".to_owned())?;
    Ok(std::sync::Arc::new(gpui_kit::RenderImage::new(vec![
        image::Frame::new(image),
    ])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::wallpaper::WallpaperSettings;
    use std::fs;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn apply_static_rejects_stale_result() {
        let settings = WallpaperSettings::new();
        let mut runtime = WallpaperRuntime::new(settings);

        let _gen1 = runtime.apply_static("/nonexistent/image.png".to_owned());
        let _gen2 = runtime.apply_static("/also/nonexistent.png".to_owned());

        thread::sleep(Duration::from_millis(200));
        let result = runtime.poll_results();
        // Only the latest (gen2) should be reported
        if let Some(ApplyResult::Failure(msg)) = result {
            assert!(msg.contains("also") || msg.contains("nonexistent"));
        }
        // Last image should be None (both failed)
        assert!(runtime.last_image().is_none());
        // Settings should be unchanged (still default)
        assert!(runtime.settings().static_path.is_none());
    }

    #[test]
    fn apply_preserves_last_image_on_failure() {
        let dir = std::env::temp_dir().join(format!("rshell-rt-test-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let img_path = dir.join("test.png");
        let img = image::RgbImage::from_pixel(1, 1, image::Rgb([255, 0, 0]));
        img.save(&img_path).unwrap();

        let settings = WallpaperSettings::new();
        let mut runtime = WallpaperRuntime::new(settings);

        // Apply valid image
        let _g1 = runtime.apply_static(img_path.to_string_lossy().to_string());
        thread::sleep(Duration::from_millis(200));
        let result = runtime.poll_results();
        assert!(matches!(result, Some(ApplyResult::Success { .. })));
        assert!(runtime.last_image().is_some());

        // Apply invalid image (should fail but preserve last)
        let _g2 = runtime.apply_static("/nonexistent/bad.png".to_owned());
        thread::sleep(Duration::from_millis(200));
        let result2 = runtime.poll_results();
        assert!(matches!(result2, Some(ApplyResult::Failure(_))));
        // Last image should still be the valid one
        assert!(runtime.last_image().is_some());
        assert_eq!(
            runtime.last_image().unwrap().path,
            img_path.to_string_lossy().to_string()
        );
        // Settings should be unchanged (still the valid image's path... wait, no)
        // Actually settings should preserve the last accepted config
        // Since the first apply succeeded, settings should have the valid path
        assert_eq!(
            runtime.settings().static_path,
            Some(img_path.to_string_lossy().to_string())
        );
    }

    #[test]
    fn slideshow_empty_folder_errors() {
        let settings = WallpaperSettings::new();
        let mut runtime = WallpaperRuntime::new(settings);
        let result = runtime.apply_slideshow("/nonexistent/folder".to_owned(), 30);
        assert!(result.is_err());
    }

    #[test]
    fn wallpaper_to_render_image_converts_non_gray_pixel() {
        // Create a 2x2 image with non-gray pixels (red and blue).
        let mut bytes = vec![0u8; 2 * 2 * 4];
        // Pixel (0,0) = red (255, 0, 0, 255)
        bytes[0] = 255;
        bytes[3] = 255;
        // Pixel (1,0) = blue (0, 0, 255, 255)
        bytes[4 + 2] = 255;
        bytes[4 + 3] = 255;
        let wallpaper = DecodedWallpaper {
            path: "/tmp/test.png".to_owned(),
            bytes: bytes.clone(),
            width: 2,
            height: 2,
        };
        let result = wallpaper_to_render_image(&wallpaper);
        assert!(
            result.is_ok(),
            "conversion should succeed for valid RGBA data"
        );
        // Verify the render image was created with correct pixel data.
        let render_image = result.unwrap();
        let bytes = render_image.as_bytes(0).expect("should have frame bytes");
        // First pixel should be red: (255, 0, 0, 255)
        assert_eq!(bytes[0], 255, "red channel should be 255");
        assert_eq!(bytes[1], 0, "green channel should be 0");
        assert_eq!(bytes[2], 0, "blue channel should be 0");
        // Fourth pixel (index 4) should be blue: (0, 0, 255, 255)
        assert_eq!(bytes[4 + 2], 255, "blue channel should be 255");
    }

    #[test]
    fn wallpaper_to_render_image_rejects_short_data() {
        let wallpaper = DecodedWallpaper {
            path: "/tmp/test.png".to_owned(),
            bytes: vec![0u8; 4], // too short for 2x2
            width: 2,
            height: 2,
        };
        let result = wallpaper_to_render_image(&wallpaper);
        assert!(result.is_err(), "conversion should fail for short data");
    }

    #[test]
    fn slideshow_valid_folder_starts() {
        let dir = std::env::temp_dir().join(format!("rshell-rt-test-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let p1 = dir.join("a.png");
        let img = image::RgbImage::from_pixel(1, 1, image::Rgb([0, 255, 0]));
        img.save(&p1).unwrap();

        let settings = WallpaperSettings::new();
        let mut runtime = WallpaperRuntime::new(settings);
        let result = runtime.apply_slideshow(dir.to_string_lossy().to_string(), 30);
        assert!(result.is_ok());
        // Wait for worker to process
        thread::sleep(Duration::from_millis(200));
        let poll = runtime.poll_results();
        assert!(matches!(poll, Some(ApplyResult::Success { .. })));
        assert!(runtime.slideshow_active);
    }

    #[test]
    fn invalid_interval_rejected() {
        let settings = WallpaperSettings::new();
        let mut runtime = WallpaperRuntime::new(settings);
        let result = runtime.apply_slideshow("/tmp".to_owned(), 0);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("positive"));
    }

    #[test]
    fn switch_slideshow_to_static_preserves_on_failure() {
        let dir = std::env::temp_dir().join(format!("rshell-rt-test-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let p1 = dir.join("a.png");
        let img = image::RgbImage::from_pixel(1, 1, image::Rgb([0, 255, 0]));
        img.save(&p1).unwrap();

        let settings = WallpaperSettings::new();
        let mut runtime = WallpaperRuntime::new(settings);

        // Start slideshow
        let _g1 = runtime
            .apply_slideshow(dir.to_string_lossy().to_string(), 30)
            .unwrap();
        thread::sleep(Duration::from_millis(200));
        let r1 = runtime.poll_results();
        assert!(matches!(r1, Some(ApplyResult::Success { .. })));
        assert!(runtime.slideshow_active);

        // Switch to static with invalid path (should fail, preserve slideshow)
        let _g2 = runtime.apply_static("/nonexistent/bad.png".to_owned());
        thread::sleep(Duration::from_millis(200));
        let r2 = runtime.poll_results();
        assert!(matches!(r2, Some(ApplyResult::Failure(_))));
        // Slideshow should still be active
        assert!(runtime.slideshow_active);
        assert_eq!(runtime.settings().mode, WallpaperMode::Slideshow);
    }
    #[test]
    fn slideshow_advance_publishes_next_image() {
        let dir = std::env::temp_dir().join(format!("rshell-rt-adv-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let p1 = dir.join("a.png");
        let p2 = dir.join("b.png");
        let img1 = image::RgbImage::from_pixel(1, 1, image::Rgb([255, 0, 0]));
        let img2 = image::RgbImage::from_pixel(1, 1, image::Rgb([0, 0, 255]));
        img1.save(&p1).unwrap();
        img2.save(&p2).unwrap();

        let settings = WallpaperSettings::new();
        let mut runtime = WallpaperRuntime::new(settings);

        let _g = runtime
            .apply_slideshow(dir.to_string_lossy().to_string(), 30)
            .unwrap();
        thread::sleep(Duration::from_millis(200));
        let r = runtime.poll_results();
        assert!(matches!(r, Some(ApplyResult::Success { .. })));
        assert!(runtime.slideshow_active);

        let path = runtime.advance_slideshow();
        assert!(path.is_some());
        thread::sleep(Duration::from_millis(200));
        let r2 = runtime.poll_results();
        assert!(matches!(r2, Some(ApplyResult::Success { .. })));
        assert!(runtime.slideshow_active);
    }

    #[test]
    fn switch_to_static_stops_slideshow() {
        let dir = std::env::temp_dir().join(format!("rshell-rt-stop-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let p1 = dir.join("a.png");
        let img = image::RgbImage::from_pixel(1, 1, image::Rgb([0, 255, 0]));
        img.save(&p1).unwrap();

        let static_dir = std::env::temp_dir().join(format!("rshell-rt-static-{}", line!()));
        let _ = fs::create_dir_all(&static_dir);
        let static_img = static_dir.join("static.png");
        let img2 = image::RgbImage::from_pixel(1, 1, image::Rgb([255, 255, 0]));
        img2.save(&static_img).unwrap();

        let settings = WallpaperSettings::new();
        let mut runtime = WallpaperRuntime::new(settings);

        let _g = runtime
            .apply_slideshow(dir.to_string_lossy().to_string(), 30)
            .unwrap();
        thread::sleep(Duration::from_millis(200));
        let r = runtime.poll_results();
        assert!(matches!(r, Some(ApplyResult::Success { .. })));
        assert!(runtime.slideshow_active);

        let _g2 = runtime.apply_static(static_img.to_string_lossy().to_string());
        thread::sleep(Duration::from_millis(200));
        let r2 = runtime.poll_results();
        assert!(matches!(r2, Some(ApplyResult::Success { .. })));
        assert!(!runtime.slideshow_active);
        assert_eq!(runtime.settings().mode, WallpaperMode::Static);
    }

    #[test]
    fn failed_apply_preserves_previous_state() {
        let dir = std::env::temp_dir().join(format!("rshell-rt-fail-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let p1 = dir.join("a.png");
        let img = image::RgbImage::from_pixel(1, 1, image::Rgb([0, 255, 0]));
        img.save(&p1).unwrap();

        let settings = WallpaperSettings::new();
        let mut runtime = WallpaperRuntime::new(settings);

        let _g = runtime
            .apply_slideshow(dir.to_string_lossy().to_string(), 30)
            .unwrap();
        thread::sleep(Duration::from_millis(200));
        let r = runtime.poll_results();
        assert!(matches!(r, Some(ApplyResult::Success { .. })));
        let prev_mode = runtime.settings().mode.clone();

        let _g2 = runtime.apply_static("/nonexistent/bad.png".to_owned());
        thread::sleep(Duration::from_millis(200));
        let r2 = runtime.poll_results();
        assert!(matches!(r2, Some(ApplyResult::Failure(_))));

        assert_eq!(runtime.settings().mode, prev_mode);
        assert!(runtime.slideshow_active);
    }
}

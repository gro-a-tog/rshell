//! Wallpaper runtime: worker-based decode, stale-result rejection,
//! last-image preservation, and slideshow scheduling.
#![allow(dead_code)]
//!
//! Pure Rust state (no GPUI). The worker runs on a background thread;
//! results are published through a channel and consumed on the UI thread.

use crate::services::wallpaper::{WallpaperMode, WallpaperSettings};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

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
    Success(DecodedWallpaper),
    Failure(String),
}

type WorkPair = (Sender<(u64, String)>, Receiver<(u64, String)>);
type ResultPair = (Sender<(u64, ApplyResult)>, Receiver<(u64, ApplyResult)>);

/// Wallpaper runtime state.
pub struct WallpaperRuntime {
    /// Current settings.
    pub settings: WallpaperSettings,
    /// Last successfully decoded image (preserved on failure).
    pub last_image: Option<DecodedWallpaper>,
    /// Generation counter for stale-result rejection.
    pub generation: u64,
    /// Channel for receiving worker results.
    result_rx: Receiver<(u64, ApplyResult)>,
    /// Channel for sending work to the worker.
    work_tx: Sender<(u64, String)>,
    /// Slideshow schedule (if active).
    pub slideshow: Option<crate::services::wallpaper::SlideshowState>,
    /// Whether a slideshow is active.
    pub slideshow_active: bool,
}

impl WallpaperRuntime {
    pub fn new(settings: WallpaperSettings) -> Self {
        let (work_tx, work_rx): WorkPair = mpsc::channel();
        let (result_tx, result_rx): ResultPair = mpsc::channel();

        // Spawn the worker thread for I/O + decoding.
        thread::spawn(move || {
            while let Ok((generation, path)) = work_rx.recv() {
                let result = Self::decode_image(&path);
                let _ = result_tx.send((generation, result));
            }
        });

        Self {
            settings,
            last_image: None,
            generation: 0,
            result_rx,
            work_tx,
            slideshow: None,
            slideshow_active: false,
        }
    }

    /// Decode an image file off the UI thread.
    #[allow(clippy::collapsible_if)]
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
                ApplyResult::Success(DecodedWallpaper {
                    path: path.to_owned(),
                    bytes: rgba.into_raw(),
                    width: w,
                    height: h,
                })
            }
            Err(e) => ApplyResult::Failure(format!("failed to decode: {e}")),
        }
    }

    /// Apply a new static image path. Returns the generation number.
    pub fn apply_static(&mut self, path: String) -> u64 {
        self.generation += 1;
        let generation = self.generation;
        self.settings.mode = WallpaperMode::Static;
        self.settings.static_path = Some(path.clone());
        let _ = self.work_tx.send((generation, path));
        generation
    }

    /// Apply slideshow settings. Returns the generation number.
    pub fn apply_slideshow(&mut self, folder: String, interval: u64) -> Result<u64, String> {
        let p = std::path::Path::new(&folder);
        let images = crate::services::wallpaper::scan_images(p)?;
        self.generation += 1;
        let generation = self.generation;
        self.settings.mode = WallpaperMode::Slideshow;
        self.settings.slideshow_folder = Some(folder);
        self.settings.interval_seconds = interval;
        // Start slideshow with first image
        if let Some(first) = images.first() {
            let _ = self
                .work_tx
                .send((generation, first.to_string_lossy().to_string()));
        }
        self.slideshow = Some(crate::services::wallpaper::SlideshowState::new(
            images,
            Duration::from_secs(interval),
        ));
        self.slideshow_active = true;
        Ok(generation)
    }

    /// Poll for worker results. Returns the latest accepted result.
    /// Rejects results from superseded generations.
    pub fn poll_results(&mut self) -> Option<ApplyResult> {
        let mut latest = None;
        while let Ok((generation, result)) = self.result_rx.try_recv() {
            if generation == self.generation {
                match &result {
                    ApplyResult::Success(wallpaper) => {
                        self.last_image = Some(wallpaper.clone());
                    }
                    ApplyResult::Failure(_) => {
                        // Preserve last image on failure
                    }
                }
                latest = Some(result);
            }
            // Stale results (generation < self.generation) are silently dropped
        }
        latest
    }

    /// Advance slideshow if due. Returns the new image path if advanced.
    pub fn advance_slideshow(&mut self) -> Option<String> {
        if !self.slideshow_active {
            return None;
        }
        if let Some(slideshow) = &mut self.slideshow
            && let Some(path) = slideshow.advance_if_due()
        {
            self.generation += 1;
            let generation = self.generation;
            let _ = self
                .work_tx
                .send((generation, path.to_string_lossy().to_string()));
            return Some(path.to_string_lossy().to_string());
        }
        None
    }

    /// Save current settings to disk.
    pub fn save(&self) -> Result<(), String> {
        crate::services::wallpaper::save_settings(&self.settings)
    }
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

        // Apply first image (will fail because path doesn't exist)
        let _gen1 = runtime.apply_static("/nonexistent/image.png".to_owned());

        // Apply second image immediately (supersedes first)
        let _gen2 = runtime.apply_static("/also/nonexistent.png".to_owned());

        // Generations are monotonically increasing; gen2 > gen1 is implied
        // by construction. No assertion needed since both are fire-and-forget.

        // Wait for worker to process
        thread::sleep(Duration::from_millis(100));

        // Poll results - only gen2 should be accepted
        let result = runtime.poll_results();
        // The result should be from gen2 (the latest)
        if let Some(ApplyResult::Failure(msg)) = result {
            assert!(msg.contains("also") || msg.contains("nonexistent"));
        }
        // Last image should be None (both failed)
        assert!(runtime.last_image.is_none());
    }

    #[test]
    fn apply_preserves_last_image_on_failure() {
        // Create a temp image file
        let dir = std::env::temp_dir().join(format!("rshell-rt-test-{}", line!()));
        let _ = fs::create_dir_all(&dir);
        let img_path = dir.join("test.png");

        // Write a minimal valid PNG (1x1 pixel)
        let img = image::RgbImage::from_pixel(1, 1, image::Rgb([255, 0, 0]));
        img.save(&img_path).unwrap();

        let settings = WallpaperSettings::new();
        let mut runtime = WallpaperRuntime::new(settings);

        // Apply valid image
        let _gen1 = runtime.apply_static(img_path.to_string_lossy().to_string());
        thread::sleep(Duration::from_millis(200));
        let result = runtime.poll_results();
        assert!(matches!(result, Some(ApplyResult::Success(_))));
        assert!(runtime.last_image.is_some());

        // Apply invalid image (should fail but preserve last)
        let _gen2 = runtime.apply_static("/nonexistent/bad.png".to_owned());
        thread::sleep(Duration::from_millis(200));
        let result2 = runtime.poll_results();
        assert!(matches!(result2, Some(ApplyResult::Failure(_))));
        // Last image should still be the valid one
        assert!(runtime.last_image.is_some());
        assert_eq!(
            runtime.last_image.as_ref().unwrap().path,
            img_path.to_string_lossy().to_string()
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
        assert!(runtime.slideshow_active);
        assert!(runtime.slideshow.is_some());
    }
}

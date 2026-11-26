//! Wallpaper settings, persistence, and slideshow scheduling.
#![allow(dead_code)]
//!
//! Pure Rust state (no GPUI). Handles wallpaper mode selection, file
//! scanning, image validation, settings persistence to the XDG config
//! directory, and slideshow time progression.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Wallpaper display mode.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WallpaperMode {
    #[default]
    Static,
    Slideshow,
}

/// How the wallpaper fills the output.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WallpaperFit {
    /// Stretch the image to the output size.
    #[default]
    Fill,
    /// Scale the image to fit inside the output.
    Fit,
    /// Scale the image to cover the output and crop the overflow.
    Cover,
    /// Keep the image at its own size in the center of the output.
    Center,
}

/// Validated wallpaper settings.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WallpaperSettings {
    /// Static image path.
    pub static_path: Option<String>,
    /// Slideshow folder path.
    pub slideshow_folder: Option<String>,
    /// Slideshow interval in seconds (must be positive).
    pub interval_seconds: u64,
    /// Current mode.
    pub mode: WallpaperMode,
    /// How the image fills the output.
    pub fit: WallpaperFit,
    /// Shuffle the slideshow order.
    pub shuffle: bool,
}

impl Default for WallpaperSettings {
    fn default() -> Self {
        Self {
            static_path: None,
            slideshow_folder: None,
            interval_seconds: 30,
            mode: WallpaperMode::Static,
            fit: WallpaperFit::Fill,
            shuffle: false,
        }
    }
}

impl WallpaperSettings {
    pub fn new() -> Self {
        Self::default()
    }

    /// Validate the settings. Returns an error message if invalid.
    pub fn validate(&self) -> Result<(), String> {
        match self.mode {
            WallpaperMode::Static => {
                if let Some(path) = &self.static_path {
                    if path.is_empty() {
                        return Err("static image path is empty".to_owned());
                    }
                    let p = Path::new(path);
                    if !p.exists() {
                        return Err(format!("static image path does not exist: {path}"));
                    }
                    if !p.is_file() {
                        return Err(format!("static image path is not a file: {path}"));
                    }
                }
            }
            WallpaperMode::Slideshow => {
                if let Some(folder) = &self.slideshow_folder {
                    if folder.is_empty() {
                        return Err("slideshow folder is empty".to_owned());
                    }
                    let p = Path::new(folder);
                    if !p.exists() {
                        return Err(format!("slideshow folder does not exist: {folder}"));
                    }
                    if !p.is_dir() {
                        return Err(format!("slideshow path is not a directory: {folder}"));
                    }
                }
                if self.interval_seconds == 0 {
                    return Err("slideshow interval must be positive".to_owned());
                }
            }
        }
        Ok(())
    }
}

/// Resolve the XDG config directory for rshell.
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
        PathBuf::from(dir).join("rshell")
    } else if let Some(home) = std::env::var_os("HOME") {
        PathBuf::from(home).join(".config").join("rshell")
    } else {
        PathBuf::from("/tmp").join("rshell")
    }
}

/// Resolve the wallpaper settings file path.
pub fn settings_path() -> PathBuf {
    config_dir().join("wallpaper.json")
}

/// Load settings from disk. Returns default on missing file.
pub fn load_settings() -> WallpaperSettings {
    let path = settings_path();
    if !path.exists() {
        return WallpaperSettings::new();
    }
    match fs::read_to_string(&path) {
        Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
        Err(_) => WallpaperSettings::new(),
    }
}

/// Save settings to disk with atomic write.
pub fn save_settings(settings: &WallpaperSettings) -> Result<(), String> {
    settings.validate()?;
    let dir = config_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("failed to create config dir: {e}"))?;
    let path = settings_path();
    let tmp = path.with_extension("json.tmp");
    let content =
        serde_json::to_string_pretty(settings).map_err(|e| format!("serialization failed: {e}"))?;
    fs::write(&tmp, &content).map_err(|e| format!("failed to write temp file: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("failed to rename temp file: {e}"))?;
    Ok(())
}

/// Scan a directory for image files in deterministic (sorted) order.
pub fn scan_images(folder: &Path) -> Result<Vec<PathBuf>, String> {
    if !folder.exists() {
        return Err(format!("folder does not exist: {}", folder.display()));
    }
    if !folder.is_dir() {
        return Err(format!("not a directory: {}", folder.display()));
    }
    let mut images = Vec::new();
    let entries = fs::read_dir(folder).map_err(|e| format!("failed to read dir: {e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed to read entry: {e}"))?;
        let path = entry.path();
        if path.is_file()
            && let Some(ext) = path.extension()
        {
            let ext = ext.to_string_lossy().to_lowercase();
            if matches!(
                ext.as_str(),
                "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif"
            ) {
                images.push(path);
            }
        }
    }
    images.sort();
    if images.is_empty() {
        return Err(format!("no images found in: {}", folder.display()));
    }
    Ok(images)
}

/// Validate that an image file can be decoded.
pub fn validate_image(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("file does not exist: {}", path.display()));
    }
    if !path.is_file() {
        return Err(format!("not a file: {}", path.display()));
    }
    image::open(path)
        .map(|_| ())
        .map_err(|e| format!("failed to decode image: {e}"))
}

/// A stable hash of one value.
///
/// The hash never changes between runs, so a shuffled order stays the same
/// after a restart.
pub fn stable_hash(seed: u64, value: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64 ^ seed;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The seed of a slideshow folder.
///
/// The seed depends only on the folder path, so the same folder always gives
/// the same order.
pub fn folder_seed(folder: &Path) -> u64 {
    stable_hash(0, &folder.to_string_lossy())
}

/// A deterministic shuffle of an image list.
///
/// The order depends only on the file names and the seed. The same list and
/// seed always give the same order, and every image stays in the list.
pub fn shuffle_images(images: &[PathBuf], seed: u64) -> Vec<PathBuf> {
    let mut shuffled: Vec<(u64, PathBuf)> = images
        .iter()
        .map(|path| {
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy();
            let hash = stable_hash(seed, &name);
            (hash, path.clone())
        })
        .collect();
    shuffled.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    shuffled.into_iter().map(|(_, path)| path).collect()
}

/// Slideshow state for time-based progression.
#[derive(Clone, Debug)]
pub struct SlideshowState {
    pub images: Vec<PathBuf>,
    pub current_index: usize,
    pub interval: Duration,
    pub last_advance: SystemTime,
}

impl SlideshowState {
    pub fn new(images: Vec<PathBuf>, interval: Duration) -> Self {
        Self {
            images,
            current_index: 0,
            interval,
            last_advance: SystemTime::now(),
        }
    }

    /// Advance the slideshow if enough time has passed. Returns the new
    /// current path if advanced.
    pub fn advance_if_due(&mut self) -> Option<PathBuf> {
        let now = SystemTime::now();
        let elapsed = now
            .duration_since(self.last_advance)
            .unwrap_or(Duration::ZERO);
        if elapsed >= self.interval && !self.images.is_empty() {
            self.current_index = (self.current_index + 1) % self.images.len();
            self.last_advance = now;
            Some(self.images[self.current_index].clone())
        } else {
            None
        }
    }

    pub fn current_path(&self) -> Option<&PathBuf> {
        self.images.get(self.current_index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn settings_default_is_valid() {
        let s = WallpaperSettings::new();
        // Default has no paths, should validate (no paths to check)
        assert!(s.validate().is_ok());
    }

    #[test]
    fn static_path_empty_is_error() {
        let s = WallpaperSettings {
            mode: WallpaperMode::Static,
            static_path: Some(String::new()),
            ..WallpaperSettings::new()
        };
        assert!(s.validate().is_err());
    }

    #[test]
    fn slideshow_interval_zero_is_error() {
        let s = WallpaperSettings {
            mode: WallpaperMode::Slideshow,
            slideshow_folder: Some("/tmp".to_owned()),
            interval_seconds: 0,
            ..WallpaperSettings::new()
        };
        assert!(s.validate().is_err());
    }

    #[test]
    fn scan_images_returns_sorted_list() {
        let dir =
            std::env::temp_dir().join(format!("rshell-wp-test-{}-{}", std::process::id(), line!()));
        let _ = fs::create_dir_all(&dir);
        let p1 = dir.join("b.png");
        let p2 = dir.join("a.png");
        fs::write(&p1, b"fake").unwrap();
        fs::write(&p2, b"fake").unwrap();
        // scan_images checks is_file but not decode, so fake files pass scan
        let result = scan_images(&dir);
        assert!(result.is_ok());
        let imgs = result.unwrap();
        assert_eq!(imgs.len(), 2);
        assert!(imgs[0].ends_with("a.png"));
        assert!(imgs[1].ends_with("b.png"));
    }

    #[test]
    fn scan_images_empty_folder_errors() {
        let dir =
            std::env::temp_dir().join(format!("rshell-wp-test-{}-{}", std::process::id(), line!()));
        let _ = fs::create_dir_all(&dir);
        let result = scan_images(&dir);
        assert!(result.is_err());
    }

    #[test]
    fn validate_image_rejects_missing() {
        let result = validate_image(Path::new("/nonexistent/image.png"));
        assert!(result.is_err());
    }

    #[test]
    fn slideshow_advance_respects_interval() {
        let dir =
            std::env::temp_dir().join(format!("rshell-wp-test-{}-{}", std::process::id(), line!()));
        let _ = fs::create_dir_all(&dir);
        let p1 = dir.join("a.png");
        let p2 = dir.join("b.png");
        fs::write(&p1, b"fake").unwrap();
        fs::write(&p2, b"fake").unwrap();
        let images = vec![p1.clone(), p2.clone()];
        let mut state = SlideshowState::new(images, Duration::from_secs(3600));
        // Should not advance immediately (interval not elapsed)
        assert!(state.advance_if_due().is_none());
        assert_eq!(state.current_index, 0);
    }

    #[test]
    fn slideshow_advance_wraps_around() {
        let dir =
            std::env::temp_dir().join(format!("rshell-wp-test-{}-{}", std::process::id(), line!()));
        let _ = fs::create_dir_all(&dir);
        let p1 = dir.join("a.png");
        let p2 = dir.join("b.png");
        fs::write(&p1, b"fake").unwrap();
        fs::write(&p2, b"fake").unwrap();
        let images = vec![p1.clone(), p2.clone()];
        let mut state = SlideshowState::new(images, Duration::ZERO);
        let advanced = state.advance_if_due();
        assert!(advanced.is_some());
        assert_eq!(state.current_index, 1);
        // Advance again should wrap
        let advanced2 = state.advance_if_due();
        assert!(advanced2.is_some());
        assert_eq!(state.current_index, 0);
    }

    #[test]
    fn a_missing_optional_setting_uses_the_default() {
        let settings: WallpaperSettings = serde_json::from_str(r#"{"mode":"static"}"#).unwrap();
        assert_eq!(settings.interval_seconds, 30);
        assert_eq!(settings.fit, WallpaperFit::Fill);
        assert!(!settings.shuffle);
    }

    #[test]
    fn a_shuffled_list_is_deterministic_and_complete() {
        let images = vec![
            PathBuf::from("/images/a.png"),
            PathBuf::from("/images/b.png"),
            PathBuf::from("/images/c.png"),
        ];
        let first = shuffle_images(&images, folder_seed(Path::new("/images")));
        let second = shuffle_images(&images, folder_seed(Path::new("/images")));
        assert_eq!(first, second);
        assert_eq!(first.len(), images.len());
        for image in images {
            assert!(first.contains(&image));
        }
    }

    #[test]
    fn different_folders_can_have_different_shuffled_orders() {
        let images = vec![
            PathBuf::from("/one/a.png"),
            PathBuf::from("/one/b.png"),
            PathBuf::from("/one/c.png"),
        ];
        let first = shuffle_images(&images, folder_seed(Path::new("/one")));
        let second = shuffle_images(&images, folder_seed(Path::new("/two")));
        assert_ne!(first, second);
    }

    #[test]
    fn save_and_load_settings_roundtrip() {
        let dir =
            std::env::temp_dir().join(format!("rshell-wp-test-{}-{}", std::process::id(), line!()));
        let _ = fs::create_dir_all(&dir);
        // Override config dir via env not possible in test; test serialization directly
        let settings = WallpaperSettings {
            mode: WallpaperMode::Slideshow,
            slideshow_folder: Some("/tmp/wallpapers".to_owned()),
            interval_seconds: 60,
            static_path: None,
            fit: WallpaperFit::Cover,
            shuffle: true,
        };
        let json = serde_json::to_string_pretty(&settings).unwrap();
        let loaded: WallpaperSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(settings, loaded);
    }
}

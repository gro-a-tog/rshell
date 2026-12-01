//! Wallpaper settings, persistence, and slideshow scheduling.
//!
//! Pure Rust state (no GPUI). Handles wallpaper mode selection, file
//! scanning, and settings persistence to the XDG config directory.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use crate::Result;
use crate::services::output_router::Area;
use crate::theme::{Backdrop, Color};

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

/// A rectangle of image pixels, from `(left, top)` up to but not including
/// `(right, bottom)`.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ImageRegion {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

impl WallpaperFit {
    /// The size the image is drawn at on an output, both in logical px. The
    /// drawn image is centred on the output and clipped to it.
    pub fn drawn_size(self, output: [f32; 2], image: [f32; 2]) -> [f32; 2] {
        let horizontal = output[0] / image[0];
        let vertical = output[1] / image[1];
        match self {
            Self::Fill => output,
            Self::Fit => image.map(|dimension| dimension * horizontal.min(vertical)),
            Self::Cover => image.map(|dimension| dimension * horizontal.max(vertical)),
            Self::Center => image,
        }
    }

    /// The image pixels that the output shows in `area`, with the pixels
    /// around them that scaling can blend in. `None` when the image does not
    /// cover the whole of `area` that is on the output, because what shows
    /// beside the image is not the wallpaper.
    pub fn image_region(
        self,
        output: [i32; 2],
        image: [u32; 2],
        area: Area,
    ) -> Option<ImageRegion> {
        let area = area.clipped(output)?;
        if image.contains(&0) {
            return None;
        }
        let output = output.map(|dimension| dimension as f32);
        let size = image.map(|dimension| dimension as f32);
        let drawn = self.drawn_size(output, size);
        let span = |axis: usize, start: i32, length: i32| {
            // The drawn image is centred, so it starts this far from the
            // output's edge, or beyond the edge when the offset is negative.
            let offset = (output[axis] - drawn[axis]) / 2.;
            let (start, end) = (start as f32 - offset, (start + length) as f32 - offset);
            // An edge that falls between two pixels may leave one uncovered.
            let slack = if offset > 0. { 1. } else { 0. };
            if start < slack || end > drawn[axis] - slack {
                return None;
            }
            // Scaling blends each output pixel from the image pixels around
            // its position: one of them, or as many as the image is reduced by.
            let scale = size[axis] / drawn[axis];
            let blend = scale.ceil().max(1.) + 1.;
            let first = ((start * scale).floor() - blend).max(0.);
            let last = ((end * scale).ceil() + blend).min(size[axis]);
            Some((first as u32, last as u32))
        };
        let (left, right) = span(0, area.x, area.width)?;
        let (top, bottom) = span(1, area.y, area.height)?;
        Some(ImageRegion {
            left,
            top,
            right,
            bottom,
        })
    }
}

/// The range of the colours in `region` of a BGRA image `width` pixels wide:
/// the least and the greatest of each channel over every pixel, so that one
/// dark pixel counts in full. `None` when the region is empty, reaches
/// outside the image, or holds a pixel that is not opaque, because what shows
/// through that pixel is not the wallpaper.
pub fn measure_backdrop(pixels: &[u8], width: u32, region: ImageRegion) -> Option<Backdrop> {
    let ImageRegion {
        left,
        top,
        right,
        bottom,
    } = region;
    if left >= right || top >= bottom || right > width {
        return None;
    }
    let (width, left, right) = (width as usize, left as usize, right as usize);
    let mut least = [u8::MAX; 3];
    let mut greatest = [u8::MIN; 3];
    for row in top as usize..bottom as usize {
        let start = row.checked_mul(width)?;
        let line = pixels.get((start + left) * 4..(start + right) * 4)?;
        for &[blue, green, red, alpha] in line.as_chunks::<4>().0 {
            if alpha != u8::MAX {
                return None;
            }
            for (index, channel) in [red, green, blue].into_iter().enumerate() {
                least[index] = least[index].min(channel);
                greatest[index] = greatest[index].max(channel);
            }
        }
    }
    let [red, green, blue] = least;
    let darkest = Color::from_rgb(red, green, blue);
    let [red, green, blue] = greatest;
    Some(Backdrop {
        darkest,
        lightest: Color::from_rgb(red, green, blue),
    })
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
    /// Validate the settings. Returns an error message if invalid.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    pub fn validate(&self) -> Result<()> {
        match self.mode {
            WallpaperMode::Static => {
                if let Some(path) = &self.static_path {
                    if path.is_empty() {
                        return Err("static image path is empty".into());
                    }
                    let p = Path::new(path);
                    if !p.exists() {
                        return Err(format!("static image path does not exist: {path}").into());
                    }
                    if !p.is_file() {
                        return Err(format!("static image path is not a file: {path}").into());
                    }
                }
            }
            WallpaperMode::Slideshow => {
                if let Some(folder) = &self.slideshow_folder {
                    if folder.is_empty() {
                        return Err("slideshow folder is empty".into());
                    }
                    let p = Path::new(folder);
                    if !p.exists() {
                        return Err(format!("slideshow folder does not exist: {folder}").into());
                    }
                    if !p.is_dir() {
                        return Err(format!("slideshow path is not a directory: {folder}").into());
                    }
                }
                if self.interval_seconds == 0 {
                    return Err("slideshow interval must be positive".into());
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
#[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
pub fn load_settings() -> WallpaperSettings {
    let path = settings_path();
    if !path.exists() {
        return WallpaperSettings::default();
    }
    match fs::read_to_string(&path) {
        Ok(content) => serde_json::from_str(&content).unwrap_or_default(),
        Err(_) => WallpaperSettings::default(),
    }
}

/// Save settings to disk with atomic write.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
pub fn save_settings(settings: &WallpaperSettings) -> Result<()> {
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
#[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
pub fn scan_images(folder: &Path) -> Result<Vec<PathBuf>> {
    if !folder.exists() {
        return Err(format!("folder does not exist: {}", folder.display()).into());
    }
    if !folder.is_dir() {
        return Err(format!("not a directory: {}", folder.display()).into());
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
        return Err(format!("no images found in: {}", folder.display()).into());
    }
    Ok(images)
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

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use std::fs;

    #[test]
    fn test_services_wallpaper_image_region_fill_scales_each_axis_on_its_own() -> Result<()> {
        // -- Setup & Fixtures
        // A 2560x1440 image stretched over a 1280x720 output: 2 image px for
        // each output px, and 3 px of blend beside them.
        let bar = Area::new(0, 0, 1280, 36);

        // -- Exec
        let region = WallpaperFit::Fill
            .image_region([1280, 720], [2560, 1440], bar)
            .ok_or("Should cover the bar")?;

        // -- Check
        assert_eq!(
            region,
            ImageRegion {
                left: 0,
                top: 0,
                right: 2560,
                bottom: 75
            }
        );

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_image_region_fill_follows_an_unequal_stretch() -> Result<()> {
        // -- Setup & Fixtures
        // A square image on a wide output: 1 image px across and 2 down for
        // each output px.
        let area = Area::new(100, 100, 200, 50);

        // -- Exec
        let region = WallpaperFit::Fill
            .image_region([1000, 500], [1000, 1000], area)
            .ok_or("Should cover the area")?;

        // -- Check
        assert_eq!(
            region,
            ImageRegion {
                left: 98,
                top: 197,
                right: 302,
                bottom: 303
            }
        );

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_image_region_fit_has_no_image_in_the_letterbox() -> Result<()> {
        // -- Setup & Fixtures
        // A 1440x1440 image fitted in 1280x720 is 720 px wide, from x = 280.
        let fit = WallpaperFit::Fit;
        let (output, image) = ([1280, 720], [1440, 1440]);

        // -- Exec & Check
        // The bar spans the whole width, bars of the letterbox included.
        assert_eq!(
            fit.image_region(output, image, Area::new(0, 0, 1280, 36)),
            None
        );
        // A panel inside the image maps at 2 image px for each px.
        let region = fit
            .image_region(output, image, Area::new(640, 360, 72, 72))
            .ok_or("Should cover the panel")?;
        assert_eq!(
            region,
            ImageRegion {
                left: 717,
                top: 717,
                right: 867,
                bottom: 867
            }
        );

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_image_region_cover_skips_the_cropped_edges() -> Result<()> {
        // -- Setup & Fixtures
        // A 1000x1000 image covering 1280x720 is drawn 1280 px square and
        // loses 280 px above and below, which is 218.75 image px.
        let bar = Area::new(0, 0, 1280, 36);

        // -- Exec
        let region = WallpaperFit::Cover
            .image_region([1280, 720], [1000, 1000], bar)
            .ok_or("Should cover the bar")?;

        // -- Check
        assert_eq!(
            region,
            ImageRegion {
                left: 0,
                top: 216,
                right: 1000,
                bottom: 249
            }
        );

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_image_region_center_maps_pixel_for_pixel() -> Result<()> {
        // -- Setup & Fixtures
        let fit = WallpaperFit::Center;
        let bar = Area::new(0, 0, 1280, 36);

        // -- Exec & Check
        // A small image in the middle leaves the bar over no image at all.
        assert_eq!(fit.image_region([1280, 720], [400, 300], bar), None);
        // A larger one is cropped: 640 px off each side and 360 off the top.
        let region = fit
            .image_region([1280, 720], [2560, 1440], bar)
            .ok_or("Should cover the bar")?;
        assert_eq!(
            region,
            ImageRegion {
                left: 638,
                top: 358,
                right: 1922,
                bottom: 398
            }
        );

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_image_region_area_off_the_output_has_none() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            WallpaperFit::Fill.image_region([1280, 720], [1280, 720], Area::new(1300, 0, 10, 10)),
            None
        );
        assert_eq!(
            WallpaperFit::Fill.image_region([1280, 720], [0, 0], Area::new(0, 0, 10, 10)),
            None
        );

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_measure_backdrop_takes_each_channel_from_every_pixel() -> Result<()>
    {
        // -- Setup & Fixtures
        // Four BGRA pixels in a row; the last lies outside the region.
        let pixels = [
            [200, 150, 100, 255],
            [10, 220, 90, 255],
            [120, 130, 250, 255],
            [0, 0, 0, 255],
        ]
        .concat();
        let region = ImageRegion {
            left: 0,
            top: 0,
            right: 3,
            bottom: 1,
        };

        // -- Exec
        let backdrop = measure_backdrop(&pixels, 4, region).ok_or("Should measure")?;

        // -- Check
        // One dark blue channel counts in full, with no averaging.
        assert_eq!(backdrop.darkest, Color::from_rgb(90, 130, 10));
        assert_eq!(backdrop.lightest, Color::from_rgb(250, 220, 200));

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_measure_backdrop_rejects_what_is_not_opaque_wallpaper() -> Result<()>
    {
        // -- Setup & Fixtures
        let pixels = [[9, 9, 9, 255], [9, 9, 9, 128]].concat();
        let region = |right| ImageRegion {
            left: 0,
            top: 0,
            right,
            bottom: 1,
        };

        // -- Exec & Check
        assert!(measure_backdrop(&pixels, 2, region(1)).is_some());
        // A see-through pixel shows something that is not the wallpaper.
        assert_eq!(measure_backdrop(&pixels, 2, region(2)), None);
        assert_eq!(measure_backdrop(&pixels, 2, region(3)), None);
        assert_eq!(measure_backdrop(&pixels, 2, region(0)), None);

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_validate_default_is_valid() -> Result<()> {
        // -- Setup & Fixtures
        let s = WallpaperSettings::default();

        // -- Exec & Check
        // Default has no paths, should validate (no paths to check)
        assert!(s.validate().is_ok());

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_validate_static_path_empty_is_error() -> Result<()> {
        // -- Setup & Fixtures
        let s = WallpaperSettings {
            mode: WallpaperMode::Static,
            static_path: Some(String::new()),
            ..WallpaperSettings::default()
        };

        // -- Exec & Check
        assert!(s.validate().is_err());

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_validate_slideshow_interval_zero_is_error() -> Result<()> {
        // -- Setup & Fixtures
        let s = WallpaperSettings {
            mode: WallpaperMode::Slideshow,
            slideshow_folder: Some("/tmp".to_owned()),
            interval_seconds: 0,
            ..WallpaperSettings::default()
        };

        // -- Exec & Check
        assert!(s.validate().is_err());

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_scan_images_returns_sorted_list() -> Result<()> {
        // -- Setup & Fixtures
        let dir =
            std::env::temp_dir().join(format!("rshell-wp-test-{}-{}", std::process::id(), line!()));
        let _ = fs::create_dir_all(&dir);
        let p1 = dir.join("b.png");
        let p2 = dir.join("a.png");
        fs::write(&p1, b"fake")?;
        fs::write(&p2, b"fake")?;

        // -- Exec
        // scan_images checks is_file but not decode, so fake files pass scan
        let result = scan_images(&dir);

        // -- Check
        assert!(result.is_ok());
        let imgs = result?;
        assert_eq!(imgs.len(), 2);
        assert!(imgs[0].ends_with("a.png"));
        assert!(imgs[1].ends_with("b.png"));

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_scan_images_empty_folder_errors() -> Result<()> {
        // -- Setup & Fixtures
        let dir =
            std::env::temp_dir().join(format!("rshell-wp-test-{}-{}", std::process::id(), line!()));
        let _ = fs::create_dir_all(&dir);

        // -- Exec
        let result = scan_images(&dir);

        // -- Check
        assert!(result.is_err());

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_settings_deserialize_missing_optional_uses_default() -> Result<()> {
        // -- Exec
        let settings: WallpaperSettings = serde_json::from_str(r#"{"mode":"static"}"#)?;

        // -- Check
        assert_eq!(settings.interval_seconds, 30);
        assert_eq!(settings.fit, WallpaperFit::Fill);
        assert!(!settings.shuffle);

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_shuffle_images_is_deterministic_and_complete() -> Result<()> {
        // -- Setup & Fixtures
        let images = vec![
            PathBuf::from("/images/a.png"),
            PathBuf::from("/images/b.png"),
            PathBuf::from("/images/c.png"),
        ];

        // -- Exec
        let first = shuffle_images(&images, folder_seed(Path::new("/images")));
        let second = shuffle_images(&images, folder_seed(Path::new("/images")));

        // -- Check
        assert_eq!(first, second);
        assert_eq!(first.len(), images.len());
        for image in images {
            assert!(first.contains(&image));
        }

        Ok(())
    }

    #[test]
    fn test_services_wallpaper_shuffle_images_different_folders_can_differ() -> Result<()> {
        // -- Setup & Fixtures
        let images = vec![
            PathBuf::from("/one/a.png"),
            PathBuf::from("/one/b.png"),
            PathBuf::from("/one/c.png"),
        ];

        // -- Exec
        let first = shuffle_images(&images, folder_seed(Path::new("/one")));
        let second = shuffle_images(&images, folder_seed(Path::new("/two")));

        // -- Check
        assert_ne!(first, second);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_services_wallpaper_settings_serialize_roundtrip() -> Result<()> {
        // -- Setup & Fixtures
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

        // -- Exec
        let json = serde_json::to_string_pretty(&settings)?;
        let loaded: WallpaperSettings = serde_json::from_str(&json)?;

        // -- Check
        assert_eq!(settings, loaded);

        Ok(())
    }
}

// endregion: --- Tests

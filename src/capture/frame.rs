use std::sync::Arc;

use image::{Frame, RgbaImage};

use crate::Result;

/// The shared-memory pixel format used by the capture adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CapturePixelFormat {
    /// Wayland `WL_SHM_FORMAT_ARGB8888`.
    Argb8888,

    /// Wayland `WL_SHM_FORMAT_XRGB8888`.
    Xrgb8888,
}

/// One captured compositor frame.
#[derive(Clone, Debug)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: CapturePixelFormat,
    pub bytes: Vec<u8>,
    pub dropped_frames: u64,
}

pub(crate) fn frame_to_render_image(frame: &CapturedFrame) -> Result<Arc<gpui_kit::RenderImage>> {
    let image = captured_pixels(frame)?;
    Ok(Arc::new(gpui_kit::RenderImage::new(vec![Frame::new(
        image,
    )])))
}

pub(crate) fn frame_to_thumbnail(frame: &CapturedFrame) -> Result<Arc<gpui_kit::RenderImage>> {
    let image = captured_pixels(frame)?;
    let image = image::DynamicImage::ImageRgba8(image)
        .thumbnail(256, 160)
        .into_rgba8();
    Ok(Arc::new(gpui_kit::RenderImage::new(vec![Frame::new(
        image,
    )])))
}

// region:    --- Support

fn captured_pixels(frame: &CapturedFrame) -> Result<RgbaImage> {
    let width = usize::try_from(frame.width).map_err(|_| "frame width does not fit usize")?;
    let height = usize::try_from(frame.height).map_err(|_| "frame height does not fit usize")?;
    let stride = usize::try_from(frame.stride).map_err(|_| "frame stride does not fit usize")?;
    let row_bytes = width
        .checked_mul(4)
        .ok_or_else(|| "frame row size overflowed".to_owned())?;
    if stride < row_bytes {
        return Err(format!(
            "frame stride {stride} is smaller than the required row size {row_bytes}"
        )
        .into());
    }

    let expected = stride
        .checked_mul(height)
        .ok_or_else(|| "frame size overflowed".to_owned())?;
    if frame.bytes.len() < expected {
        return Err(format!(
            "frame contains {} bytes, but {expected} bytes are required",
            frame.bytes.len()
        )
        .into());
    }

    let mut pixels = Vec::with_capacity(row_bytes * height);
    for row in 0..height {
        let start = row * stride;
        pixels.extend_from_slice(&frame.bytes[start..start + row_bytes]);
    }

    if frame.format == CapturePixelFormat::Xrgb8888 {
        for pixel in pixels.as_chunks_mut::<4>().0.iter_mut() {
            pixel[3] = 0xff;
        }
    }

    // GPUI render images use BGRA byte order. Wayland ARGB8888 and XRGB8888
    // shared-memory buffers already use that byte order on little-endian hosts.
    RgbaImage::from_raw(width as u32, height as u32, pixels)
        .ok_or_else(|| "failed to construct the GPUI render image".into())
}

// endregion: --- Support

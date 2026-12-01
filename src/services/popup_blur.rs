//! Background blur clipped to the current overlay shape.

use std::{
    collections::HashMap,
    io::{Read, Write},
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, PoisonError},
};

use gpui_kit::{Pixels, Point};
use log::warn;
use uuid::Uuid;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer, wl_compositor, wl_output, wl_region, wl_registry, wl_shm, wl_shm_pool,
        wl_surface,
    },
};
use wayland_protocols::{
    ext::background_effect::v1::client::{
        ext_background_effect_manager_v1 as effect_manager,
        ext_background_effect_surface_v1 as effect_surface,
    },
    wp::viewporter::client::{wp_viewport, wp_viewporter},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1 as layer_shell, zwlr_layer_surface_v1 as layer_surface,
};

use super::display_socket::{self, DisplaySocket};
use super::popup_backdrop::{run_with_control, transparent_buffer};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub output: Uuid,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

type Rectangle = (i32, i32, i32, i32);
type PendingMask = Arc<Mutex<Option<Mask>>>;

/// The part of the blur surface the compositor blurs: nothing, or the inside
/// of an outline in the surface's px.
#[derive(Clone, PartialEq)]
pub enum Mask {
    Empty,
    Outline(Vec<Point<Pixels>>),
}

impl Mask {
    fn rectangles(self, placement: Placement) -> Vec<Rectangle> {
        match self {
            Self::Empty => Vec::new(),
            Self::Outline(points) => mask_rectangles(&points, placement.width, placement.height),
        }
    }
}

pub struct PopupBlur {
    control: UnixStream,
    pending: PendingMask,
}

/// The blur behind one card whose layer surface is larger than the card,
/// such as a surface with room for the card's shadow.
///
/// It keeps one [`PopupBlur`] in step with the surface: [`CardBlur::sync`]
/// starts it, moves it when the surface moves, and changes what it blurs.
#[derive(Default)]
pub struct CardBlur {
    blur: Option<(Placement, PopupBlur, Mask)>,
}

impl CardBlur {
    /// Blur `mask` of the surface at `placement`, on `display`. No
    /// `placement` ends the blur, for a surface that is not placed yet or
    /// must not be blurred. So does no `display`: a shell without one, such
    /// as a shell built for a test, has nothing to blur.
    pub fn sync(
        &mut self,
        display: Option<&DisplaySocket>,
        placement: Option<Placement>,
        mask: Mask,
    ) {
        let Some((display, placement)) =
            display.zip(placement.filter(|placement| placement.width > 0 && placement.height > 0))
        else {
            self.blur = None;
            return;
        };
        if self
            .blur
            .as_ref()
            .is_none_or(|(current, _, _)| *current != placement)
        {
            self.blur = match PopupBlur::start(display.clone(), placement) {
                Ok(blur) => Some((placement, blur, Mask::Empty)),
                Err(error) => {
                    warn!("popup blur unavailable: {error}");
                    None
                }
            };
        }
        if let Some((_, blur, current)) = &mut self.blur
            && *current != mask
        {
            current.clone_from(&mask);
            blur.set_mask(mask);
        }
    }
}

impl PopupBlur {
    /// Start the worker that puts a blur surface at `placement` over its own
    /// connection to `display`.
    pub fn start(display: DisplaySocket, placement: Placement) -> std::io::Result<Self> {
        let (control, worker) = UnixStream::pair()?;
        control.set_nonblocking(true)?;
        let pending = PendingMask::default();
        let worker_pending = pending.clone();
        std::thread::Builder::new()
            .name(crate::services::thread_name::POPUP_BLUR.to_owned())
            .spawn(move || {
                if let Err(error) = run(worker, &display, placement, worker_pending) {
                    warn!("popup blur unavailable: {error}");
                }
            })?;
        Ok(Self { control, pending })
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    pub fn set_mask(&self, mask: Mask) {
        // Keep the latest mask if the compositor falls behind the animation.
        *self.pending.lock().unwrap_or_else(PoisonError::into_inner) = Some(mask);
        let _ = (&self.control).write(&[1]);
    }
}

impl Drop for PopupBlur {
    fn drop(&mut self) {
        let _ = self.control.shutdown(std::net::Shutdown::Both);
    }
}

struct Blur {
    outputs: HashMap<Uuid, wl_output::WlOutput>,
}

struct Surface {
    surface: wl_surface::WlSurface,
    viewport: wp_viewport::WpViewport,
    buffer: wl_buffer::WlBuffer,
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
fn run(
    control: UnixStream,
    display: &DisplaySocket,
    placement: Placement,
    pending: PendingMask,
) -> crate::Result<()> {
    let connection = display_socket::connect_to(Some(display))?;
    let (globals, mut queue) = registry_queue_init::<Blur>(&connection)?;
    let qh = queue.handle();
    let Ok(manager) =
        globals.bind::<effect_manager::ExtBackgroundEffectManagerV1, _, _>(&qh, 1..=1, ())
    else {
        return Ok(());
    };
    let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 3..=4, ())?;
    let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ())?;
    let shell: layer_shell::ZwlrLayerShellV1 = globals.bind(&qh, 1..=1, ())?;
    let viewporter: wp_viewporter::WpViewporter = globals.bind(&qh, 1..=1, ())?;
    let mut state = Blur {
        outputs: HashMap::new(),
    };
    for global in globals.contents().clone_list() {
        if global.interface == wl_output::WlOutput::interface().name && global.version >= 4 {
            globals
                .registry()
                .bind::<wl_output::WlOutput, _, _>(global.name, 4, &qh, ());
        }
    }
    queue.roundtrip(&mut state)?;
    let Some(output) = state.outputs.get(&placement.output) else {
        return Ok(());
    };
    let surface = compositor.create_surface(&qh, ());
    let viewport = viewporter.get_viewport(&surface, &qh, ());
    let buffer = transparent_buffer(&shm, &qh)?;
    let layer = shell.get_layer_surface(
        &surface,
        Some(output),
        layer_shell::Layer::Top,
        "rshell-popup-blur".to_owned(),
        &qh,
        Surface {
            surface: surface.clone(),
            viewport,
            buffer,
        },
    );
    layer.set_anchor(layer_surface::Anchor::Top | layer_surface::Anchor::Left);
    layer.set_exclusive_zone(-1);
    layer.set_margin(placement.y, 0, 0, placement.x);
    layer.set_size(placement.width as u32, placement.height as u32);
    let region = compositor.create_region(&qh, ());
    surface.set_input_region(Some(&region));
    region.destroy();
    let effect = manager.get_background_effect(&surface, &qh, ());
    surface.commit();

    let mut current = Vec::new();
    run_with_control(&mut queue, &mut state, control, |control| {
        let mut signals = [0; 64];
        if !matches!(control.read(&mut signals), Ok(count) if count > 0) {
            return false;
        }
        let mask = pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mask) = mask
            && surface.is_alive()
        {
            let rectangles = mask.rectangles(placement);
            if rectangles != current {
                let region = compositor.create_region(&qh, ());
                for &(x, y, w, h) in &rectangles {
                    region.add(x, y, w, h);
                }
                effect.set_blur_region(Some(&region));
                region.destroy();
                surface.commit();
                current = rectangles;
            }
        }
        true
    })
}

pub(crate) fn mask_rectangles(
    outline: &[Point<Pixels>],
    width: i32,
    height: i32,
) -> Vec<Rectangle> {
    let mut rectangles: Vec<Rectangle> = Vec::new();
    let mut intersections = Vec::new();
    let edges = outline.iter().zip(outline.iter().cycle().skip(1));
    for row in 0..height {
        let y = row as f32 + 0.5;
        intersections.clear();
        for (a, b) in edges.clone() {
            let ay = f32::from(a.y);
            let by = f32::from(b.y);
            if (ay <= y && y < by) || (by <= y && y < ay) {
                let x = f32::from(a.x) + f32::from(b.x - a.x) * ((y - ay) / (by - ay));
                intersections.push(x);
            }
        }
        intersections.sort_unstable_by(f32::total_cmp);
        for span in intersections.as_chunks::<2>().0 {
            let left = (span[0].ceil() as i32).clamp(0, width);
            let right = (span[1].floor() as i32).clamp(0, width);
            if right <= left {
                continue;
            }
            if let Some((x, top, w, h)) = rectangles.last_mut()
                && *x == left
                && *w == right - left
                && *top + *h == row
            {
                *h += 1;
            } else {
                rectangles.push((left, row, right - left, 1));
            }
        }
    }
    rectangles
}

delegate_noop!(Blur: ignore wl_compositor::WlCompositor);
delegate_noop!(Blur: ignore wl_region::WlRegion);
delegate_noop!(Blur: ignore wl_surface::WlSurface);
delegate_noop!(Blur: ignore wl_shm::WlShm);
delegate_noop!(Blur: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Blur: ignore wl_buffer::WlBuffer);
delegate_noop!(Blur: ignore wp_viewporter::WpViewporter);
delegate_noop!(Blur: ignore wp_viewport::WpViewport);
delegate_noop!(Blur: ignore layer_shell::ZwlrLayerShellV1);
delegate_noop!(Blur: ignore effect_manager::ExtBackgroundEffectManagerV1);
delegate_noop!(Blur: ignore effect_surface::ExtBackgroundEffectSurfaceV1);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Blur {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, ()> for Blur {
    fn event(
        state: &mut Self,
        output: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            state.outputs.insert(
                Uuid::new_v5(&Uuid::NAMESPACE_DNS, name.as_bytes()),
                output.clone(),
            );
        }
    }
}

impl Dispatch<layer_surface::ZwlrLayerSurfaceV1, Surface> for Blur {
    fn event(
        _: &mut Self,
        layer: &layer_surface::ZwlrLayerSurfaceV1,
        event: layer_surface::Event,
        data: &Surface,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            layer_surface::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer.ack_configure(serial);
                if width > 0 && height > 0 {
                    data.viewport.set_destination(width as i32, height as i32);
                    data.surface.attach(Some(&data.buffer), 0, 0);
                    data.surface.damage(0, 0, width as i32, height as i32);
                    data.surface.commit();
                }
            }
            layer_surface::Event::Closed => {
                layer.destroy();
                data.viewport.destroy();
                data.surface.destroy();
            }
            _ => {}
        }
    }
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>; // For tests.

    use std::time::Duration;

    use super::*;
    use crate::services::display_socket::Decoy;

    const PLACEMENT: Placement = Placement {
        output: Uuid::nil(),
        x: 0,
        y: 0,
        width: 320,
        height: 200,
    };

    #[test]
    fn test_services_popup_blur_card_blur_sync_without_a_display_starts_no_blur() -> Result<()> {
        // -- Setup & Fixtures
        let mut blur = CardBlur::default();

        // -- Exec
        // A shell built for a test has no display to hand over.
        blur.sync(None, Some(PLACEMENT), Mask::Empty);

        // -- Check
        assert!(blur.blur.is_none());

        Ok(())
    }

    #[test]
    fn test_services_popup_blur_card_blur_sync_connects_to_the_display_it_is_handed() -> Result<()>
    {
        // -- Setup & Fixtures
        let decoy = Decoy::new("popup-blur")?;
        let mut blur = CardBlur::default();

        // -- Exec
        blur.sync(Some(&decoy.socket), Some(PLACEMENT), Mask::Empty);
        let connected = decoy.connected_within(Duration::from_secs(5));
        let started = blur.blur.is_some();
        blur.sync(Some(&decoy.socket), None, Mask::Empty);

        // -- Check
        assert!(started, "Should start the blur worker");
        assert!(connected, "Should connect to the display it was handed");
        assert!(blur.blur.is_none(), "Should end the blur with no placement");

        Ok(())
    }
}

// endregion: --- Tests

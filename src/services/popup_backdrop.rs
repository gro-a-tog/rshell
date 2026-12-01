//! Transparent Wayland click targets behind a visible popup.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;

use log::warn;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{MemfdFlags, memfd_create};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer, wl_compositor, wl_output, wl_pointer, wl_region, wl_registry, wl_seat, wl_shm,
        wl_shm_pool, wl_surface,
    },
};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

use super::display_socket::DisplaySocket;

pub struct PopupBackdrop(UnixStream);

impl PopupBackdrop {
    /// Put a click target on every output of `display`. The receiver gets a
    /// message for each press on one.
    pub fn start(display: DisplaySocket) -> std::io::Result<(Self, async_channel::Receiver<()>)> {
        let (cancel, wait) = UnixStream::pair()?;
        let (dismiss, events) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name(crate::services::thread_name::POPUP_BACKDROP.to_owned())
            .spawn(move || {
                if let Err(error) = run(&display, wait, dismiss) {
                    warn!("popup backdrop unavailable: {error}");
                }
            })?;
        Ok((Self(cancel), events))
    }

    /// Take the presses on the click targets, as they do from the start, or
    /// let them through to what lies under them. The targets stay mapped
    /// either way: a compositor that unmaps a layer surface under the pointer
    /// moves the keyboard to a window, away from the popup.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
    pub fn set_catching(&self, catching: bool) {
        // A helper that has stopped has no targets left to change.
        let _ = (&self.0).write_all(&[u8::from(catching)]);
    }
}

impl Drop for PopupBackdrop {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

struct Surface {
    surface: wl_surface::WlSurface,
    viewport: wp_viewport::WpViewport,
}

struct Backdrop {
    buffer: wl_buffer::WlBuffer,
    dismiss: async_channel::Sender<()>,
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
fn run(
    display: &DisplaySocket,
    cancel: UnixStream,
    dismiss: async_channel::Sender<()>,
) -> crate::Result<()> {
    let connection = display.connect()?;
    let (globals, mut queue) = registry_queue_init::<Backdrop>(&connection)?;
    let qh = queue.handle();
    let compositor: wl_compositor::WlCompositor = globals.bind(&qh, 3..=4, ())?;
    let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ())?;
    let layer_shell: zwlr_layer_shell_v1::ZwlrLayerShellV1 = globals.bind(&qh, 1..=1, ())?;
    let viewporter: wp_viewporter::WpViewporter = globals.bind(&qh, 1..=1, ())?;

    let buffer = transparent_buffer(&shm, &qh)?;
    let registry = globals.registry();
    let devices = globals.contents().clone_list();
    let mut surfaces = Vec::new();
    for global in devices {
        match global.interface.as_str() {
            "wl_seat" => {
                registry.bind::<wl_seat::WlSeat, _, _>(global.name, global.version.min(5), &qh, ());
            }
            "wl_output" => {
                let output = registry.bind::<wl_output::WlOutput, _, _>(global.name, 1, &qh, ());
                let surface = compositor.create_surface(&qh, ());
                let viewport = viewporter.get_viewport(&surface, &qh, ());
                let layer = layer_shell.get_layer_surface(
                    &surface,
                    Some(&output),
                    zwlr_layer_shell_v1::Layer::Top,
                    "rshell-popup-backdrop".to_owned(),
                    &qh,
                    Surface {
                        surface: surface.clone(),
                        viewport,
                    },
                );
                use zwlr_layer_surface_v1::Anchor;
                layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
                layer.set_exclusive_zone(-1);
                surface.commit();
                surfaces.push(surface);
            }
            _ => {}
        }
    }
    let mut state = Backdrop { buffer, dismiss };
    run_with_control(&mut queue, &mut state, cancel, |control| {
        let mut messages = [0; 64];
        let Ok(count @ 1..) = control.read(&mut messages) else {
            return false;
        };
        // The last message decides. A surface with an empty input region
        // takes no press, and one without a region takes them all.
        let catching = messages[count - 1] != 0;
        let nowhere = (!catching).then(|| compositor.create_region(&qh, ()));
        for surface in surfaces.iter().filter(|surface| surface.is_alive()) {
            surface.set_input_region(nowhere.as_ref());
            surface.commit();
        }
        if let Some(region) = nowhere {
            region.destroy();
        }
        true
    })
}

// The viewporter scales one transparent pixel instead of allocating a GPU
// render target for an input or effect surface.
pub(super) fn transparent_buffer<State>(
    shm: &wl_shm::WlShm,
    qh: &QueueHandle<State>,
) -> std::io::Result<wl_buffer::WlBuffer>
where
    State: Dispatch<wl_shm_pool::WlShmPool, ()> + Dispatch<wl_buffer::WlBuffer, ()> + 'static,
{
    let file = File::from(memfd_create("rshell-popup", MemfdFlags::CLOEXEC)?);
    file.set_len(4)?;
    let pool = shm.create_pool(file.as_fd(), 4, qh, ());
    let buffer = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();
    Ok(buffer)
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
pub(super) fn run_with_control<State>(
    queue: &mut EventQueue<State>,
    state: &mut State,
    mut control: UnixStream,
    mut update: impl FnMut(&mut UnixStream) -> bool,
) -> crate::Result<()> {
    loop {
        queue.dispatch_pending(state)?;
        queue.flush()?;
        let Some(read) = queue.prepare_read() else {
            continue;
        };
        let connection_fd = read.connection_fd();
        let mut fds = [
            PollFd::new(&connection_fd, PollFlags::IN),
            PollFd::new(&control, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Ok(_) if !fds[1].revents().is_empty() => {
                if !update(&mut control) {
                    return Ok(());
                }
            }
            Ok(_) => {
                read.read()?;
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

delegate_noop!(Backdrop: ignore wl_compositor::WlCompositor);
delegate_noop!(Backdrop: ignore wl_output::WlOutput);
delegate_noop!(Backdrop: ignore wl_surface::WlSurface);
delegate_noop!(Backdrop: ignore wl_region::WlRegion);
delegate_noop!(Backdrop: ignore wl_shm::WlShm);
delegate_noop!(Backdrop: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Backdrop: ignore wl_buffer::WlBuffer);
delegate_noop!(Backdrop: ignore wp_viewporter::WpViewporter);
delegate_noop!(Backdrop: ignore wp_viewport::WpViewport);
delegate_noop!(Backdrop: ignore zwlr_layer_shell_v1::ZwlrLayerShellV1);

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Backdrop {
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

impl Dispatch<wl_seat::WlSeat, ()> for Backdrop {
    fn event(
        _: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
            && capabilities.contains(wl_seat::Capability::Pointer)
        {
            seat.get_pointer(qh, ());
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Backdrop {
    fn event(
        state: &mut Self,
        _: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button {
            state: WEnum::Value(wl_pointer::ButtonState::Pressed),
            ..
        } = event
        {
            let _ = state.dismiss.try_send(());
        }
    }
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, Surface> for Backdrop {
    fn event(
        state: &mut Self,
        layer: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        data: &Surface,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer.ack_configure(serial);
                if let (Ok(width), Ok(height)) = (i32::try_from(width), i32::try_from(height))
                    && width > 0
                    && height > 0
                {
                    data.viewport.set_destination(width, height);
                    data.surface.attach(Some(&state.buffer), 0, 0);
                    data.surface.damage(0, 0, width, height);
                    data.surface.commit();
                }
            }
            zwlr_layer_surface_v1::Event::Closed => {
                layer.destroy();
                data.viewport.destroy();
                data.surface.destroy();
            }
            _ => {}
        }
    }
}

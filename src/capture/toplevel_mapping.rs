//! Client bindings for Hyprland's explicit toplevel-to-window mapping.

// The generated bindings import this crate from the parent module.
#[expect(
    clippy::single_component_path_imports,
    reason = "the generated protocol bindings refer to wayland_client through this module"
)]
use wayland_client;
use wayland_protocols::ext::foreign_toplevel_list::v1::client::*;
use wayland_protocols_wlr::foreign_toplevel::v1::client::*;
use wayland_scanner::generate_client_code;

mod __interfaces {
    use wayland_protocols::ext::foreign_toplevel_list::v1::client::__interfaces::*;
    use wayland_protocols_wlr::foreign_toplevel::v1::client::__interfaces::*;
    use wayland_scanner::generate_interfaces;

    generate_interfaces!("protocols/hyprland-toplevel-mapping-v1.xml");
}

use self::__interfaces::*;
generate_client_code!("protocols/hyprland-toplevel-mapping-v1.xml");

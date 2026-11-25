# rshell

rshell is a personal GPUI desktop shell for Hyprland. It uses the Meniscus design language and keeps compositor-specific behavior behind adapters.

## Current state

rshell implements a GPUI-based desktop shell with:

- Top bar with clock and overview toggle
- Settings window with Wallpaper/Appearance/Shell pages
- Wallpaper: static image and slideshow modes with Apply/persistence
- Background layer-shell surfaces per output
- Unix command socket CLI (`rshell ping`, `rshell settings`)
- Overview panel with capture (fail-closed identity)
- Meniscus design language with material tokens

Hyprland live acceptance (layer-shell placement, capture) remains pending
due to unavailable compositor (seatd/logind).

## Development

Requirements:

- Nix with flakes enabled
- direnv

Enter the development environment:

```console
direnv allow
nix develop
```

Run the application:

```console
cargo run
```

Build and run the Nix package:

```console
nix build
nix run
```

## Runtime notes

The ordinary GPUI window runs under Wayland GNOME.

The Linux runtime needs these native libraries:

- Wayland client and xkbcommon
- X11 and XCB compatibility libraries
- Vulkan loader, an Intel Mesa Vulkan ICD, and DRM
- Fontconfig and Freetype

The Nix package pins its Mesa version and selects the Intel ICD through `VK_DRIVER_FILES`. A native Gentoo package must provide the equivalent Vulkan driver and DRM libraries from the host installation.

Run the bounded live smoke test with the packaged binary:

```console
nix run .#default -- --smoke-test
```

The smoke test opens the ordinary GPUI window, waits three seconds, requests a graceful GPUI shutdown, and returns exit code 0.

Layer-shell surfaces require a compositor that implements `zwlr_layer_shell_v1`. Use the nested development compositor for layer-shell checks.

Live overview thumbnails use a Hyprland-specific capture adapter. Static images are not treated as live captures.

The shell uses fonts installed on the host. It does not bundle fonts.

## Task status

See [STATUS.md](STATUS.md) for the current implementation and live-acceptance state.

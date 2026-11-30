# rshell

rshell is a personal GPUI desktop shell for Hyprland. It uses the [Meniscus design language](docs/design/meniscus/README.md) and keeps compositor-specific behavior behind adapters.

## Current state

rshell implements a GPUI-based desktop shell with:

- Layer-shell top bar with workspaces, window title, clock, system status, and actions
- Settings pages for Wallpaper, Appearance, Shell configuration, and Default Apps
- Default applications for PDF files, web links, email links, folders, and plain text, changed through GIO
- Emoji in shell text, in color at every weight with Noto Color Emoji, which rshell loads as a fallback font of its own. An emoji that the UI font has itself is drawn by the UI font.
- Static wallpaper and slideshow modes with fit, shuffle, interval, pause, and persistence controls
- XDG application launcher with icons, ranked search, keyboard controls, and terminal launches
- Dock grouping for running windows with saved favorites and compositor activation requests
- StatusNotifier registration, tray entries, and action handling
- Notification history with unread state, dismissal, and a history window
- Opt-in clipboard history stored only in memory
- MPRIS metadata and playback controls, plus battery, volume, brightness, and backlight status
- System menu with sensors, Wi-Fi, Bluetooth, power profile, Keep Awake, and one brightness row per output
- Weather, Caps Lock and Num Lock labels, wallpaper accent borders, and a Night Light toggle
- Runtime diagnostics for the compositor connection, outputs, service state, available features, and recent failures
- Private Unix command socket with `rshell ping`, `rshell settings`, and `rshell launcher`
- Overview navigation across workspaces and windows, and a workspace drag pane with window thumbnails
- Overview capture that fails closed unless the compositor supplies an authoritative window identity
- Optional greeter mode for greetd with `rshell --greeter`

Clipboard history is disabled by default. When enabled, it keeps at most 32 text entries of at most 256 KiB each. It uses a dedicated Wayland `ext-data-control-v1` worker and never writes clipboard contents to disk.

The offline test suite covers startup, Settings, CLI dispatch, notifications, child-window lifecycle, and teardown. Live owner-session acceptance remains pending and is separate from the offline checks.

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

## Offline checks

Run every enforced check. CI runs the same script:

```console
scripts/check
```

It runs `cargo fmt`, `cargo clippy` with warnings as errors, `cargo test`, the limit on `Result<_, String>`, and `nix flake check` when Nix is installed. Fetch crates once with `cargo fetch --locked` before the first offline run.

The session-bus tests need a private D-Bus session, and they run without your display and compositor. They can run in parallel:

```console
dbus-run-session -- env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET -u DISPLAY -u HYPRLAND_INSTANCE_SIGNATURE cargo test --locked --offline -- --ignored
```

## Appearance

`~/.config/rshell/tokens.toml` overrides any Meniscus token, and the `appearance` section of `shell.json` holds the glass and frost opacity floors and the smallest corner radius. [docs/tokens.md](docs/tokens.md) lists every key.

Glass and frost are only as opaque as their darkest text needs to read at 4.5:1, and lighter text turns darker where it would not read. Where only the wallpaper is behind the bar or a panel, rshell checks the text against the wallpaper's colors there, so the surface is thinner over a light wallpaper until a window moves under it or within the reach of Hyprland's blur. Turn on Hyprland's `decoration:blur:xray` to keep the bar translucent while tiled windows sit right below it, and to let the panels that open under the bar thin too. `measure_wallpaper = false` under `[contrast]` in `tokens.toml` turns the measuring off.

## Optional integrations

- **Night Light** requires the `gammastep.service` systemd user unit. If the unit is missing, rshell still runs and the toggle shows **Unavailable**. Configure the schedule and color temperature outside rshell. The toggle starts or stops the service for the current session. Home Manager can start it again at the next login.

## Runtime notes

The ordinary GPUI window runs under Wayland GNOME.

The Linux runtime needs these native libraries:

- Wayland client and xkbcommon
- X11 and XCB compatibility libraries
- Vulkan loader, an Intel Mesa Vulkan ICD, and DRM
- Fontconfig and Freetype

Notifications, MPRIS, and StatusNotifier integration need a D-Bus session bus. Clipboard history needs a compositor that implements `ext-data-control-v1`. The shell does not start an external clipboard watcher.

The Nix package pins its Mesa version and selects the Intel ICD through `VK_DRIVER_FILES`. A native Gentoo package must provide the equivalent Vulkan driver and DRM libraries from the host installation.

Run the bounded live smoke test with the packaged binary:

```console
nix run .#default -- --smoke-test
```

The smoke test opens the ordinary GPUI window, waits three seconds, requests a graceful GPUI shutdown, and returns exit code 0.

Layer-shell surfaces require a compositor that implements `zwlr_layer_shell_v1`. Use the nested development compositor for layer-shell checks.

The overview does not treat matching application metadata as proof that a capture surface belongs to a window. Without an authoritative compositor identity, it reports that capture is unavailable and does not display pixels.

The shell uses fonts installed on the host. It does not bundle fonts.

Runtime diagnostics go to stderr through `env_logger`. Set `RUST_LOG` to change the filter, for example `RUST_LOG=rshell=debug`.

## Task status

See [STATUS.md](STATUS.md) for the current implementation, verification evidence, and pending live-acceptance state.

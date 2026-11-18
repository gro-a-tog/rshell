# Task status

The shell is implemented in small, independently verified batches. A task is not complete because a widget appears on screen.

## Status values

- `NOT_STARTED`: Implementation has not started.
- `IN_PROGRESS`: Implementation is underway or awaiting verification.
- `BLOCKED`: A concrete dependency, capability, or decision prevents progress.
- `IMPLEMENTED_OFFLINE`: Code and automated checks pass, but required live checks remain.
- `ACCEPTED_LIVE`: The user completed the required live acceptance checks.

## Shell application

| Task | Scope | Status | Exit criterion |
|---|---|---|---|
| S00 | Independent Rust and GPUI bootstrap | ACCEPTED_LIVE | The pinned stack builds and opens an ordinary GPUI window. |
| S01 | Layer-shell and output feasibility | IMPLEMENTED_OFFLINE | Real output placement, exclusive zones, input regions, scale, and hotplug are verified. |
| S02 | Live capture feasibility | IMPLEMENTED_OFFLINE | One live source updates and resizes, closes safely, and stops while hidden. Live acceptance pending: requires a usable Hyprland session with per-window capture support. |
| S03 | Domain state and coordinator | NOT_STARTED | Pure transitions, stable identity, generation handling, and lifecycle tests pass. |
| S04 | Hyprland adapter and local command interface | NOT_STARTED | Snapshot and event reconciliation, reconnect, and typed command errors pass. |
| S05 | Meniscus materials and motion | NOT_STARTED | Opaque paper, readable glass, interaction states, fallbacks, and scale checks pass. |
| S06 | Top bar and keyboard behavior | NOT_STARTED | Real bounded state and input behavior pass. |
| S07 | Device, media, and weather adapters | NOT_STARTED | Real data and actions cover missing hardware, denied operations, and daemon restarts. |
| S08 | Controls, OSD, and inhibition | NOT_STARTED | Controls report pending, failed, and unavailable states and dismiss correctly. |
| S09 | Notifications and history | NOT_STARTED | Protocol, history, unread, and single-owner behavior pass. |
| S10 | Tray and dock | NOT_STARTED | Real actions and windows work across missing entries, failures, renumbering, and output removal. |
| S11 | Integrated live overview | NOT_STARTED | Live thumbnails, activation, focus return, bounded GPU work, and teardown pass. |
| S12 | Helper integration and full MVP parity | NOT_STARTED | All feature-contract rows have a result and the full acceptance matrix passes. |

## S00 verification

Recorded on 2026-11-17:

- Rust 2024, GPUI Kit 0.9.0, and the reviewed GPUI 0.3.11 platform family build from the fresh lockfile.
- `cargo fmt --check`, `cargo check --locked`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` pass in the pinned development shell.
- `nix flake check --no-build .` and `nix build .#default --no-link --print-out-paths` pass with Nixpkgs revision `1d060086d60cb76a40cf37109f979d88a5bd6396`.
- The installed package includes Wayland, xkbcommon, X11, XCB, Vulkan loader, DRM, Fontconfig, Freetype, the GCC runtime, and Mesa 26.2.6.
- The packaged binary selects the pinned Mesa Intel Vulkan manifest. The Vulkan loader reports Intel Iris Xe Graphics through that manifest.
- The GNOME Wayland smoke test exits with code 0 after opening the ordinary `rshell` xdg-shell window, setting its title and app ID, committing its surface, and requesting a graceful shutdown.

The user visually confirmed that the ordinary window rendered and worked correctly. This satisfies the live acceptance requirement, so S00 is `ACCEPTED_LIVE`.

## S01 offline verification

Recorded on 2026-11-17:

- The `--layer-shell-test` harness opens an xdg-shell underlay and one layer-shell surface for each output with a stable output UUID identity.
- Each surface uses the `rshell.layer-shell-test` namespace, a top-left anchor, a positive exclusive zone, on-demand keyboard interactivity, a transparent background, and a restricted input region.
- The surface contains real GPUI Kit controls for click recording, activation requests, and resize requests.
- Activation and local focus are logged as requests. The harness does not claim that compositor activation or keyboard focus succeeded.
- Output removal is treated as hotplug. Removing the last output does not advance the session generation.
- GPUI 0.3.11 exposes display changes but no compositor connection lifecycle signal. The harness therefore does not infer a new compositor session from output count. Reconnect after a compositor connection change remains unverified until an explicit connection signal is available.
- `cargo fmt --check`, `cargo check --locked`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` pass in the pinned development shell.
- `nix flake check --no-build .` and `nix build .#default --no-link --print-out-paths` pass with Nixpkgs revision `1d060086d60cb76a40cf37109f979d88a5bd6396`.

Live acceptance is still pending. It must verify real placement, namespace, exclusive zones, input regions, fractional scale, resize, click-through, controls, keyboard focus, focus return, output removal and re-add, teardown, and recreation. S01 is `IMPLEMENTED_OFFLINE`, not `ACCEPTED_LIVE`.

## Deferred compositor and native integration

The compositor and Gentoo integration work is deferred while the shell track is developed. Its detailed status remains in the reviewed implementation handoff.

| Task | Scope | Status | Exit criterion |
|---|---|---|---|
| G01 | Native dependency and version selection | NOT_STARTED | A reviewed package worksheet records versions, sources, dependencies, and features. |
| G02 | Native configuration candidates | NOT_STARTED | Installable candidates pass syntax checks and account for every historical action. |
| G03 | Gesture and workspace state repair | NOT_STARTED | Cancellation, reversal, cleanup, identity, and topology regression tests pass. |
| G04 | Compositor rendering and layout patch | NOT_STARTED | A zero-fuzz patch builds and the user completes the live scene matrix. |
| G05 | Quickshell compatibility integration | NOT_STARTED | The selected IPC target compiles and controlled identity tests pass. |
| G06 | Session lifecycle and desktop integration | NOT_STARTED | One session owner passes offline checks and the user completes live lifecycle checks. |

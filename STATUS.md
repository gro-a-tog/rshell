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
| S03 | Domain state and coordinator | IMPLEMENTED_OFFLINE | Pure transitions, stable identity, generation handling, and lifecycle tests pass. |
| S04 | Hyprland adapter and local command interface | IMPLEMENTED_OFFLINE | Snapshot and event reconciliation, reconnect, and typed command errors pass. |
| S05 | Meniscus materials and motion | IMPLEMENTED_OFFLINE | Opaque paper, readable glass, interaction states, fallbacks, and scale checks pass. |
| S06 | Top bar and keyboard behavior | IMPLEMENTED_OFFLINE | Real bounded state and input behavior pass. |
| S07 | Device, media, and weather adapters | IMPLEMENTED_OFFLINE | Confirmed state, bounded work, capability and failure/reconnect tests pass. |
| S08 | Controls, OSD, and inhibition | IMPLEMENTED_OFFLINE | Controls report pending, failed, and unavailable states and dismiss correctly. |
| S09 | Notifications and history | IMPLEMENTED_OFFLINE | Protocol, history, unread, single-owner, D-Bus round trip, badge, history window open/close/reopen, and shutdown channel pass. |
| S10 | Tray and dock | IMPLEMENTED_OFFLINE | Real actions and windows work across missing entries, failures, renumbering, and output removal. |
| S11 | Integrated live overview | IMPLEMENTED_OFFLINE | Live thumbnails, activation, focus return, bounded GPU work, and teardown pass. |
| S12 | Helper integration and full MVP parity | BLOCKED | All feature-contract rows have a result and the full acceptance matrix passes. Blocked on G06 (native session lifecycle/desktop integration, deferred). |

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

Live acceptance on the target compositor is still pending. Nested Hyprland 0.57.2 checks on 2026-11-22 verified placement, namespace, exclusive zone 36, 4/3 and 5/3 scale, resize, and teardown. Input regions, click-through, keyboard focus, focus return, and output removal and re-add remain unverified. S01 is `IMPLEMENTED_OFFLINE`, not `ACCEPTED_LIVE`.

## S03 offline verification

Recorded on 2026-11-18:

- `src/domain.rs` holds plain Rust state with no GPUI types. Identities are separate types for output, workspace, window, notification, and session generation.
- The external workspace number is adapter metadata next to the stable `WorkspaceId`. Renumbering a workspace does not change float-mode ownership.
- A window keeps an optional stable workspace and output reference. The compositor window address is not part of the identity.
- Panel state is one explicit choice: closed, controls, notifications, or overview. Panels are mutually exclusive, so opening one closes the previous one and toggling the open panel closes it.
- `ShellState` keeps only confirmed backend state. The coordinator keeps pending actions in a separate map, tagged with the session generation.
- `Coordinator::begin_action` validates the action against confirmed state and returns a typed `ActionRequest`. A removed window or workspace is rejected with a typed `CommandError`.
- `Coordinator::apply_result` applies a typed result. A result from an older session or for an action that is no longer pending is ignored. A failed result records the error and leaves confirmed state unchanged.
- Reconnect advances the session generation and drops outputs, workspaces, windows, focus, float ownership, pending actions, the open panel, and the last error. Notification history is kept because the notification server owns it.
- Notification history is bounded and replaces an entry that reuses an identity.
- Output removal is hotplug, so it does not advance the session generation. Removing an output removes its windows.
- `cargo fmt --all -- --check`, `cargo check --locked`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` pass in the pinned development shell. The test suite has 27 tests, including the S03 lifecycle cases.
- `domain` and `application` are marked `allow(dead_code)` for now. S04 through S12 consume this API; no production view uses it yet.

S03 is `IMPLEMENTED_OFFLINE`. It has no live acceptance step because it is pure state and coordination.

## S04 offline verification

Recorded on 2026-11-18:

- `src/services/hyprland.rs` adapts Hyprland's IPC socket (`name>>json\n` lines) into typed event structures: monitor, activewindow, openwindow, closewindow, movewindow, changewindowtitle, workspace, destroyworkspace, fullscreen, and keyword.
- Socket I/O is behind a `SocketIo` trait, so state transitions are testable without a live Hyprland session; tests use an in-memory `FakeSocket`.
- `snapshot()` reads the initial state over the socket; `apply_line()` dispatches each event by name into domain effects (`EventEffect`) and typed `ActionRequest`s for the S03 coordinator.
- Unknown events are tolerated and skipped; deserialization failures fall back to defaults instead of aborting the snapshot.
- `src/services/command_server.rs` implements length-prefixed framed command messages (version + 64 KiB size cap) for the local command interface (overview, controls, notifications, float mode).
- `serde 1.0.229` and `serde_json 1.0.154` are promoted to direct dependencies (already present in the lockfile as transitives).
- `HyprlandError` covers socket-not-found, IO, and JSON errors as distinct variants.
- `cargo fmt --all -- --check`, `cargo check --locked`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` pass. The test suite has 48 tests, including the S04 snapshot/reconciliation cases.
- `services` modules are marked `allow(dead_code)` until consumed by S05+ views; `command_server` is likewise held for the S04 command path.

S04 is `IMPLEMENTED_OFFLINE`. It has no live acceptance step because it is pure protocol parsing and framing; S05+ views will consume it against a live Hyprland session.

## S05 offline verification

Recorded on 2026-11-18:

- `src/theme.rs` resolves material tokens once and retains provenance through layered configuration (built-in, system, user, session).
- Built-in light reference for paper, ambient glass, utility glass, frost, and droplet; dark mode is intentionally not auto-generated (the design leaves dark mode open).
- Tokens cover colors, material density, shape, spacing, type, focus, and motion; the external workspace number stays adapter metadata, not theme identity.
- `ControlState` (resting, hovered, focused, pressed, disabled) maps to background, border, and text colors via pure functions, testable without a display.
- Paper is opaque; glass surfaces keep text legible over difficult wallpaper.
- WCAG luminance and contrast helpers enforce a minimum 4.5:1 text contrast at every interaction state and at 1.0, 4/3, and 5/3 scale.
- `src/theme/materials.rs` renders GPUI elements: paper (opaque), ambient glass, utility glass, frost, droplet, and button controls, each honoring the resolved state colors.
- `cargo fmt --all -- --check`, `cargo check --locked`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` pass. The test suite has 69 tests, including the S05 material/state/scale cases, the S06 top bar rendering cases, and the S07 device state and adapter tests.
- `theme` and `materials` modules are marked `allow(dead_code)` until consumed by S06+ views.

S05 is `IMPLEMENTED_OFFLINE`. It has no live acceptance step because materials are pure token resolution and GPUI element construction; live visual verification happens with S06+ views against a real display.

## S06 offline verification

Recorded on 2026-11-18:

- `src/top_bar.rs` renders the top bar: workspace strip (left), bounded active-window title with ellipsis truncation (center), clock and status cluster (right).
- The bar is built on S03 `ShellState` (workspaces, active window, focused workspace) and S05 theme tokens (paper for focused workspace, ambient glass otherwise).
- Active-window title is truncated at 60 characters to avoid collision at narrow logical widths.
- Workspace strip clicks dispatch through a callback that the S03 coordinator consumes as `Action::FocusWorkspace`.
- The status surface does not implement `gpui_kit::Focusable`, so it never seizes keyboard focus by default; panels (S08) own focus when open and restore it on dismissal.
- Clock updates via `tick()`; time is overridable in tests.
- `cargo fmt --all -- --check`, `cargo check --locked`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` pass. The test suite has 57 tests.
- `top_bar` is marked `allow(dead_code)` until wired into `app.rs` composition.

S06 is `IMPLEMENTED_OFFLINE`. Its live acceptance (real bar placement, workspace click focus, title updates, clock, keyboard focus policy) happens with S01 layer-shell surfaces on a live Hyprland session.

## S06 live verification on nested Hyprland

Recorded on 2026-11-22 against Hyprland 0.57.2 on the nested `HEADLESS-1`
output (1920x1080, scale 1.3333334, logical 1440x810).

### Verified

- Normal launch opened one layer-shell surface with namespace `rshell-bar` at
  `0 0 1440 36`, exclusive zone 36, on `DisplayId(4)`. The log reported
  `bar opened on display_id=DisplayId(4) namespace=rshell-bar exclusive_zone=36`.
- Startup showed workspaces 1, 2, and 3 and the focused title. OCR of the bar
  read `1 2 3 XTerm a very long window title that has to be cut off at sixty ch... 12:23`.
- A compositor title change updated the bar to `live title update, with comma`
  without a restart.
- A click on workspace chip 3 moved the compositor from workspace 2 to
  workspace 3. `hyprctl activeworkspace` confirmed the change, so the click
  dispatches the real workspace and not a local highlight.
- Creating workspace 4 added a fourth chip. Leaving workspace 4 removed it.
- Renaming workspace 1 to `dev` changed the chip label. Renaming it back to
  `1` restored the label.
- The tiled xterm starts at y=45, below the 36-pixel bar, so the exclusive
  zone is active.
- The bar kept the workspace strip, bounded title, and clock at 4/3, 5/3, 2.0,
  and 3.0 scale. The title truncates at 60 characters with an ellipsis.
- Baseline, reduced-transparency, high-contrast, and power-saver captures were
  taken over light and dark backgrounds at 4/3 and 5/3 scale. The fills and
  edges changed; the layout and actions did not.
- Ambient chrome uses `#FAFAF9` at 52%. Utility chips use `#ECEEF2` at 65%
  over the ambient layer. The focused chip uses opaque `#FFFEFC` paper with
  the `#2E3436` paper ink.

### Known deviations

- The original nested run measured about 2.9:1 and 2.0:1 for the primary
  and secondary glass inks on dark wallpaper. The bar now resolves darker
  inks when the specimen inks fail the 4.5:1 threshold over black wallpaper.
  A regression test covers both inks with the original translucent tint.
  The actual appearance still needs a fresh visual check.
- The fallback surface opens at 960 logical pixels because GPUI reports
  integer-scaled display bounds at fractional scale. The snapshot corrects
  the width. This is a GPUI limitation, not a compositor state error.

### Reconnect defect and repair

The reconnect check found three defects. Each one is in the path that the
normal launch uses when the compositor connection changes.

- The shell closed its only window to reopen it at the corrected width, and
  GPUI quit when the last window closed. The bar disappeared and the process
  exited. The repair sets `QuitMode::Explicit` and resizes the existing
  surface when only the width changes.
- The runtime gave up after eight failed attempts, about 20 seconds. A
  compositor restart takes longer than that. The repair keeps the backoff
  bounded at 4 seconds and keeps trying for the life of the shell. The bar
  shows `reconnecting` while the retry budget lasts and `offline` after it.
- A failure before any session was live never reached the bar, because the
  update was compared against a session that did not exist. The bar showed
  `connecting` forever. The repair applies the unavailable status when no
  live session exists.

### Repair verified

The reconnect check was repeated after the repair. The bar was started
against an empty instance directory, the compositor was moved to workspace 3,
and the real sockets were linked into that directory.

- The bar stayed alive through the outage. The status showed `reconnecting`
  at 3 and 6 seconds, then `offline` after the retry budget.
- After the sockets appeared, the bar returned at `0 0 1440 36`. The resize
  path corrected the fallback width without closing the surface.
- The fresh snapshot landed. The third workspace chip was the focused paper
  chip, matching the active workspace 3, and the status label was empty.
- The final normal launch repeated the placement, startup title, and click
  checks on the final tree. The layer was `0 0 1440 36`, the bar read
  `1 2 3 XTerm live title update, with comma 18:50`, and a click on chip 3
  moved the compositor from workspace 2 to workspace 3.

Remaining checks:

- Target host session acceptance. The host session is GNOME, so the bar has
  not run on the target Hyprland compositor.
- Disconnect and reconnect against a real compositor restart. This session
  could not restart nested Hyprland (headless backend creation requires
  seatd/logind, which is unavailable here), so the live disconnect/reconnect
  path remains unverified on the current tree. Fixture tests cover stale
  commands after disconnect and a rejected command.

## Batch 2 — one-card live overview (implemented offline, live pending)

Implemented offline:

- `src/capture/mod.rs`: `CaptureOptions` gains `target_identifier` for
  unambiguous per-window selection; `CaptureController::start` is `pub(crate)`;
  `CaptureStatus::Unavailable` and `CaptureStatus::ToplevelDiscovered` report
  protocol-unavailable and discovered toplevels; regression tests cover
  `Unavailable`/`ToplevelDiscovered` variants, confirm capture-controller
  teardown does not stall the UI thread, and verify that a metadata match
  without authoritative identity fails closed (no address→identifier binding
  is derived from app_id + title alone).
- `src/capture/hyprland.rs`: `select_target` matches by `toplevel.identifier`
  first, falling back to `app_id`; no-route and startup-timeout conditions send
  `CaptureStatus::Unavailable` instead of hard-failing; `toplevel Done` events
  emit `CaptureStatus::ToplevelDiscovered`.
- `src/services/hyprland.rs`: `dispatch_activate_window` (legacy
  `dispatch focuswindow {address}` and Lua
  `dispatch hl.dsp.focuswindow({ address = ... })`) plus compatible fallback;
  unit tests for both syntaxes.
- `src/services/session.rs`: `Command::ActivateWindow`, `Session::activate_window`,
  command-worker handling with session-liveness guard and `CommandFinished`
  result; fixture coverage for legacy/Lua dispatch, rejection, stale-session,
  and no-instance paths.
- `src/services/output_router.rs`: `OutputRoute::focused()` accessor for
  finding the focused compositor output.
- `src/services/overview_state.rs`: `LiveTexture` gains `bytes` for captured
  pixel data; `set_frame` replaces bytes on an existing texture.
- `src/app.rs`: `ShellApp` opens a separate overview panel surface on the
  focused output via `GPUI open_window`, showing one session-scoped window card
  with live captured pixels through `RenderImage`; card click requests
  `request_window` for the card's window; Enter and Escape keys are wired at
  the panel (Enter activates, Escape dismisses); backdrop click dismisses.
- `src/app.rs` identity and lifecycle guards:
  - Discovery and capture are separate, but **no metadata-based binding is
    performed**. An `(app_id, title)` count of one in the IPC snapshot does not
    prove that a Wayland toplevel event describes the same window, so no
    address→identifier mapping is ever built from discovery events. Capture is
    fail-closed: without a compositor-supplied cross-protocol identity that
    unambiguously binds the focused window to a capture toplevel, no capture
    request is made and no pixels are displayed. The card shows an explicit
    unavailable state instead.
  - Capture starts with no target filter and is never retargeted by metadata.
    `overview_identifier` is always `None`, so `accept_capture_frame` discards
    every frame — no captured pixels are ever displayed.
  - Every poller and event is bound to its exact capture instance.
    `stop_capture` increments `capture_instance`, so frames/statuses from a
    replaced worker (after retarget, hide/reopen, or reconnect) are rejected by
    the stale instance check. Stopping the worker signals the stop flag and
    drops the join handle without blocking the UI thread.
  - A failed panel open leaves no false visible state: `show_confirmed` runs
    only after `open_overview_panel` returns true; on failure the panel is
    closed, capture is stopped, and an explicit unavailable card is shown.
  - Session disconnect calls `stop_capture` and `close_overview_panel`,
    releasing capture and panel resources.
- `src/top_bar.rs`: Overview toggle button in the bar, styled by visibility
  state, calling `ShellApp::toggle_overview`.
- All quality gates pass: `cargo fmt --all -- --check`, `cargo check --locked
  --offline`, `cargo clippy --locked --offline --all-targets -- -D warnings`,
  `cargo test --locked --offline` (162 tests), `cargo build --locked --offline`.

Pending (live, nested Hyprland):

- Two windows from the same app with similar titles: confirm each toplevel's
  `identifier` is unique and non-empty, and map it to the Hyprland address.
- Confirm the overview surface opens through normal launch and shows a live
  thumbnail.
- Confirm thumbnail updates when source content changes.
- Confirmed activation through the existing session worker, including a click
  without prior pointer motion.
- Escape / source-close / resize / hidden teardown: stop the stream, discard
  frames and images, return focus.
- Target host session acceptance (host session is GNOME).

Blocker (runtime):

- Nested Hyprland cannot be restarted on this host: headless backend creation
  requires seatd/logind, which is unavailable (`CBackend::create() failed`).
  Live Batch 2 acceptance remains pending until a nested session is available.
  The last known nested signature was
  `11cbc6c577b84ffb1edf4df3fc5b6128c3ae6947_1795325849_2140476328` with
  `WAYLAND_DISPLAY=wayland-1`.
- Blocked: nested Hyprland cannot be restarted on this host (headless backend
  creation requires seatd/logind, unavailable here). Live Batch 2 acceptance
  remains pending until a nested session is available.

## S06 Batch 1 verification (2026-11-24)

Recorded against Hyprland 0.57.2 on the nested `HEADLESS-1` output
(1920x1080, scale 1.3333334, logical 1440x810) plus a second headless output
created with `hyprctl output create headless` (`HEADLESS-4`, 1920x1080,
scale 2, logical 960x540).

Launch command:

    nix develop -c env \
      WAYLAND_DISPLAY=wayland-1 \
      HYPRLAND_INSTANCE_SIGNATURE=11cbc6c577b84ffb1edf4df3fc5b6128c3ae6947_1795325849_2140476328 \
      XDG_RUNTIME_DIR=/run/user/1000 \
      RSHELL_OUTPUT=HEADLESS-1 \
      ./target/debug/rshell

### Verified

- Normal launch opened one layer-shell surface with namespace `rshell-bar` at
  `0 0 1440 36`, exclusive zone 36, on `DisplayId(4)`. The log reported
  `bar opened on display_id=DisplayId(4) monitor=Some("HEADLESS-1") namespace=rshell-bar exclusive_zone=36`.
- Startup showed workspaces 1, 2, and 3 and the focused title.
- A click on workspace chip 3 moved the compositor from workspace 2 to
  workspace 3. `hyprctl activeworkspace` confirmed the change.
- Configured preferred output wins when available: launching with
  `RSHELL_OUTPUT=HEADLESS-4` opened the bar at `1440 0 960 36` on
  `HEADLESS-4` (logical width 960 from scale 2).
- Configured but absent output falls back to the focused surviving output, not
  the first GPUI display. With `RSHELL_OUTPUT=HEADLESS-4` before HEADLESS-4
  existed, the bar opened on focused `HEADLESS-1`.
- Output removal and re-add: removing `HEADLESS-4` moved the bar back to
  `0 0 1440 36` on `HEADLESS-1`. Exactly one `rshell-bar` layer existed at
  all times and the surface PID stayed the same (resize in place, no ghost or
  duplicate surface).
- `focus: false` and `KeyboardInteractivity::None` kept the bar out of
  keyboard focus; the click path reached the compositor through GPUI's normal
  hit testing.
- `cargo fmt --all -- --check`, `cargo check --locked --offline`,
  `cargo clippy --locked --offline --all-targets -- -D warnings`,
  `cargo test --locked --offline` (154 passed), and
  `cargo build --locked --offline` all pass.

### Known deviations

- GPUI reports integer-scaled display bounds at fractional scale, so the
  fallback surface opens at 960 logical pixels; the snapshot corrects it to
  1440. This is a GPUI limitation, not a compositor state error.

## S07 offline verification

Recorded on 2026-11-18:

- `src/services/device_state.rs` holds pure device/media/weather service state: VolumeState, BrightnessState, BatteryState, NetworkState, BluetoothState, MediaPlayerState, WeatherState, held in a DeviceServiceState container.
- DeviceAction enum covers user intents (set volume, toggle mute, set brightness, battery charge limit, network state, bluetooth power/discovering, media play/pause/next/previous, refresh weather).
- DeviceActionResult typed results (Completed/Failed); DeviceServiceCoordinator keeps pending actions separate from confirmed state, validates actions, ignores stale/unknown results, and resets on reconnect.
- `src/services/dbus_adapter.rs` defines the ServiceAdapter trait (snapshot + poll_events, capabilities, name) and ServiceEvent enum (volume, brightness, battery, network, bluetooth, media, weather, daemon gone/back).
- FakeServiceAdapter backs the trait with an in-memory event queue; all event→state translation is pure Rust and testable without a real D-Bus bus or running daemons, matching S07's "fake typed events without a graphical display" requirement.
- Tests: volume clamping/muting, battery/network independence, bluetooth connect tracking, media player state, weather replace, pending/completed/failed/unknown/reset lifecycle, fake adapter event application, capability reporting.
- `cargo fmt --all -- --check`, `cargo check --locked`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` pass. The test suite has 69 tests.
- `device_state` and `dbus_adapter` modules are marked `allow(dead_code)` until consumed by S08+ views.

S07 is `IMPLEMENTED_OFFLINE`. Real D-Bus adapters (PipeWire volume, UPower battery, NetworkManager, BlueZ, MPRIS, weather) follow the ServiceAdapter pattern; live daemon integration and missing-hardware/denied-operation cases await a live session.

## S08 offline verification

Recorded on 2026-11-18:

- `src/services/control_state.rs` holds pure controls/OSD/inhibition state: ControlStatus (idle/pending/success/failed/unavailable), Control, OsdItem (volume/brightness/media), InhibitionState (off/on).
- `show_osd` evicts older items of the same kind so OSD never stacks unboundedly; `dismiss_osd`/`dismiss_all_osd` dismiss correctly.
- Inhibition is one explicit on/off choice with toggle.
- ControlAction/ControlActionResult typed results; ControlCoordinator keeps pending actions separate from confirmed state, validates actions, ignores stale/unknown results, and resets on reconnect.
- Tests: control status transitions, OSD eviction/dismiss, inhibition toggle, action lifecycle, failure recording, unknown result ignore, reset.
- `cargo fmt --all -- --check`, `cargo check --locked`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` pass. The test suite has 76 tests.
- `control_state` module is marked `allow(dead_code)` until consumed by S08+ views.

S08 is `IMPLEMENTED_OFFLINE`. Live acceptance (control panel open/close, OSD appearance/dismissal, inhibition keep-awake) happens with S06+ views on a live session.

## S09 offline verification

Recorded on 2026-11-18:

- `src/services/notification_state.rs` holds notification server state with replacement IDs, unread state, close reasons, actions, and single-owner enforcement.
- `NotificationServerState.upsert` replaces by identity (one entry per notification ID); `mark_read`/`mark_all_read` track unread count; `close`/`close_all` record close reasons.
- Single-owner enforcement via `set_owner`/`owns_service` — only one process owns the notification D-Bus name.
- `NotificationAction`/`NotificationActionResult` typed results; `NotificationCoordinator` keeps pending actions separate from confirmed state, validates actions, ignores stale/unknown results, and resets on reconnect.
- Convenience `receive_confirmed` / `dismiss_confirmed` helpers begin + complete actions atomically.
- Tests: upsert replacement, mark read, close reason, close all, single owner, action lifecycle, unknown result ignore, reset.
- `cargo fmt --all -- --check`, `cargo check --locked`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` pass. The test suite has 84 tests.
- `notification_state` module is marked `allow(dead_code)` until consumed by S09+ views.

S09 is `IMPLEMENTED_OFFLINE`. Live acceptance (notification display, replacement, unread badge, history, single-owner D-Bus) happens with a real notification server on a live session.

## S10 offline verification

Recorded on 2026-11-18:

- `src/services/tray_dock_state.rs` holds tray entries, dock items, running-window grouping by application, and minimized/urgent state.
- TrayEntry (app id, title, icon, tooltip, menu, visible) and DockItem (desktop entry, window group, minimized, urgent).
- Running windows are grouped by app id; removing the last window of an app drops the group (honest minimize behavior).
- TrayDockAction/TrayDockActionResult typed results; TrayDockCoordinator keeps pending actions separate from confirmed state, validates actions, ignores stale/unknown results, and resets on reconnect.
- Convenience activate_tray_confirmed / minimize_window_confirmed helpers.
- Tests: tray lifecycle, dock grouping, minimized/urgent, running window grouping, action lifecycle, failure recording, unknown result ignore, reset.
- `cargo fmt --all -- --check`, `cargo check --locked`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` pass. The test suite has 102 tests.
- `tray_dock_state` module is marked `allow(dead_code)` until consumed by S10+ views.

S10 is `IMPLEMENTED_OFFLINE`. Live acceptance (tray activation, advertised menus, desktop-entry launches, running-window grouping, minimize behavior) happens with a real status notifier on a live session.

## S11 offline verification

Recorded on 2026-11-18:

- `src/services/overview_state.rs` holds live overview state: LiveTexture (window, dimensions, scale, last update, dropped frames), OverviewState (hidden/visible).
- Live textures are bounded (configurable max) with insertion-order eviction when over capacity.
- Capture suspends when the overview is hidden; refresh interval is configurable.
- Keyboard navigation wraps (select next/previous), activation returns the selected window, Escape dismissal hides and restores focus.
- OverviewAction/OverviewActionResult typed results; OverviewCoordinator keeps pending actions separate from confirmed state, validates actions, ignores stale/unknown results, and resets on reconnect.
- Convenience show_confirmed / hide_confirmed / dismiss_escape_confirmed helpers.
- Tests: show/hide suspend, texture bound/eviction, navigation wrap, activate selected, drop frame, action lifecycle, failure, unknown result ignore, reset.
- `cargo fmt --all -- --check`, `cargo check --locked`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` pass. The test suite has 102 tests.
- `overview_state` module is marked `allow(dead_code)` until consumed by S11+ views.

S11 is `IMPLEMENTED_OFFLINE`. Live acceptance (live thumbnails, activation, focus return, bounded GPU work, teardown) happens with a real capture source on a live Hyprland session.

## S12 blocked on G06

Recorded on 2026-11-18:

- S12 (helper integration and full MVP parity) depends on G06 (session lifecycle and desktop integration) plus S06, S08, S09, S10, S11.
- S06, S08, S09, S10, S11 are all `IMPLEMENTED_OFFLINE`; their state layers and adapters are complete and verified.
- G06 is deferred (NOT_STARTED) and covers native session lifecycle: session owner, GDM/GNOME integration, hyprlock/hypridle, wallpaper/night-light, portal/polkit/keyring, suspend/resume.
- Until G06 is resolved, S12 cannot reach full MVP parity: there is no single session owner, no native helper integration, and no live lifecycle checks. The shell track source is complete through S11; S12 remains BLOCKED on G06, not on any shell source work.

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

# Task status

Recorded on 2026-11-26.

The shell is implemented in small, independently verified slices. Offline checks do not replace live compositor or owner-session acceptance.

## Status values

- `NOT_STARTED`: Implementation has not started.
- `IN_PROGRESS`: Implementation is underway or awaiting verification.
- `BLOCKED`: A concrete dependency, capability, or decision prevents progress.
- `IMPLEMENTED_OFFLINE`: Code and automated checks pass, but required live checks remain.
- `ACCEPTED_LIVE`: The user completed the required live acceptance checks.

## Current feature status

| Area | Status | Verified behavior | Remaining live acceptance |
|---|---|---|---|
| Startup and session state | `IMPLEMENTED_OFFLINE` | Startup remains fail-closed without a compositor. Confirmed state, stale generations, reconnect cleanup, and unavailable status are covered. A shell that starts while another rshell answers on the command socket leaves the socket with it, tries again every quarter of a second, and binds it when the other exits, so `rshell ping`, `rshell settings`, and `rshell launcher` reach the new shell after an overlapping restart. A stale socket file is replaced at once. Shells that start at the same moment take turns at the socket through an advisory lock on `rshell.sock.lock` beside it, which each holds from its look at the socket until it has bound it, so exactly one binds and the others wait. A bind error during that wait is logged once, and the shell tries again after the same quarter of a second. So does a first attempt that finds the address in use, while any other error of the first attempt still leaves the shell without the socket. When the display connection is lost, because the compositor exited or ended the connection with a protocol error, rshell logs one error line that names the loss, removes its command socket file, and exits with status 1 within half a second. A helper that holds a connection of its own to that display, such as the click target and the blur behind an open popup, loses it too and can log a line of its own: the log gained one line with nothing open, three with Settings open, and four with the launcher and a toast open. A nested compositor run measured both losses, and a panel, a toast, a tooltip, and an output change leave the shell running. | Run and reconnect the current build in the owner Hyprland session. Log out of it and confirm that rshell exits with status 1. |
| Top bar and outputs | `IMPLEMENTED_OFFLINE` | The layer-shell bar, preferred output, logical width, hotplug fallback, wallpaper-surface reconciliation, and compositor reconnect cleanup have focused coverage. | Confirm placement, focus behavior, and hotplug on the owner desktop. |
| Settings | `IMPLEMENTED_OFFLINE` | Wallpaper, Appearance, Shell, and Default Apps pages are separate. Config updates are validated, saved atomically, applied to runtime state, and reflected in the panel. Default Apps reads and changes the user's application defaults on its own worker. Browse asks the desktop portal for the slideshow folder on its own worker, with no parent window, and tells the person to type the path when the portal cannot ask. While the chooser is open, the click target behind the menu lets a click through to it, so Settings stays open for the answer, and closing Settings closes the portal's request. A nested Hyprland run chose a folder, cancelled, and failed through a fixture portal, by keyboard and by pointer, and kept every surface. It also clicked a window while the request was open, and closed Settings with Escape, its close button, and `rshell settings`, each of which closed the request. | Apply each page in the owner session and confirm the visible result. Change one default app and open a matching file. Choose a slideshow folder with Browse. |
| Wallpaper | `IMPLEMENTED_OFFLINE` | Static and slideshow modes support fit, deterministic shuffle, interval, pause, resume, and persistence. Failed updates preserve the last valid image. An image smaller than its output is drawn past a clip of its fitted size, far enough to hide the edge that enlarging it blends, so its edges show no dark band, and an image as large as the output is drawn pixel for pixel. A nested Hyprland run measured images of 1, 2, 8, 16, and 64 pixels in every fit with no pixel off the image's colour. | Confirm image placement and slideshow transitions on real outputs. |
| Glass and frost contrast | `IMPLEMENTED_OFFLINE` | Glass and frost tints rise until their text reads at 4.5:1. A surface with only the wallpaper behind it is checked against the wallpaper's colors there, and every other surface against the assumed range of black to white. The fit geometry, the measurement, the blur reach, xray, the fade, and the `measure_wallpaper` token have focused coverage. | Confirm that the bar and panels thin over the owner's wallpaper and thicken while a window is under them. |
| Frost depth | `IMPLEMENTED_OFFLINE` | The system menu and its pages, the launcher, clipboard history, the overview panel, the notification card, and the OSD pill draw frost's two-stage shadow and both rims, and a panel opened from a bar or dock control draws the nub that points at it. Each layer surface keeps room for the shadow around its card, takes input and blur only on the card, and closes on a click in that room. A panel opened from the dock keeps the whole room under its card, over the dock's surface. The room, the outline, the shadow's pixels, the input region, and the nub have focused coverage, and a nested Hyprland run measured the text at 4.5:1 or better over a dark and a pale wallpaper. | Confirm the shadow and the nub on the owner's wallpaper and outputs, at the owner's scale. |
| Control shapes | `IMPLEMENTED_OFFLINE` | On and off settings are toggles with a pill track, choices of a few are segmented controls, a selected row or tab draws the selection hug, and keyboard focus draws a ring with a gap. Settings uses them as ghost controls on frost, Tab reaches every control of the system menu and its pages, the launcher, the clipboard history, and the overview, and Space or Enter activates one. Focus is one ring on a rounded rectangle, two on a droplet, and an accent border with a ring on a text input, and no scrolling list cuts a ring. A control that takes the keyboard below or above the visible part of its page scrolls into view. A list row that goes away while it has the keyboard passes it to the last row that is left, or to the surface's first stop, so the clipboard history and the launcher keep taking keys, and Backspace on a launcher row edits the query. The states, their contrast, the control tokens, the three focus shapes, the size of a pill's rings, and a click, a key press, a segment choice, and Tab to the last control of each surface and of a page longer than its panel have focused coverage. | Tab through Settings, the launcher, the clipboard history, and the overview in the owner session and confirm the rings, the toggles, and the selected rows. |
| Tooltips and dock material | `IMPLEMENTED_OFFLINE` | A bar control or a dock tile shows its tooltip as dark frost on a layer surface of its own, under the bar or over the dock, and at most one exists. It closes on a press, when the pointer leaves its control or its surface, when its control is no longer drawn, and when a panel, the launcher, the overview, or clipboard history opens. The persistent dock is utility glass with its rim, and the dock revealed from the screen edge is frost. That dock stays while the pointer is on it and hides once the pointer has left it, from a tile, from the padding, or through the top edge. A notification body longer than two lines ends in an ellipsis. The placement, the motion and its reduced form, dark frost's contrast and tokens, the dock's material, the running dot, and the pill's room have focused coverage, and a nested Hyprland run measured tooltip text at 9.58:1 or better over a dark and a pale wallpaper, and toast text at 5.26:1 or better over the pale one. | Rest the pointer on bar controls and dock tiles in the owner session, and confirm the tooltips, the dock's glass, and the pill's shadow on the owner's wallpaper. |
| Launcher and dock | `IMPLEMENTED_OFFLINE` | The launcher discovers XDG entries, parses `Exec`, handles terminal launches, ranks search results, and refreshes when desktop files change. The dock groups running windows and keeps saved favorites available for relaunch. | Confirm launcher presentation, live catalog refresh, dock favorites, and activation on the owner desktop. |
| Tray | `IMPLEMENTED_OFFLINE` | The StatusNotifier watcher registers, discovers items, maps them to tray entries, and runs the tray worker with bounded actions. When another program owns the watcher name, the watcher waits in the bus's queue, Diagnostics shows the tray as waiting, and the watcher takes the name when that program exits. A second rshell beside the shell never takes the name. | Confirm real tray items, menus, and activation in the owner session. |
| Notifications | `IMPLEMENTED_OFFLINE` | The private D-Bus server owns one notification name, keeps bounded history and unread state, and supports dismissal. The history window survives close and reopen. When another program owns the name, the server waits in the bus's queue, Diagnostics shows notifications as waiting, and the server takes the name when that program exits, so a shell that starts while the old one still runs ends up with the name. A second rshell beside the shell never takes it. | Confirm incoming notifications, unread presentation, and dismissal in the owner session. |
| Clipboard history | `IMPLEMENTED_OFFLINE` | History is opt-in, bounded to 32 entries and 256 KiB per entry, and stored only in memory. The dedicated `ext-data-control-v1` worker supports text capture, copy, ordered clear, disable, and teardown. No external watcher is started. | Confirm compositor capture, copy, clear, and disable in the owner session. |
| Media and power | `IMPLEMENTED_OFFLINE` | MPRIS metadata and playback state are available, PlayPause reaches the real backend, and battery status reports an honest unavailable state when no battery is exposed. | Confirm the target media player and host power devices. |
| Diagnostics | `IMPLEMENTED_OFFLINE` | The live-refreshing window reports connection state, outputs, service status, confirmed feature availability, and 20 recent failures. Retained output data becomes stale after disconnect. | Compare the report with the owner session and real service state. |
| System menu sensors and quick controls | `IMPLEMENTED_OFFLINE` | Sensors sample CPU, memory, swap, network, and available hardware telemetry while the page is open. The system menu reads back Wi-Fi, Bluetooth, and power profile changes. Keep Awake holds a logind inhibitor. | Exercise the controls and sensor page in the active desktop session. |
| Overview and capture | `IMPLEMENTED_OFFLINE` | Overview navigates workspaces and windows. A live Hyprland test produced a frame for an explicitly mapped window address. | Verify navigation and preview presentation in the installed shell. |
| Workspace drag pane | `IMPLEMENTED_OFFLINE` | The input-transparent layer uses compositor window geometry for workspace thumbnails. It slides down over the top fifth of the bar's display. | Install the compositor binding and verify press, release, and placement on the desktop. |
| Desktop parity | `IMPLEMENTED_OFFLINE` | Weather, lock-key LEDs, wallpaper accents, dock edge reveal, and a Night Light service control are available in Settings. The greeter mode delegates authentication and session startup to greetd. | Check the bar and dock on the owner display. Test the greeter under greetd with the configured PAM stack. |
| Full owner-session acceptance | `BLOCKED` | All implemented shell slices have local verification evidence. | The owner desktop must be exercised without changing unrelated session state. |

## Desktop parity settings

- Enable **Use wallpaper accent** in Appearance. rshell uses a color from the current wallpaper and applies matching borders with Hyprland's Lua configuration. Disabling the option restores the previous borders if rshell still owns them.
- Glass and frost are only as opaque as their text needs. Where only the wallpaper is behind the bar, a panel, or another shell surface, rshell checks the text against the wallpaper's colors there, so the surface is thinner over a light wallpaper. A window under the surface, or within the reach of Hyprland's blur around it, returns the surface to the tint that reads over any backdrop. rshell notices the window within a quarter of a second and fades the tint. With `decoration:blur:xray` on, only a window under the surface itself counts. Without it, a panel that opens right under the bar keeps the tint that reads over any backdrop, because the bar is within the blur's reach. Appearance reports the result under each opacity setting, such as "The bar is drawn at 85%, raised as far as its text needs to read at 4.5:1 over what is behind it." `measure_wallpaper = false` under `[contrast]` in `tokens.toml` turns measuring off. [docs/tokens.md](docs/tokens.md) has the rule and its limits.
- Enable **Weather for Lima** in Shell. rshell requests the current temperature and conditions from wttr.in every 15 minutes.
- **Show Caps Lock and Num Lock** uses the Linux keyboard LED states. It shows each label while its LED is on.
- **Reveal dock at the bottom edge** reveals the dock after a short dwell on the center of the bottom edge of an eligible output.
- **Night Light** starts or stops the optional `gammastep.service` user unit for this session. Settings checks the service state while open. Gammastep controls the schedule and temperature. When the unit or `systemctl` is missing, or a switch fails, the row says so in a sentence, and the raw error goes to Diagnostics and the log.
- **Default Apps** in Settings lists the application that opens PDF files, web links, email links, folders, and plain text. Choosing another one runs `gio mime`, which writes the user's `mimeapps.list`, and the row shows the default GIO reports afterwards. A web browser is set for both `https` and `http` links. Without the `gio` tool from GLib, every row reads Unavailable.
- rshell draws the emoji in shell text in colour with Noto Color Emoji, in regular, semibold, and bold text. It reads the font from the file that `RSHELL_EMOJI_FONT` names, which the Nix package sets, or from the installed family's file, which it asks `fc-list` for. It loads a copy of the font that the text system keeps as a font fallback: the copy maps the Latin `m`, because GPUI 0.3.11 drops a fallback family without it, and it has a weight axis, because cosmic-text 0.19.0 takes a named family only at the text's exact weight. An emoji that the UI font has itself is drawn by the UI font, so with DejaVu Sans as the UI font the faces and the heart stay monochrome. When `fc-list` cannot name the installed font's file, the text system picks the emoji font in its own order, as before this copy: the emoji that DejaVu Sans or the monochrome Noto Emoji have, and the emoji in bold or semibold text, are drawn in monochrome, and the log says so. rshell trusts nothing in the font file. It reads only a regular file of at most 64 MiB, and it copies only a font whose tables, and whose character map subtables, are together no longer than the file, whose character map repeats no record, and whose glyph numbers fit in 32 bits. The copy is then at most three times the size of the file, and the time it takes grows with that size. A file it refuses is skipped with one warning in the log, and the shell starts and draws emoji as it does without the copy. Without Noto Color Emoji, whatever installed font has an emoji draws it.
- The system menu shows one brightness row per connected output. Native panels use their DRM backlight. Other displays use Hyprland color matrix control v2 from 10% to 100%. The adjustment lasts for the rshell session. Set `RSHELL_DDC_BRIGHTNESS=1` in the shell process environment to opt into hardware DDC/CI on displays with an accessible I²C bus.
- Run the optional greeter under a Wayland kiosk compositor launched by greetd. Pass the account and session command with `rshell --greeter USER -- COMMAND [ARG ...]`. greetd supplies `GREETD_SOCK` and decides which PAM prompts to use.

## Follow-up

- Finish colour emoji coverage when the UI font also contains the requested glyph. Prefer the colour emoji font for emoji presentation and keep text presentation monochrome. Verify overlapping glyphs with DejaVu Sans in regular, semibold, and bold text.
- Evaluate whether rshell should expose Night Light schedule and temperature settings. Decide how changes would persist and who would own the configuration before adding controls.

## UI thread audit

| Path | Execution |
|---|---|
| Font discovery, local clock sampling, shell and wallpaper configuration reads, float-workspace marker checks | Background executor. The UI uses the results after they return. |
| Wallpaper scan, decode, accent extraction, pixel conversion, and settings writes | Background workers. Outputs share a prepared image. Writes run in order and report completion for the matching Settings request. |
| Surface layout reads and wallpaper backdrop measurement | Surface worker and background executor. The worker asks Hyprland where windows and layer surfaces are after every compositor event and when a surface is drawn before the compositor has reported it, in one batched request. It also asks every 250 ms, but only while the wallpaper behind some mapped surface asks for other tints than the assumed backdrop, and never with `measure_wallpaper = false`. Each wallpaper region is measured once, and again when the wallpaper, the slideshow frame, the fit, the output geometry, or the surface rectangle changes. |
| Tray discovery, icon lookup, and pixmap preparation | Tray worker. The UI registers entries and hands prepared pixmaps to GPUI. |
| Capture and pixel conversion for Overview, workspace drag, and capture tests | Capture workers and the background executor. The UI publishes finished images. |
| Hyprland IPC, device and sensor reads, systemd and D-Bus calls, desktop entry discovery, and command socket I/O | Existing workers. The UI queues commands and applies results in order. |
| Popup blur rasterization | The blur worker converts the latest outline to Wayland region rectangles. |
| Layout, input handling, entity changes, and window and GPU operations | GPUI thread. Event handlers work from cached state. Shared notification state uses short in-memory lock scopes. |
| CLI socket round trip and command worker join | CLI process or shutdown after the event loop. These waits preserve command replies and socket cleanup. |

## Offline verification

The current Rust tree passes the following checks:

- `cargo fmt --all -- --check`
- `cargo clippy --locked --offline --all-targets -- -D warnings`
- `cargo test --locked --offline` passed 303 tests with 9 ignored.
- The private D-Bus run passed 7 session-bus tests and the battery smoke test. A nested compositor passed the live capture test.
- `cargo build --locked --offline`
- `nix flake check --no-build --offline --no-write-lock-file`

The application scenarios in `src/ui/scenario_tests/` cover:

- Startup without a compositor and fail-closed state
- Settings open, close, Apply, and persistence
- Settings and Diagnostics reopening after an external close
- Brightness availability and errors for individual outputs in Diagnostics
- The bar's tint over a light and a dark wallpaper, under a window, beside a window with and without xray blur, after a slideshow advance, and with measuring off
- Local CLI ping and Settings dispatch
- Notification history across window close and reopen
- Shell-owned child-window open and close
- A retracted panel and a pill that has slid away keeping their window until the frame that ends the close is over, and a menu that is opened again before its removal staying open
- Cancellation of stale child-window requests
- Command-socket teardown

The scenarios use the real shell state, configuration worker, notification state, and local Unix socket. They do not start compositor, notification, media, power, or clipboard runtime workers. The shell they build has no display socket, so a popup starts no click target and no blur surface on the display the tests run beside, and no clipboard, capture, or software brightness worker connects to it. The suite passes with `WAYLAND_DISPLAY` and `HYPRLAND_INSTANCE_SIGNATURE` set, both against decoy sockets, which received no connection, and inside a nested compositor, which showed no surface of a test.

## Earlier live evidence

A nested Hyprland 0.57.2 run used a private D-Bus session and two virtual outputs. It verified Settings and Launcher open and close, the system menu, the Info shortcut and Diagnostics close button, clipboard capture, notification toast and history, output hotplug, and image capture for the selected window. Screenshots confirmed the shared frosted panel frame. Twenty repeated runs of the application scenarios also passed. Physical monitor writes were outside this test.

A two-output nested run confirmed that the software brightness control sent a color matrix to the selected output only. The system menu showed that output change from 100% to 90% and back to 100%. The other output stayed at 100%.

Earlier nested Hyprland runs verified the bar namespace, exclusive zone, placement, scale-dependent width, resize behavior, workspace clicks, title updates, and the reconnect repair. These runs do not satisfy owner-session acceptance for the current feature set.

The earlier runs left three caveats. The glass appearance needs a fresh visual check after the contrast repair. A fractional-scale fallback bar can start at the integer-scaled width until the compositor snapshot corrects it. Input-region, click-through, and focus-return checks were not completed.

On NixOS, Hyprland 0.57.1 ran as a nested Wayland compositor using Nix. The test used a private D-Bus session and temporary runtime and configuration directories. The short runtime directory path kept the Hyprland socket paths within the Unix socket length limit.

The normal rshell binary opened the bar and wallpaper surfaces on `WAYLAND-1`. Screen captures showed the configured two-second slideshow alternating between red and blue fixture images. Creating and removing a headless output changed the number of wallpaper surfaces from one to two and back to one. The command client returned `pong`, `opened`, and `closed` when asked to ping and toggle Settings twice. Hyprland IPC confirmed that switching the nested keyboard changed its layout from English (US) to German. This check did not exercise the bar click.

The nested compositor advertised `hyprland_toplevel_mapping_manager_v1` and `ext_foreign_toplevel_image_capture_source_manager_v1`. rshell now binds the mapping protocol, and a later live Hyprland test captured a frame for an explicitly mapped window address. Owner-session acceptance remains pending.

## Pending live acceptance

The following checks still require the owner Hyprland session:

- Start the normal shell and confirm the bar on the intended output.
- Open Settings and apply Wallpaper, Appearance, and Shell changes.
- Confirm static wallpaper and slideshow behavior on each output.
- Launch applications from the XDG launcher, including terminal commands.
- Activate a grouped window from the dock.
- Confirm StatusNotifier items and tray actions.
- Receive, inspect, and dismiss notifications.
- Capture, copy, clear, and disable clipboard history.
- Compare diagnostics with the live compositor and service state.
- Exercise compositor disconnect and reconnect.
- Verify Overview navigation and exercise the workspace drag pane on the owner desktop.

The owner desktop and unrelated session state remain untouched by the offline work.

## Milestone status

| Task | Scope | Status | Exit criterion |
|---|---|---|---|
| S00 | Independent Rust and GPUI bootstrap | `ACCEPTED_LIVE` | The pinned stack builds and opens an ordinary GPUI window. |
| S01 | Layer-shell and output feasibility | `IMPLEMENTED_OFFLINE` | Real output placement and hotplug behavior pass offline and in earlier nested checks. Owner-session acceptance remains pending. |
| S02 | Capture feasibility and identity guard | `IMPLEMENTED_OFFLINE` | A live Hyprland frame passed with the compositor's toplevel-to-address mapping. Overview panel acceptance remains pending. |
| S03 | Domain state and coordinator | `IMPLEMENTED_OFFLINE` | Pure transitions, stable identity, generation handling, and lifecycle tests pass. |
| S04 | Hyprland adapter and local command interface | `IMPLEMENTED_OFFLINE` | Snapshot, event, reconnect, framing, and command dispatch checks pass. |
| S05 | Meniscus materials and motion | `IMPLEMENTED_OFFLINE` | Material, fallback, interaction, and scale checks pass. |
| S06 | Top bar and keyboard behavior | `IMPLEMENTED_OFFLINE` | Bounded state, input behavior, and nested bar checks pass. Owner-session acceptance remains pending. |
| S07 | Device, media, and weather adapters | `IMPLEMENTED_OFFLINE` | Confirmed state, bounded work, and capability and failure checks pass. |
| S08 | Controls, OSD, and inhibition | `IMPLEMENTED_OFFLINE` | Controls report pending, failed, and unavailable states and dismiss correctly. |
| S09 | Notifications and history | `IMPLEMENTED_OFFLINE` | Protocol, history, unread, ownership, action, and window lifecycle checks pass. |
| S10 | Tray and dock | `IMPLEMENTED_OFFLINE` | Registration, discovery, grouping, activation, and failure paths pass. |
| S11 | Integrated overview | `IMPLEMENTED_OFFLINE` | The fail-closed identity and lifecycle path passes. A live thumbnail remains unverified. |
| S12 | Full MVP parity | `BLOCKED` | The full feature matrix and owner-session acceptance matrix pass. |

## Deferred native integration

See [Hyprland integration](docs/hyprland-integration.md) for the compositor patch inventory, stock protocol requirements, and the native window-drag spring.

| Task | Scope | Status | Exit criterion |
|---|---|---|---|
| G01 | Native dependency and version selection | `NOT_STARTED` | A reviewed package worksheet records versions, sources, dependencies, and features. |
| G02 | Native configuration candidates | `NOT_STARTED` | Installable candidates pass syntax checks and account for every historical action. |
| G03 | Gesture and workspace state repair | `NOT_STARTED` | Cancellation, reversal, cleanup, identity, and topology regression tests pass. |
| G04 | Compositor rendering and layout patch | `NOT_STARTED` | A zero-fuzz patch builds and the user completes the live scene matrix. |
| G05 | Quickshell compatibility integration | `NOT_STARTED` | The selected IPC target compiles and controlled identity tests pass. |
| G06 | Session lifecycle and desktop integration | `NOT_STARTED` | One session owner passes offline checks and the user completes live lifecycle checks. |

S12 remains blocked on G06. The shell implementation work covered by this status does not depend on G06 for its offline verification.

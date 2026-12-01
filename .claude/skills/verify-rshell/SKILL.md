---
name: verify-rshell
description: Drive rshell, the GPUI layer-shell desktop shell for Hyprland, inside a disposable, off-screen nested Hyprland with its own runtime dir, config dir, and D-Bus session. Launch it, health-check it, drive the bar, panels, launcher, notifications, tray, outputs, and the `rshell` command socket with a virtual pointer and keyboard, and capture screenshots, contrast measurements, and compositor state as proof. Use when a change must be shown working in the real shell rather than in `cargo test`.
---

# Verify rshell in a nested Hyprland

rshell is a Wayland layer-shell desktop shell: a top bar, wallpaper, panels (Settings, system menu, notification history), a launcher, a dock, overview, notification toasts, and a tray. It also has a CLI, `rshell ping|settings|launcher`, which talks to the running shell over a Unix command socket. This skill runs the real binary against a nested Hyprland that the run starts and owns. It drives the shell through that CLI, a virtual pointer and keyboard, Hyprland IPC, and D-Bus, and keeps the proof on disk.

`bin/verify-rshell` does all of it. Paths below are relative to the repository root.

## How the run is built

```
cage (headless wlroots, off-screen, render node only)
 └─ wayland-bind-clamp (version shim, see Helpers)
     └─ Hyprland 0.57 (Wayland backend, one output WAYLAND-1, 1280x720)
         └─ rshell  ← you drive this with rshell, a virtual pointer and keyboard,
                      hyprctl, notify-send, gdbus
```

Nothing appears on the host desktop, and the run never connects to the host compositor. Hyprland cannot run with only its headless backend. It needs a parent compositor to get a GPU buffer allocator. `cage` provides that parent off-screen, with `WLR_BACKENDS=headless`.

## Isolation rules

- Drive only the instance that your own `launch` started. Every command except `launch` and `list` requires `RSV_RUN`, and `doctor` proves that the processes belong to that run. Never point `rshell`, `hyprctl`, `notify-send`, or `gdbus` at the host session yourself; run them through `verify-rshell run`. The pointer, keyboard, and tray helpers in `bin/` refuse to start outside a run.
- The run gets a private `XDG_RUNTIME_DIR` (`/tmp/rsv.XXXXXX`), `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME`, and `XDG_STATE_HOME`, and a private session bus with no activatable services. Every process starts from `env -i` plus an allowlist, so the host session bus, compositor sockets, PipeWire, dconf, and user config never leak in.
- The system bus is blocked (`DBUS_SYSTEM_BUS_ADDRESS` points at a missing socket). Wi-Fi, Bluetooth, power profile, battery, Keep Awake, and the other logind and UPower controls therefore show as unavailable. That is deliberate, because those controls change the real machine. Do not unblock them to make a journey pass.
- `LIBSEAT_BACKEND=disabled` makes libseat refuse to open a seat, so neither cage nor Hyprland can take the real seat, GPU outputs, or input devices. The Hyprland log shows `No backend matched name 'disabled'` and `DRM Backend failed`. That is the guard working.
- Runs are independent. Two agents can launch runs side by side, because sockets, buses, and config are per run. Never drive or clean up a run you did not launch.
- A process belongs to the run when its environment carries `RSHELL_VERIFY_RUN=<run>`. Hyprland's binary has `cap_sys_nice`, which makes its environment unreadable, so it belongs when its parent does. Cleanup kills only those processes. Never kill by process name.

## Launch

Requirements:

- `cage`, `Hyprland`, and `hyprctl`. The run is tested with cage 0.3.1 on wlroots 0.20 and Hyprland 0.57.1. Hyprland must be 0.57 or newer, because the generated config is Lua.
- `dbus-daemon`, `grim`, `jq`, `python3`, and `gdbus`
- for `contrast`, Pillow for the system `python3`; for the tray and portal fixtures, PyGObject. Each helper names the missing module when it fails.
- a DRM render node, such as `/dev/dri/renderD128`
- an offline-buildable checkout: run `cargo fetch --locked` once

No host Wayland session is needed.

```console
.claude/skills/verify-rshell/bin/verify-rshell launch
export RSV_RUN=<the run ID it printed>
```

`launch` does this, in order:

1. Runs `cargo build --locked --offline` and uses `target/debug/rshell`. Pass `--no-build` to reuse the current binary.
2. Creates the run directory and a fresh baseline:
   - A Hyprland Lua config: no animations, no Xwayland, no logo, and no startup or update notices.
   - An rshell `wallpaper.json` whose static wallpaper is a solid `#1f6f8b` fixture PNG.
   - No `shell.json`, so every shell setting has its default.
3. Starts a private `dbus-daemon` on `$XDG_RUNTIME_DIR/bus`.
4. Starts `cage`, which runs Hyprland behind the bind clamp. It waits up to 30 s for `hyprctl instances` to list the instance, checks that the instance belongs to this run, and records its signature and Wayland socket.
5. Starts rshell in the nested session with `RUST_LOG=warn,rshell=debug`, under a waiter that writes rshell's exit status and exit time to `logs/rshell.exit` when it exits.
6. Waits up to 60 s for the shell to be ready. Ready means usable: `rshell ping` answers `pong`, and `hyprctl layers` lists an `rshell-bar` layer surface.

On any failure, launch prints the log tails, runs cleanup, and exits 1. The logs and any Hyprland crash report stay in the run directory.

## Doctor

Run it first, and again whenever anything looks off. It is read-only.

```console
.claude/skills/verify-rshell/bin/verify-rshell doctor
```

It prints `ok`, `warn`, or `FAIL` for each check and exits 1 on any `FAIL`:

- The runtime dir exists, belongs to you, and is mode 700.
- The dbus-daemon, cage, Hyprland, and rshell PIDs are alive and belong to this run.
- rshell runs the current `target/debug/rshell`. If the binary was rebuilt after launch, this fails; clean up and launch again.
- The worktree's `git describe` still matches the launch. A mismatch is a warning.
- The nested Hyprland answers `hyprctl version`, and its instance belongs to the recorded PID.
- `rshell ping` answers `pong`, and `rshell-bar` is mapped.
- rshell owns `org.freedesktop.Notifications` on the private bus.
- The nested Hyprland advertises `zwlr_virtual_pointer_manager_v1` and `zwp_virtual_keyboard_manager_v1`. Without them this is a warning, and `pointer`, `key`, and `type` fail.
- `logs/rshell.log` has no panic. The same line counts the log's ERROR lines, rshell's own (`ERROR rshell::...]`) and GPUI's (`ERROR]`). A count above 0 is not a `FAIL`; read those lines before you trust the run.

## Drive

Every user action goes through `verify-rshell`, which executes it inside the nested session and records it as evidence. `run` takes any command. Inside it, `rshell` is the binary under test, and `hyprctl`, `grim`, `notify-send`, and `gdbus --session` reach only the nested instance and private bus. `pointer`, `key`, and `type` are the user's mouse and keyboard.

```console
V=.claude/skills/verify-rshell/bin/verify-rshell
$V run -- rshell ping                         # pong, exit 0
$V run -- rshell settings                     # opened (or closed)
$V wait-layer rshell-system-menu              # waits until the Settings surface maps
$V shot settings-open --settle rshell-system-menu
$V pointer click 1094 115                     # left-click the Shell tab of Settings
$V pointer scroll 1076 300 20                 # turn the wheel 20 clicks down over the page
$V pointer click 640 225 right                # right-click the launcher's first row
$V pointer move 640 600                       # park the cursor on the wallpaper
$V type "te"                                  # types into the surface with keyboard focus
$V key Down                                   # one key: Escape, Return, Tab, BackSpace, Left, ...
$V key ctrl+d                                 # with modifiers: shift, ctrl, alt, super
$V contrast settings-open 920 62 1000 88 --min 4.5
$V run -- notify-send -p -a verify "Title" "Body"
$V run -- hyprctl output create headless RSV-2
```

Pointer:

- `pointer move X Y`, `pointer click X Y [left|right|middle]`, and `pointer scroll X Y STEPS` take layout pixels. These are the numbers that `hyprctl -j layers` reports and that a full `shot` shows, so read a target's position off a screenshot.
- Each command prints what it did and `cursor at X,Y`, the position the compositor reports afterwards. It fails when the cursor is not where you asked.
- `scroll` turns the wheel `STEPS` clicks. Positive scrolls down. A page stops at its end, so a large count is a reliable way to reach the bottom.
- The cursor is drawn in screenshots, and hover styles follow it. Park it with `pointer move` before a `shot` when it would cover what you are proving.

Keyboard:

- `type TEXT` types printable ASCII, and `key NAME` presses one key: `Escape`, `Return`, `Tab`, `BackSpace`, `Delete`, `Left`, `Right`, `Up`, `Down`, `Home`, `End`, `Page_Up`, `Page_Down`, `Insert`, `space`, `F1` to `F12`, or one ASCII character. Prefix modifiers with `+`, as in `shift+Tab` or `ctrl+a`.
- Keys go to the surface that has keyboard focus. The launcher takes focus when it opens. A text field in Settings takes it after a click. Otherwise the focused window gets them.
- The keyboard has the US layout and sends evdev keycodes, holding Shift for capitals and shifted symbols, as a physical keyboard does.

Each call creates a virtual device, sends its events, and removes the device, which takes about 0.6 s. The devices are a `zwlr_virtual_pointer_v1` and a `zwp_virtual_keyboard_v1`; Hyprland 0.57.1 advertises both managers, and `doctor` checks for them. To see everything the nested compositor advertises, run `$V run -- python3 -I .claude/skills/verify-rshell/bin/wayland-input globals`.

`lose-display` kills the run's nested Hyprland, which takes rshell's display away, and prints rshell's exit status, the seconds from the loss to the exit, the lines its log gained, and whether its command socket file is gone. It fails when rshell is still running after `--timeout` seconds, 5 by default. Only `cleanup` can follow it. `features/lost-display.md` has the recipe.

`contrast SHOT X0 Y0 X1 Y1` measures text against its backing in a region of the screenshot `SHOT`, up to but not including `X1,Y1`. Draw the region tightly around one piece of text on one backing. It prints the backing (the most common colour), the text (the pixel that contrasts most with the backing), and their WCAG 2 ratio. `--ink RRGGBB` adds the count of pixels that match a designed colour and the ratio the design intends. `--min RATIO` makes it fail below that ratio. It needs Pillow and says so when Pillow is missing.

Stable handles:

- Layer-shell namespaces, read from `hyprctl -j layers` and awaited with `wait-layer`:
  - Always mapped at baseline: `rshell-bar` (one, on the bar output) and `rshell.wallpaper` (one per output).
  - Mapped on demand: `rshell-launcher`, `rshell-system-menu` (Settings, the system menu, sensors, and notification history share it), `rshell-notification-toast`, `rshell-osd` (the feedback pill, for about two seconds), `rshell-dock`, `rshell-dock-edge`, `rshell-overview`, `rshell-clipboard`, `rshell-tooltip`, and `rshell-workspace-drag`.
  - Mapped with every popup: `rshell-popup-backdrop`, plus an `rshell-popup-blur` of the popup's size behind it. The notification toast and the OSD pill have the blur layer without the backdrop.
- Command socket replies: `pong`, `opened`, or `closed` with exit 0. A failure prints `rshell: ...` on stderr and exits 1.
- D-Bus names on the private bus: `org.freedesktop.Notifications` (`GetServerInformation` returns `rshell`) and `org.kde.StatusNotifierWatcher`.
- Files the shell saves: `$XDG_CONFIG_HOME/rshell/shell.json` and `wallpaper.json`, readable inside `run`. `$RSV_EVIDENCE` is the run's evidence directory there, so `V run -- sh -c 'cp "$XDG_CONFIG_HOME/rshell/shell.json" "$RSV_EVIDENCE/"'` keeps a copy.
- Hyprland IPC for compositor state and actions:
  - state: `hyprctl -j monitors|workspaces|clients|layers`
  - outputs: `hyprctl output create headless NAME` and `hyprctl output remove NAME`
  - Lua dispatches, such as `hyprctl dispatch 'hl.dsp.focus({ workspace = 2 })'`

What this harness cannot do yet:

- Hold a button across calls. A click presses and releases in one call, so a pointer drag has no driver. The workspace drag is driven by the compositor events that the owner's drag binding sends; `features/workspace-drag.md` has the cycle.
- Type anything but printable ASCII on the US layout. There is no input method and no touch device.
- Reach the real machine. Wi-Fi, Bluetooth, power, and brightness controls stay unavailable, because the system bus is blocked.

A journey that needs one of these reports it as unreachable, with the attempted entry point. Never substitute a different entry point and call the original path verified.

`features/README.md` is the map of what to drive and how. Read it, then follow the feature file for the behavior you need to prove.

## Evidence

Each run keeps its proof in `${RSHELL_VERIFY_ROOT:-${XDG_STATE_HOME:-~/.local/state}/rshell-verify}/<run>/`, outside the worktree, so it outlives both cleanup and the worktree:

- `evidence/NNN-<command>.run.txt`: one file per `run`, `pointer`, `key`, `type`, or `contrast`, with the time, the exact command, the exit code, stdout, and stderr.
- `evidence/<name>.png`, plus `<name>.layers.json`, `<name>.clients.json`, and `<name>.monitors.json`, from `verify-rshell shot`. These record the screen and the compositor's view of it at the same moment.
- `logs/rshell.log` (rshell stderr), `logs/rshell.exit` (once rshell has exited: `status=N time=SECONDS`, where a status above 128 is 128 plus the signal that ended it), `logs/cage.log` (cage and early Hyprland output), `logs/hyprland.log` (copied at cleanup), `logs/hyprland-version.json`, and any `hyprlandCrashReport*.txt`.
- `run.env`: the run's paths, PIDs and their start times, the instance signature, and the `git describe` of the build.

Proof standards:

- Exercise the real user path, such as the `rshell` CLI, a click, a typed query, an application sending a D-Bus notification, or a compositor output change. Do not use the test modes (`--smoke-test`, `--layer-shell-test`, `--capture-test`) or the scenario tests as proof of shell behavior.
- Capture the action and the resulting state. The recorded `run` file covers the action, and a `wait-layer` plus a `shot` cover the state. A reply such as `opened` arrives before the surface maps, so it is not proof by itself.
- Panels open with motion. Pass `--settle <namespace>` to `shot` so the screenshot waits until that surface stops changing. A shot taken right after `wait-layer` can show an empty card.
- Verify side effects as well as what is visible. Examples are a surface in `hyprctl layers`, a D-Bus reply, or a file under the run's config dir. Copy such a file into `evidence/` before cleanup, because cleanup deletes `scratch/`.
- Name the feature ID and entry point when you report a proof, and list the evidence files.

## Cleanup

```console
.claude/skills/verify-rshell/bin/verify-rshell cleanup
```

Cleanup does this, in order:

1. Copies the Hyprland log and any crash report into `logs/`.
2. Records every process of the run, with its start time.
3. Sends SIGTERM to rshell, Hyprland, cage, and the dbus-daemon, then repeats SIGTERM for up to 5 s. Finally it sends SIGKILL to any recorded process still alive.
4. Removes the runtime dir and `scratch/`, writes `cleaned`, and lists the evidence and log files it kept.

Run it after every attempt, including failed ones. `verify-rshell list` shows each run as `live`, `stopped, not cleaned`, or `cleaned`. Clean up a stranded run of your own with `RSV_RUN=<id> verify-rshell cleanup`.

## Helpers

Every helper is executable. `bin/verify-rshell` prints its usage when run with no arguments:

```console
.claude/skills/verify-rshell/bin/verify-rshell launch [--no-build]
.claude/skills/verify-rshell/bin/verify-rshell doctor
.claude/skills/verify-rshell/bin/verify-rshell run [--] CMD [ARGS...]
.claude/skills/verify-rshell/bin/verify-rshell pointer move X Y
.claude/skills/verify-rshell/bin/verify-rshell pointer click X Y [left|right|middle]
.claude/skills/verify-rshell/bin/verify-rshell pointer scroll X Y STEPS
.claude/skills/verify-rshell/bin/verify-rshell key [MOD+...]NAME
.claude/skills/verify-rshell/bin/verify-rshell type TEXT
.claude/skills/verify-rshell/bin/verify-rshell wait-layer NAMESPACE [--absent | --count N] [--timeout SECONDS]
.claude/skills/verify-rshell/bin/verify-rshell shot NAME [OUTPUT] [--settle NAMESPACE]
.claude/skills/verify-rshell/bin/verify-rshell contrast SHOT X0 Y0 X1 Y1 [--ink RRGGBB]... [--min RATIO]
.claude/skills/verify-rshell/bin/verify-rshell lose-display [--timeout SECONDS]
.claude/skills/verify-rshell/bin/verify-rshell cleanup
.claude/skills/verify-rshell/bin/verify-rshell list
```

Environment overrides:

- `RSHELL_VERIFY_ROOT` moves the evidence root.
- `RSHELL_VERIFY_RENDER_NODE` picks the render node.
- `RUST_LOG` overrides rshell's log filter at launch.

Four Python helpers sit behind those commands or stand in for an application. Each one's docstring is its manual:

- `bin/wayland-input` is the virtual pointer and keyboard behind `pointer`, `key`, and `type`. It speaks the Wayland wire protocol directly, so it needs no bindings.
- `bin/contrast` is the measurement behind `contrast`.
- `bin/sni-fixture` is a tray application for `features/tray.md`. `launch` puts it on `PATH` inside the run, so start it with `V run -- sh -c 'sni-fixture one ff3030 >"$RSV_EVIDENCE/fixture-one.log" 2>&1 &'`.
- `bin/portal-fixture` is a desktop portal's file chooser for `features/settings-panel.md`. The private bus has no portal, so Browse in Settings fails until this owns the portal's name. It shows no dialog: it chooses a folder, cancels, fails, or leaves the bus, as its argument says. With `--delay SECONDS` the request stays open that long, and the fixture logs a `Close` the shell sends meanwhile. `launch` puts it on `PATH` too, so start it with `V run -- sh -c 'portal-fixture "$XDG_RUNTIME_DIR" >"$RSV_EVIDENCE/portal.log" 2>&1 &'`.

`bin/wayland-bind-clamp` is verification scaffolding that `launch` starts inside cage. You never call it yourself:

```console
python3 -I .claude/skills/verify-rshell/bin/wayland-bind-clamp -- Hyprland --config <file>
```

Hyprland 0.57.1 (aquamarine 0.16) binds `xdg_wm_base` at version 6 whatever its parent advertises, and cage 0.3.1 advertises version 5. The clamp proxies the Wayland connection between cage and Hyprland and lowers each `wl_registry.bind` to the advertised version. Version 6 adds no requests over version 5, so nothing else changes. It never sits between rshell and Hyprland. Delete it, and the line in `launch` that starts it, once cage advertises version 6.

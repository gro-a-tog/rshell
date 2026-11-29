---
name: verify-rshell
description: Drive rshell, the GPUI layer-shell desktop shell for Hyprland, inside a disposable, off-screen nested Hyprland with its own runtime dir, config dir, and D-Bus session. Launch it, health-check it, drive the bar, panels, launcher, notifications, outputs, and the `rshell` command socket, and capture screenshots plus compositor state as proof. Use when a change must be shown working in the real shell rather than in `cargo test`.
---

# Verify rshell in a nested Hyprland

rshell is a Wayland layer-shell desktop shell: a top bar, wallpaper, panels (Settings, system menu, notification history), a launcher, a dock, overview, notification toasts, and a tray. It also has a CLI, `rshell ping|settings|launcher`, which talks to the running shell over a Unix command socket. This skill runs the real binary against a nested Hyprland that the run starts and owns. It drives the shell through that CLI, Hyprland IPC, and D-Bus, and keeps the proof on disk.

`bin/verify-rshell` does all of it. Paths below are relative to the repository root.

## How the run is built

```
cage (headless wlroots, off-screen, render node only)
 └─ wayland-bind-clamp (version shim, see Helpers)
     └─ Hyprland 0.57 (Wayland backend, one output WAYLAND-1, 1280x720)
         └─ rshell  ← you drive this with rshell, hyprctl, notify-send, gdbus
```

Nothing appears on the host desktop, and the run never connects to the host compositor. Hyprland cannot run with only its headless backend. It needs a parent compositor to get a GPU buffer allocator. `cage` provides that parent off-screen, with `WLR_BACKENDS=headless`.

## Isolation rules

- Drive only the instance that your own `launch` started. Every command except `launch` and `list` requires `RSV_RUN`, and `doctor` proves that the processes belong to that run. Never point `rshell`, `hyprctl`, `notify-send`, or `gdbus` at the host session yourself; run them through `verify-rshell run`.
- The run gets a private `XDG_RUNTIME_DIR` (`/tmp/rsv.XXXXXX`), `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME`, and `XDG_STATE_HOME`, and a private session bus with no activatable services. Every process starts from `env -i` plus an allowlist, so the host session bus, compositor sockets, PipeWire, dconf, and user config never leak in.
- The system bus is blocked (`DBUS_SYSTEM_BUS_ADDRESS` points at a missing socket). Wi-Fi, Bluetooth, power profile, battery, Keep Awake, and the other logind and UPower controls therefore show as unavailable. That is deliberate, because those controls change the real machine. Do not unblock them to make a journey pass.
- `LIBSEAT_BACKEND=disabled` makes libseat refuse to open a seat, so neither cage nor Hyprland can take the real seat, GPU outputs, or input devices. The Hyprland log shows `No backend matched name 'disabled'` and `DRM Backend failed`. That is the guard working.
- Runs are independent. Two agents can launch runs side by side, because sockets, buses, and config are per run. Never drive or clean up a run you did not launch.
- A process belongs to the run when its environment carries `RSHELL_VERIFY_RUN=<run>`. Hyprland's binary has `cap_sys_nice`, which makes its environment unreadable, so it belongs when its parent does. Cleanup kills only those processes. Never kill by process name.

## Launch

Requirements:

- `cage`, `Hyprland`, and `hyprctl`. The run is tested with cage 0.3.1 on wlroots 0.20 and Hyprland 0.57.1. Hyprland must be 0.57 or newer, because the generated config is Lua.
- `dbus-daemon`, `grim`, `jq`, `python3`, and `gdbus`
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
5. Starts rshell in the nested session with `RUST_LOG=warn,rshell=debug`.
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
- `logs/rshell.log` has no panic.

## Drive

Every user action goes through `verify-rshell run`, which executes the command inside the nested session and records it as evidence. Inside `run`, `rshell` is the binary under test, and `hyprctl`, `grim`, `notify-send`, and `gdbus --session` reach only the nested instance and private bus.

```console
V=.claude/skills/verify-rshell/bin/verify-rshell
$V run -- rshell ping                         # pong, exit 0
$V run -- rshell launcher                     # opened (or closed)
$V wait-layer rshell-launcher                 # waits until the launcher surface maps
$V shot launcher-open --settle rshell-launcher
$V run -- notify-send -p -a verify "Title" "Body"
$V run -- hyprctl output create headless RSV-2
```

Stable handles:

- Layer-shell namespaces, read from `hyprctl -j layers` and awaited with `wait-layer`:
  - Always mapped at baseline: `rshell-bar` (one, on the bar output) and `rshell.wallpaper` (one per output).
  - Mapped on demand: `rshell-launcher`, `rshell-system-menu` (Settings, the system menu, sensors, and notification history share it), `rshell-notification-toast`, `rshell-dock`, `rshell-dock-edge`, `rshell-overview`, `rshell-clipboard`, `rshell-tooltip`, and `rshell-workspace-drag`.
  - Mapped with every popup: `rshell-popup-backdrop`, plus `rshell-popup-blur` behind the launcher.
- Command socket replies: `pong`, `opened`, or `closed` with exit 0. A failure prints `rshell: ...` on stderr and exits 1.
- D-Bus names on the private bus: `org.freedesktop.Notifications` (`GetServerInformation` returns `rshell`) and `org.kde.StatusNotifierWatcher`.
- Hyprland IPC for compositor state and actions:
  - state: `hyprctl -j monitors|workspaces|clients|layers`
  - outputs: `hyprctl output create headless NAME` and `hyprctl output remove NAME`
  - Lua dispatches, such as `hyprctl dispatch 'hl.dsp.focus({ workspace = 2 })'`

What this harness cannot do yet: click or type. Hyprland 0.57 has no click dispatcher, and no virtual-pointer or virtual-keyboard client (`wlrctl`, `wtype`) is installed. Bar clicks, Settings Apply, launcher search, and dock activation therefore have no driver. A journey that needs one reports it as unreachable, with the attempted entry point. Never substitute a different entry point and call the clicked path verified.

`features/README.md` is the map of what to drive and how. Read it, then follow the feature file for the behavior you need to prove.

## Evidence

Each run keeps its proof in `${RSHELL_VERIFY_ROOT:-${XDG_STATE_HOME:-~/.local/state}/rshell-verify}/<run>/`, outside the worktree, so it outlives both cleanup and the worktree:

- `evidence/NNN-<command>.run.txt`: one file per `run`, with the time, the exact command, the exit code, stdout, and stderr.
- `evidence/<name>.png`, plus `<name>.layers.json`, `<name>.clients.json`, and `<name>.monitors.json`, from `verify-rshell shot`. These record the screen and the compositor's view of it at the same moment.
- `logs/rshell.log` (rshell stderr), `logs/cage.log` (cage and early Hyprland output), `logs/hyprland.log` (copied at cleanup), `logs/hyprland-version.json`, and any `hyprlandCrashReport*.txt`.
- `run.env`: the run's paths, PIDs and their start times, the instance signature, and the `git describe` of the build.

Proof standards:

- Exercise the real user path, such as the `rshell` CLI, an application sending a D-Bus notification, or a compositor output change. Do not use the test modes (`--smoke-test`, `--layer-shell-test`, `--capture-test`) or the scenario tests as proof of shell behavior.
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

Both helpers are executable. `bin/verify-rshell` prints its usage when run with no arguments:

```console
.claude/skills/verify-rshell/bin/verify-rshell launch [--no-build]
.claude/skills/verify-rshell/bin/verify-rshell doctor
.claude/skills/verify-rshell/bin/verify-rshell run [--] CMD [ARGS...]
.claude/skills/verify-rshell/bin/verify-rshell wait-layer NAMESPACE [--absent | --count N] [--timeout SECONDS]
.claude/skills/verify-rshell/bin/verify-rshell shot NAME [OUTPUT] [--settle NAMESPACE]
.claude/skills/verify-rshell/bin/verify-rshell cleanup
.claude/skills/verify-rshell/bin/verify-rshell list
```

Environment overrides:

- `RSHELL_VERIFY_ROOT` moves the evidence root.
- `RSHELL_VERIFY_RENDER_NODE` picks the render node.
- `RUST_LOG` overrides rshell's log filter at launch.

`bin/wayland-bind-clamp` is verification scaffolding that `launch` starts inside cage. You never call it yourself:

```console
python3 -I .claude/skills/verify-rshell/bin/wayland-bind-clamp -- Hyprland --config <file>
```

Hyprland 0.57.1 (aquamarine 0.16) binds `xdg_wm_base` at version 6 whatever its parent advertises, and cage 0.3.1 advertises version 5. The clamp proxies the Wayland connection between cage and Hyprland and lowers each `wl_registry.bind` to the advertised version. Version 6 adds no requests over version 5, so nothing else changes. It never sits between rshell and Hyprland. Delete it, and the line in `launch` that starts it, once cage advertises version 6.

# Lost display

rshell stops when it loses its display. The compositor exits, or it ends rshell's connection with a protocol error, and rshell writes one error line that names the loss, removes its command socket file, and exits with status 1, so whoever started it can start it again. A helper that holds a connection of its own to that display, such as the click target and the blur behind an open popup, loses it too and can write a line of its own, so the log gains one line with nothing open and a few with a popup open. Nothing else that closes a surface ends the shell.

## Sub-features

- `display-compositor-gone` writes the line that names the loss and exits with status 1 when the compositor exits.
- `display-protocol-error` writes the line that names the loss and exits with status 1 when the compositor ends rshell's connection with a protocol error.
- `display-socket-file` removes `rshell.sock` before the exit, which runs none of the shell's ordinary shutdown.
- `display-helper-lines` adds at most a few lines from the helpers of an open popup, which lose the same display.
- `display-stays` keeps the shell running when a panel, a toast, or a tooltip closes, and when an output is added and removed.
- `display-tests-apart` runs the test suite beside a real compositor without one test surface reaching it.

## How to get to it (user POV)

- Log out of Hyprland, or let it crash, while rshell runs.
- Nothing in rshell asks the compositor for something it forbids, so no user path leads to a protocol error today.
- Close a panel with its close button, let a notification toast expire, move the pointer off a control with a tooltip, or unplug and plug a monitor.

## Driving it with verify-rshell

Preconditions:

- A fresh baseline run. `V lose-display` ends the run's compositor, so only `V cleanup` can follow it.
- `logs/rshell.exit` in the run directory does not exist while rshell runs. When rshell exits, it holds `status=N time=SECONDS`, where a status above 128 is 128 plus the signal that ended it.

- **Ordinary closes.** Open and close Settings with `V run -- rshell settings`, `V wait-layer rshell-system-menu`, `V run -- rshell settings`, and `V wait-layer rshell-system-menu --absent`. Post a toast with `V run -- notify-send -p -t 1500 -a verify-rshell "Build finished" "toast"`, then `V wait-layer rshell-notification-toast` and `V wait-layer rshell-notification-toast --absent --timeout 15`. Show a tooltip with `V pointer move 640 400`, `V pointer move 990 18`, and `V wait-layer rshell-tooltip`, and close it with `V pointer move 640 400` and `V wait-layer rshell-tooltip --absent`. Add and remove an output with `V run -- hyprctl output create headless RSV-2`, `V wait-layer rshell.wallpaper --count 2`, `V run -- hyprctl output remove RSV-2`, and `V wait-layer rshell.wallpaper --count 1`. After each step `V run -- rshell ping` prints `pong`, `logs/rshell.exit` does not exist, and `logs/rshell.log` has no line with `lost the display connection`.
- **The compositor goes away.** In a baseline run with nothing open, run `V lose-display`. It kills the run's nested Hyprland and prints what it measured: `rshell exited with status 1, 0.127 s after the loss; its log gained 1 lines, and its socket file is gone`, with a time under half a second. The line gained is `ERROR rshell::logging] lost the display connection, so rshell exits: Io error: Broken pipe (os error 32)`, or the same with `Connection reset by peer (os error 104)`. The run's runtime directory no longer holds `rshell.sock`, and still holds the empty `rshell.sock.lock`. A shell that left the file behind would print `its socket file is left behind`. The command fails, and says that rshell is still running, when rshell has not exited within `--timeout` seconds, 5 by default.
- **The compositor goes away behind a popup.** Open Settings with `V run -- rshell settings` and `V wait-layer rshell-system-menu`, then run `V lose-display`. It prints `rshell exited with status 1, 0.281 s after the loss; its log gained 3 lines, and its socket file is gone`. The popup's click target and its blur each hold a connection of their own on a worker thread, and each wrote `ERROR wayland_backend::sys::client_impl] Io error: Broken pipe (os error 32)` before the line that names the loss. With the launcher and a toast open, a run gained 4 lines: those three, then `WARN  rshell::services::popup_backdrop] popup backdrop unavailable: Io error: Broken pipe (os error 32)`. How many helper lines are written before the shell is gone varies from run to run. Whatever is open, exactly one line has `lost the display connection`, and the log gains no more than a few lines.
- **A protocol error.** No recipe from the shipped shell: nothing in it makes Hyprland end the connection. The last proof used a scratch copy outside the repository that called GPUI's `prompt_for_paths` from `Browse` in Settings, which `clippy.toml` bans. There, 15 presses of `V key Tab` put the focus on `Browse`, and `V key space` made Hyprland answer `zxdg_exporter_v2: error 0: surface must be an xdg_toplevel`. rshell exited with status 1 less than half a second after the key press, and its log gained 3 lines: the two that libwayland prints for the error, and `ERROR rshell::logging] lost the display connection, so rshell exits: Protocol error 0 on object zxdg_exporter_v2@221`. Never build that call in the repository.
- **Cleanup ends it as before.** In a run that still has its compositor, `V cleanup` ends rshell with SIGTERM: `logs/rshell.exit` holds `status=143`, and the log has no line with `lost the display connection`.
- **The tests stay apart.** In a fresh run, `V run -- cargo test --locked --offline` runs the suite with the nested compositor's `WAYLAND_DISPLAY` and `HYPRLAND_INSTANCE_SIGNATURE` and the private bus. It exits 0, and `V run -- hyprctl -j layers`, polled while the tests run, lists only the run's own `rshell-bar` and `rshell.wallpaper`. A test that reached the display would add a surface there, such as `rshell-popup-backdrop`.
- **Proof.** Keep the `lose-display` `.run.txt` file, `logs/rshell.exit`, and the lines `logs/rshell.log` gained. For the tests, keep the `cargo-test` `.run.txt` file and the layer listings.

## Gotchas

- `V lose-display` kills only the Hyprland that this run started, and checks that first. Never end a compositor yourself.
- Before the fix, a protocol error left rshell running with no surfaces, and its log grew by about 50,000 lines a second. If a run shows that again, stop it with `V cleanup` within seconds. The log is in the evidence root, not in the run's temporary directory, so cleanup does not delete it.
- The time `V lose-display` prints starts just before the kill. A loss caused through `V key` or `V pointer` includes the 0.6 s those commands take.
- rshell ends itself with status 1. A status of 143 means that SIGTERM ended it, and 139 would mean that it crashed on the way out.
- `V run -- cargo test` builds into the worktree's `target/`, like any other `cargo test`. It does not rebuild the shell that the run is driving.

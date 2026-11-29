# Command socket CLI

The `rshell` command sends one command to the running shell over its private Unix socket and prints the shell's one-line reply. A user binds these commands to keys or scripts to check the shell, toggle Settings, and toggle the launcher.

## Sub-features

- `cli-ping` answers `pong` while the shell runs.
- `cli-settings` toggles Settings and replies `opened` or `closed`.
- `cli-launcher` toggles the launcher and replies `opened` or `closed`.
- `cli-no-shell` exits 1 with a `command failed` message when no shell is listening.

## How to get to it (user POV)

- Run `rshell ping`, `rshell settings`, or `rshell launcher` in a terminal in the same session as the shell.
- Bind the same commands to compositor keybindings. A keybinding runs the identical command, so the CLI recipe covers it.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- No Settings or launcher surface is open: `V run -- hyprctl -j layers` lists neither `rshell-system-menu` nor `rshell-launcher`.

- **Ping.** Ask the shell whether it is alive. Run `V run -- rshell ping`. Exit code `0` and stdout `pong`.
- **Open Settings.** Run `V run -- rshell settings`. Exit code `0` and stdout `opened`. Then run `V wait-layer rshell-system-menu`, which reports 1 layer surface.
- **Close Settings.** Run `V run -- rshell settings` again. Exit code `0` and stdout `closed`. Then `V wait-layer rshell-system-menu --absent` succeeds.
- **Open launcher.** Run `V run -- rshell launcher`. Exit code `0` and stdout `opened`. Then `V wait-layer rshell-launcher` reports 1 layer surface.
- **Close launcher.** Run `V run -- rshell launcher` again. Exit code `0` and stdout `closed`. Then `V wait-layer rshell-launcher --absent` succeeds.
- **No shell listening.** Point the CLI at an empty runtime dir, which is what a user sees when rshell is not running. Run `V run -- env XDG_RUNTIME_DIR=/nonexistent-rsv rshell ping`. Exit code `1`, empty stdout, and stderr `rshell: command failed: No such file or directory (os error 2)`.
- **Proof.** Keep the `.run.txt` files from each step, plus `V shot cli-settings-open --settle rshell-system-menu` taken between Open Settings and Close Settings. The screenshot shows the Settings panel, and its `layers.json` lists `rshell-system-menu`.

## Gotchas

- The `opened` reply for Settings comes before the surface maps. Always follow it with `wait-layer`. The reply alone does not prove the panel appeared.
- Settings shares the `rshell-system-menu` namespace with the system menu, sensors, and notification history. Opening any of them closes the others.
- Opening the launcher closes the system menu, and opening Settings closes the launcher. When you check one toggle, start with both closed.
- `rshell` with any argument list other than exactly one of `ping`, `settings`, or `launcher` starts a second shell instead of sending a command. Inside a run that second shell fails to bind the socket but can still open surfaces. Never do it.
- The socket is `$XDG_RUNTIME_DIR/rshell.sock`. If `XDG_RUNTIME_DIR` is unset, it is `/tmp/rshell-<uid>/rshell.sock`. Running `rshell` outside `V run` would talk to the host's shell, if one is running.

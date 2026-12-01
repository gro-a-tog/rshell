# Command socket CLI

The `rshell` command sends one command to the running shell over its private Unix socket and prints the shell's one-line reply. A user binds these commands to keys or scripts to check the shell, toggle Settings, and toggle the launcher.

## Sub-features

- `cli-ping` answers `pong` while the shell runs.
- `cli-settings` toggles Settings and replies `opened` or `closed`.
- `cli-launcher` toggles the launcher and replies `opened` or `closed`.
- `cli-no-shell` exits 1 with a `command failed` message when no shell is listening.
- `cli-second-shell` leaves the socket with the running shell when a second shell starts beside it.
- `cli-restart` hands the socket to a shell that started while the old one still ran, once the old one exits.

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
- **Restart.** Do this last, because it stops the shell that `launch` started. Read that shell's PID from `RSV_RSHELL_PID` in the run's `run.env`. Start a second shell beside it with `V run -- sh -c 'rshell >"$RSV_EVIDENCE/second-rshell.log" 2>&1 & echo $! >"$RSV_EVIDENCE/second.pid"'` and wait three seconds. `second-rshell.log` carries `another rshell owns the command socket and answers commands; this one takes over when it exits` once, and no `failed to open the command socket`. `P` prints `pong` and the first shell's PID, so the first shell kept its socket. `P` stands for `V run -- sh -c 'rshell ping; ss -xlpH | grep "$XDG_RUNTIME_DIR/rshell.sock"'`: `ss` names the process that listens on the socket. Stop the first shell with `V run -- kill <PID>`, wait a second, and run `P`: it prints `pong` and the PID in `second.pid`, and the log carries `rshell now owns the command socket and answers commands`. `V run -- rshell settings` prints `opened`, and `V wait-layer rshell-system-menu` reports the panel of the second shell. `features/notifications.md` has the same step for the two bus names, and one restart proves both.

## Gotchas

- The `opened` reply for Settings comes before the surface maps. Always follow it with `wait-layer`. The reply alone does not prove the panel appeared.
- Settings shares the `rshell-system-menu` namespace with the system menu, sensors, and notification history. Opening any of them closes the others.
- Opening the launcher closes the system menu, and opening Settings closes the launcher. When you check one toggle, start with both closed.
- `rshell` with any argument list other than exactly one of `ping`, `settings`, or `launcher` starts a second shell instead of sending a command. That second shell never takes the socket of the running shell: it tries again every quarter of a second and binds the socket when the running shell exits. It still opens surfaces of its own, so start one only in the Restart step.
- A shell that was killed leaves its socket file behind. The next shell replaces a socket file that nothing listens on at once, without waiting.
- `rshell.sock.lock` beside the socket is the lock a shell holds while it looks at the socket and binds it. The file is empty and stays when the shell exits. Two shells that start at the same moment therefore end with one that owns the socket and one that logs that it waits.
- After the Restart step, `V doctor` fails its rshell checks, because the shell that `launch` recorded is gone. `V cleanup` still stops every shell the run started.
- The socket is `$XDG_RUNTIME_DIR/rshell.sock`. If `XDG_RUNTIME_DIR` is unset, it is `/tmp/rshell-<uid>/rshell.sock`. Running `rshell` outside `V run` would talk to the host's shell, if one is running.

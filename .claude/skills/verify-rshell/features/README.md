# rshell verification map

This directory is the maintained source for verifying rshell's user-facing behavior. Read this index before driving the shell, then follow the matching feature file as the recipe.

## Baseline preconditions

- Launch a fresh run with `.claude/skills/verify-rshell/bin/verify-rshell launch` and export the printed `RSV_RUN`.
- The nested Hyprland has one output, `WAYLAND-1`, at 1280x720 and scale 1, with no animations and no Xwayland. It runs off-screen inside cage.
- rshell's config dir holds only `wallpaper.json`, which sets a static, solid `#1f6f8b` fixture image. `shell.json` is absent, so every shell setting is at its default. In particular the dock is shown, the launcher button on the bar is hidden, and clipboard history and weather are off.
- The private session bus has no activatable services. rshell owns `org.freedesktop.Notifications` and `org.kde.StatusNotifierWatcher` on it. The system bus is blocked.
- `verify-rshell doctor` prints no `FAIL`, and `hyprctl -j layers` lists exactly `rshell.wallpaper` and `rshell-bar`.
- Never drive an instance that this run did not start.
- Opacity and ink figures: since 0.13.7 a surface's tint rises only until the darkest ink reads, and lighter text takes a darker ink where it would not read. The backdrop log line reads `(assumed), glass 62%, frost 63%` over an unknown backdrop and `(wallpaper), glass 52%, frost 54%` over the teal fixture. Six `contrast` steps in `frost-depth.md`, `notifications.md`, and `wallpaper-backdrop.md` still pass `--ink 656769` or another lighter ink, and their ratios were measured before the change. Over a dark or unknown backdrop that text is now `#2E3436`, so pass `--ink 2E3436` there until those steps are measured again.

## Driving conventions

- Start every recipe from the baseline unless its preconditions say otherwise. When a recipe changes state, launch a new run before the next recipe.
- In this map, `V` means `.claude/skills/verify-rshell/bin/verify-rshell`.
- Run every user action through `V`, so that the command, exit code, stdout, and stderr land in `evidence/`: `V run -- <command>` for a program, `V pointer move|click|scroll` for the mouse, and `V key` and `V type` for the keyboard.
- Pointer coordinates are layout pixels, as `hyprctl -j layers` and a full `V shot` report them. The recipes give them for the baseline. When a shot shows a target elsewhere, use the position it shows.
- Inside `V run`, `$RSV_EVIDENCE` is the run's evidence directory and `$XDG_CONFIG_HOME/rshell` is the shell's config directory. Reach them with `V run -- sh -c '...'` in single quotes, so that the run expands them.
- Wait on layer namespaces with `V wait-layer`, never with a fixed sleep.
- Treat every command as literal. Keep quoted names and flags unchanged.
- The CLI recognizes exactly one argument: `ping`, `settings`, or `launcher`. Any other argument list starts a second shell instead of sending a command. Never run `rshell` with other arguments inside a run.

## Proof and skip reporting

- Capture the user action and the resulting state, not only the final screen.
- UI proof is a `V shot <name> --settle <namespace>` screenshot together with its `layers.json`, which shows the surface's namespace and geometry.
- CLI proof is the `.run.txt` file holding the command, stdout, stderr, and exit code.
- Proof of a side effect needs a second, read-only view. Examples: `hyprctl -j layers` after a toggle, a D-Bus reply after a notification, or a copied config file after a save.
- Record the feature ID and the entry point used with every artifact.
- Measure text contrast with `V contrast <shot> X0 Y0 X1 Y1 --min 4.5` on a region drawn tightly around the text. Its `.run.txt` file is the proof.
- The harness cannot hold a button across calls, so a pointer drag has no driver, and it types only printable ASCII. Report an entry point that needs more as unreachable, and give the attempted path and the missing driver.
- A sub-feature marked `No recipe yet` has a driver but no recorded steps. Drive it, record the coordinates and the end state in its feature file, and only then report it verified.
- Do not report a skipped entry point as verified through a different path.
- `V doctor` ends with the number of ERROR lines in `logs/rshell.log`. Opening and closing panels, the launcher, tooltips, and the OSD pill leaves it at 0. Report a higher count with the lines.

## Feature entry contract

Each feature file starts with an H1 title and one paragraph describing the user-visible behavior. It then uses exactly four H2 sections in this order.

1. `Sub-features` lists short IDs with one line for each behavior.
2. `How to get to it (user POV)` lists every user entry point.
3. `Driving it with verify-rshell` starts with `Preconditions:` and uses labeled bullets that pair each user action with an exact command and observable result.
4. `Gotchas` lists traps that can waste or invalidate a verification run.

Keep implementation details out of the map. Name only user paths, stable handles, required state, commands, and observable proof.

## Features

- [Command socket CLI](./command-socket.md) covers `rshell ping`, `rshell settings`, and `rshell launcher` against a running shell, the failure when no shell is running, and the socket's hand-over to a shell that started while the old one still ran.
- [Top bar and wallpaper on outputs](./bar-and-outputs.md) covers the bar surface, the wallpaper surface on every output, and output hotplug.
- [Wallpaper backdrop](./wallpaper-backdrop.md) covers how opaque the bar and a panel are drawn over a dark, a mid-tone, and a pale wallpaper, with a window under them, and with xray blur.
- [Frost depth](./frost-depth.md) covers the shadow, the rims, and the nub of the system menu, the launcher, and the notification toast, the room each surface keeps for its shadow, a click in that room, and the shadow of a launcher opened from the dock.
- [Launcher](./launcher.md) covers opening and closing the application launcher, typing a query, moving the selection, Tab through the rows with the focus ring, Escape, the return of keyboard focus, pinning, and an entry whose `TryExec` program is not installed.
- [Settings panel](./settings-panel.md) covers opening and closing Settings, switching pages, changing a control, flipping a toggle with the pointer and with the keyboard, the focus ring on a row, a text field, and an Apply button, the Night Light sentence, Apply with its saved file, a slideshow from a typed folder and from one that does not exist, and Browse with and without a desktop portal.
- [Clipboard history](./clipboard-history.md) covers turning the history on, its page in the system menu and its panel under the bar, Tab through the entries and the `Clear history` button with the focus ring, copying an entry, and clearing the list.
- [Default Apps](./default-apps.md) covers the Settings page that lists and changes the default application for PDF files, web links, email links, folders, and plain text.
- [Notifications](./notifications.md) covers an application posting a notification, the toast, server identity, and closing it.
- [Colour emoji](./emoji.md) covers the emoji in the focused window's title on the bar and in a notification's semibold summary and regular body, drawn in colour, with the pixels that show it.
- [OSD pill](./osd.md) covers the feedback pill under the bar for a failed action and for a successful one, its text contrast, and the bar staying unchanged around it.
- [Tooltips and dock](./tooltips-and-dock.md) covers the dark frost tooltip of a bar control and of a dock tile, how it closes when a surface opens, the dock's utility glass, and the dock revealed from the screen edge: that it stays under the pointer and hides after the pointer leaves.
- [Workspace drag](./workspace-drag.md) covers the workspace pane that opens while a window is dragged, the preview over a workspace card, and the drop.
- [Tray](./tray.md) covers tray applications registering with the watcher, their icons on the bar, a stalled application, and removal.
- [Lost display](./lost-display.md) covers rshell writing the line that names the loss and exiting with status 1 when the compositor exits or ends its connection, the few lines an open popup's helpers add, the events that must not end it, and the test suite staying off the display it runs beside.

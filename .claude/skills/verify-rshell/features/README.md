# rshell verification map

This directory is the maintained source for verifying rshell's user-facing behavior. Read this index before driving the shell, then follow the matching feature file as the recipe.

## Baseline preconditions

- Launch a fresh run with `.claude/skills/verify-rshell/bin/verify-rshell launch` and export the printed `RSV_RUN`.
- The nested Hyprland has one output, `WAYLAND-1`, at 1280x720 and scale 1, with no animations and no Xwayland. It runs off-screen inside cage.
- rshell's config dir holds only `wallpaper.json`, which sets a static, solid `#1f6f8b` fixture image. `shell.json` is absent, so every shell setting is at its default. In particular the dock is shown, the launcher button on the bar is hidden, and clipboard history and weather are off.
- The private session bus has no activatable services. rshell owns `org.freedesktop.Notifications` and `org.kde.StatusNotifierWatcher` on it. The system bus is blocked.
- `verify-rshell doctor` prints no `FAIL`, and `hyprctl -j layers` lists exactly `rshell.wallpaper` and `rshell-bar`.
- Never drive an instance that this run did not start.

## Driving conventions

- Start every recipe from the baseline unless its preconditions say otherwise. When a recipe changes state, launch a new run before the next recipe.
- In this map, `V` means `.claude/skills/verify-rshell/bin/verify-rshell`.
- Run every user action through `V run -- <command>`, so that the command, exit code, stdout, and stderr land in `evidence/`.
- Wait on layer namespaces with `V wait-layer`, never with a fixed sleep.
- Treat every command as literal. Keep quoted names and flags unchanged.
- The CLI recognizes exactly one argument: `ping`, `settings`, or `launcher`. Any other argument list starts a second shell instead of sending a command. Never run `rshell` with other arguments inside a run.

## Proof and skip reporting

- Capture the user action and the resulting state, not only the final screen.
- UI proof is a `V shot <name> --settle <namespace>` screenshot together with its `layers.json`, which shows the surface's namespace and geometry.
- CLI proof is the `.run.txt` file holding the command, stdout, stderr, and exit code.
- Proof of a side effect needs a second, read-only view. Examples: `hyprctl -j layers` after a toggle, a D-Bus reply after a notification, or a copied config file after a save.
- Record the feature ID and the entry point used with every artifact.
- This harness cannot click or type. Report a pointer or keyboard entry point as unreachable, and give the attempted path and the missing driver.
- Do not report a skipped entry point as verified through a different path.

## Feature entry contract

Each feature file starts with an H1 title and one paragraph describing the user-visible behavior. It then uses exactly four H2 sections in this order.

1. `Sub-features` lists short IDs with one line for each behavior.
2. `How to get to it (user POV)` lists every user entry point.
3. `Driving it with verify-rshell` starts with `Preconditions:` and uses labeled bullets that pair each user action with an exact command and observable result.
4. `Gotchas` lists traps that can waste or invalidate a verification run.

Keep implementation details out of the map. Name only user paths, stable handles, required state, commands, and observable proof.

## Features

- [Command socket CLI](./command-socket.md) covers `rshell ping`, `rshell settings`, and `rshell launcher` against a running shell, and the failure when no shell is running.
- [Top bar and wallpaper on outputs](./bar-and-outputs.md) covers the bar surface, the wallpaper surface on every output, and output hotplug.
- [Launcher](./launcher.md) covers opening and closing the application launcher, and records search and app launch as unreachable for now.
- [Settings panel](./settings-panel.md) covers opening and closing Settings, and records page navigation and Apply as unreachable for now.
- [Default Apps](./default-apps.md) covers the Settings page that lists and changes the default application for PDF files, web links, email links, folders, and plain text.
- [Notifications](./notifications.md) covers an application posting a notification, the toast, server identity, and closing it.

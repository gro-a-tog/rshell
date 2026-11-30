# Default Apps

The Default Apps page of Settings lists the application that opens PDF files, web links, email links, folders, and plain text. A user opens a row, picks another application, and expects the row to show it and the desktop to use it from then on. rshell reads and changes the defaults with `gio mime`, which keeps them in the user's `mimeapps.list`.

## Sub-features

- `default-apps-list` shows the five categories with the default in effect, or `No default`.
- `default-apps-choices` lists the registered applications under a row, with the default in bold and marked `Default`.
- `default-apps-change` makes another application the default, shows it in the row, and writes it to `mimeapps.list`.
- `default-apps-unavailable` shows `Unavailable` and a reason on every row when `gio` cannot run.

## How to get to it (user POV)

- Open Settings with `rshell settings` or from the system menu, then click the `Default Apps` tab.
- Click a row to list its applications. Click it again to hide them.
- Click an application to make it the default.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- `gio` and `update-desktop-database` are installed on the host.
- The run has no `mimeapps.list` yet: `V run -- sh -c 'ls "$XDG_CONFIG_HOME"'` prints only `hypr` and `rshell`.

- **Register two viewers.** Run `V run -- sh -c 'mkdir -p "$XDG_DATA_HOME/applications" && for app in old new; do printf "[Desktop Entry]\nType=Application\nName=RSV %s PDF viewer\nExec=true %%f\nMimeType=application/pdf;\n" "$app" > "$XDG_DATA_HOME/applications/rsv-$app-viewer.desktop"; done; update-desktop-database "$XDG_DATA_HOME/applications"'`. Exit code `0`.
- **Default before.** Run `V run -- env LC_ALL=C gio mime application/pdf`. The first line names `rsv-new-viewer.desktop` as the default, and the registered applications start with `rsv-new-viewer.desktop` and `rsv-old-viewer.desktop`.
- **Open Settings.** Run `V run -- rshell settings`, then `V wait-layer rshell-system-menu`. Stdout `opened`, and 1 layer surface.
- **Open the page.** Click the `Default Apps` tab. Run `V pointer click 1193 120`, then `V pointer move 640 600` and `V shot default-apps-page --settle rshell-system-menu`. The screenshot shows the heading `Default Apps` and five rows: `PDF viewer` with the new fixture viewer, `Web browser`, `Email links`, `File manager`, and `Plain text editor`. A row with no registered application reads `No default` and is dimmed.
- **List the choices.** Click the `PDF viewer` row. Run `V pointer click 1075 216`, then `V pointer move 640 600` and `V shot default-apps-pdf-choices --settle rshell-system-menu`. Under the row, the new viewer is the selected choice, in a white box with a blue border and bold blue text, with `Default` at its right edge. The old viewer follows it.
- **Change the default.** Click the old viewer. Run `V pointer click 1080 288`, then `V pointer move 640 600` and `V shot default-apps-pdf-changed --settle rshell-system-menu`. The choices are gone and the `PDF viewer` row names the old viewer.
- **Saved.** Run `V run -- sh -c 'cp "$XDG_CONFIG_HOME/mimeapps.list" "$RSV_EVIDENCE/run-mimeapps.list" && cat "$RSV_EVIDENCE/run-mimeapps.list"'`. Stdout holds `application/pdf=rsv-old-viewer.desktop` under `[Default Applications]`. Then `V run -- env LC_ALL=C gio mime application/pdf` names `rsv-old-viewer.desktop` as the default.
- **Proof.** The end state is `default-apps-pdf-changed.png` naming the old viewer, with `run-mimeapps.list` holding `application/pdf=rsv-old-viewer.desktop`. Keep those two, `default-apps-page.png`, `default-apps-pdf-choices.png`, and the `gio` and `pointer` `.run.txt` files.

## Gotchas

- A fixture viewer shows by its name, such as `RSV old PDF viewer`, once rshell's application catalog has rescanned. Before that it shows by its id, `rsv-old-viewer.desktop`. Either one identifies the viewer.
- GIO finds a desktop file in the run's data directory only after `update-desktop-database` writes `mimeinfo.cache` there. Without it the fixture viewers are missing from the list.
- The host's own applications also appear under each row, because GIO reads the system data directories. Their order and the other four rows depend on the host.
- Everything `gio` writes lands in the run's `XDG_CONFIG_HOME`. Compare a checksum of the host's `~/.config/mimeapps.list` before and after when you need to show that it did not change.
- The coordinates hold for the baseline: one 1280x720 output at scale 1 and default settings. When a shot shows a control somewhere else, read its new position off the shot.
- The cursor is drawn in screenshots, and a hovered control changes style. Park the cursor on the wallpaper with `V pointer move 640 600` before a shot.
- `default-apps-unavailable` has no driver here: the page needs `gio` off the shell's `PATH`, and the run starts rshell with the host's `PATH`. The offline scenario tests cover it.

# Launcher

The launcher is a centered, frosted panel that lists the installed XDG applications with icons, a `Search applications` field, and the hint row `Enter launch · Right-click pin · Escape close`. A user opens it, finds an app by name, and launches it, or closes it again without launching anything.

## Sub-features

- `launcher-open` maps the launcher panel over a dimmed backdrop, with the first application highlighted.
- `launcher-close` removes the panel, the backdrop, and the blur behind it.
- `launcher-catalog` lists entries from the XDG data dirs, sorted by name, with their icons.
- `launcher-letter-tile` shows the first letter of the name on a tile for an entry that has no icon, or whose icon file cannot be drawn.
- `launcher-search` narrows and ranks the list as the user types.
- `launcher-select` moves the highlighted row with the arrow keys.
- `launcher-escape` closes the panel with Escape and gives keyboard focus back to the window that had it.
- `launcher-pin` pins an application to the dock with a right-click.
- `launcher-launch` starts the selected application with Enter or a click. No recipe yet.

## How to get to it (user POV)

- Run `rshell launcher`, usually from a compositor keybinding. It toggles the panel.
- Click the launcher button on the bar. The button is hidden by default and appears when Shell settings enable `show_launcher`.
- Type to search, press Down and Up to move the selection, and press Enter to launch.
- Right-click a row to pin it to the dock.
- Press Escape inside the panel to close it.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- `V run -- hyprctl -j layers` lists only `rshell.wallpaper` and `rshell-bar`.

- **Open.** Toggle the launcher from the CLI. Run `V run -- rshell launcher`. Exit code `0` and stdout `opened`.
- **Surface mapped.** Run `V wait-layer rshell-launcher`. It reports 1 layer surface. `hyprctl -j layers` lists `rshell-launcher` and `rshell-popup-blur`, both 584x504 at 348,120 on the 1280x720 output, and `rshell-popup-backdrop` over the full output. The panel itself is 520x440 at 380,140. The rest of the surface is the room for its shadow.
- **Catalog visible.** Run `V shot launcher-open --settle rshell-launcher`. The screenshot shows the `Search applications` field, a list of installed applications with the first row highlighted, and the hint row `Enter launch · Right-click pin · Escape close`.
- **Close.** Toggle again. Run `V run -- rshell launcher`. Exit code `0` and stdout `closed`.
- **Surface gone.** Run `V wait-layer rshell-launcher --absent` and `V wait-layer rshell-popup-backdrop --absent`. Both report 0 layer surfaces.
- **Proof.** Run `V shot launcher-closed`. Its `layers.json` lists only `rshell.wallpaper` and `rshell-bar`. Keep `launcher-open.png`, `launcher-open.layers.json`, `launcher-closed.layers.json`, and the two `rshell-launcher` `.run.txt` files.

The keyboard journey starts again from the baseline, with a terminal that records what reaches it:

- **Focused window.** Run `V run -- sh -c 'foot sh -c "cat >\"$RSV_EVIDENCE/focus.txt\"" >/dev/null 2>&1 &'`, then poll `V run -- hyprctl -j clients` until it lists one `foot` client. Everything typed into that window lands in `focus.txt`.
- **Open over it.** Run `V run -- rshell launcher`, `V wait-layer rshell-launcher`, and `V shot launcher-open --settle rshell-launcher`.
- **Type a query.** Run `V type "te"`. It prints `typed 2 characters`. Then `V shot launcher-query --settle rshell-launcher` shows `te` in the search field and a list that holds only matching applications, with the first row highlighted. `launcher-query.png` differs from `launcher-open.png` in the list.
- **No match.** A query that matches nothing, such as `V type "zzqx"` on an empty field, shows `No matching application` in place of the list. Use it when the proof must not depend on the installed applications.
- **Move the selection.** Run `V key Down` twice, then `V shot launcher-selected --settle rshell-launcher`. The highlight is on the third row, at y 297. Rows are 36 pixels apart, starting at y 225.
- **Escape closes it.** Run `V key Escape`. Then `V wait-layer rshell-launcher --absent` and `V wait-layer rshell-popup-backdrop --absent` both report 0 layer surfaces, and `V shot launcher-escaped` lists only `rshell.wallpaper` and `rshell-bar` in its `layers.json`.
- **Focus returns.** Run `V type "back"`, `V key Return`, and `V key ctrl+d`. The terminal exits, and `focus.txt` in the evidence directory holds exactly `back`. The query `te` is not in it, so the launcher had the keyboard while it was open, and the window has it again.
- **Pin.** Open the launcher, type a query, and run `V pointer click 640 225 right` on the first row. Then `V run -- sh -c 'jq -c .shell.dock_pins "$XDG_CONFIG_HOME/rshell/shell.json"'` prints a one-entry list holding that row's desktop ID, such as `["libreoffice25.8-writer"]`.
- **Proof.** The end state that proves search, selection, and Escape together is `focus.txt` holding only `back`, with `launcher-query.png`, `launcher-selected.png`, and `launcher-escaped.layers.json`. Keep those and the `type`, `key`, and `pointer` `.run.txt` files.
- **Letter tile.** Give the catalog three entries of its own and wait 12 seconds, because the catalog is read again every 10 seconds. Run `V run -- sh -c 'mkdir -p "$XDG_DATA_HOME/applications" && printf "not an image\n" >"$XDG_DATA_HOME/broken.png" && printf "[Desktop Entry]\nType=Application\nName=Zz Broken Icon\nExec=true\nIcon=%s\n" "$XDG_DATA_HOME/broken.png" >"$XDG_DATA_HOME/applications/zz-broken-icon.desktop" && printf "[Desktop Entry]\nType=Application\nName=Zz Xpm Icon\nExec=true\nIcon=/usr/share/pixmaps/missing.xpm\n" >"$XDG_DATA_HOME/applications/zz-xpm-icon.desktop" && printf "[Desktop Entry]\nType=Application\nName=Zz No Icon\nExec=true\n" >"$XDG_DATA_HOME/applications/zz-no-icon.desktop"'`. Open the launcher, run `V type "zz "`, and run `V shot launcher-letter-tile --settle rshell-launcher`. The three rows `Zz Broken Icon`, `Zz No Icon`, and `Zz Xpm Icon` each start with a white tile holding `Z`. None has an empty slot.
- **Launch.** No recipe yet. Enter or a click on a row starts a real application from the host's catalog inside the nested session. Drive it with `V key Return` or `V pointer click`, prove it with the new client in `V run -- hyprctl -j clients`, and add the steps here.

## Gotchas

- The panel animates in. A shot taken without `--settle rshell-launcher` can catch it partly drawn.
- The catalog comes from the host's XDG data dirs, such as `/usr/share/applications`, because the run only isolates `XDG_DATA_HOME`. Its contents differ between machines. Assert the panel's structure, not specific application names.
- Opening the launcher closes Settings and the system menu.
- The search field has keyboard focus as soon as the panel opens. No click is needed before `V type`.
- `V type` takes printable ASCII only. Edit the field with `V key BackSpace`.
- The cursor is drawn in screenshots, and a hovered row changes style. Park it with `V pointer move 640 650` before a shot of the list.
- Launching an application from a run would start it inside the nested session. Cleanup stops it, because it inherits the run marker.

# Launcher

The launcher is a centered, frosted panel that lists the installed XDG applications with icons, a `Search applications` field, and the hint row `Enter launch · Right-click pin · Escape close`. A user opens it, finds an app by name, and launches it, or closes it again without launching anything.

## Sub-features

- `launcher-open` maps the launcher panel over a dimmed backdrop, with the first application highlighted.
- `launcher-close` removes the panel, the backdrop, and the blur behind it.
- `launcher-catalog` lists entries from the XDG data dirs, sorted by name, with their icons.
- `launcher-search` narrows and ranks the list as the user types. Unreachable with this harness.
- `launcher-launch` starts the selected application with Enter or a click. Unreachable with this harness.
- `launcher-pin` pins an application to the dock with a right-click. Unreachable with this harness.

## How to get to it (user POV)

- Run `rshell launcher`, usually from a compositor keybinding. It toggles the panel.
- Click the launcher button on the bar. The button is hidden by default and appears when Shell settings enable `show_launcher`.
- Press Escape inside the panel to close it.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- `V run -- hyprctl -j layers` lists only `rshell.wallpaper` and `rshell-bar`.

- **Open.** Toggle the launcher from the CLI. Run `V run -- rshell launcher`. Exit code `0` and stdout `opened`.
- **Surface mapped.** Run `V wait-layer rshell-launcher`. It reports 1 layer surface. `hyprctl -j layers` now also lists `rshell-popup-backdrop` (full output) and `rshell-popup-blur` (520x440 at 380,140 on the 1280x720 output).
- **Catalog visible.** Run `V shot launcher-open --settle rshell-launcher`. The screenshot shows the `Search applications` field, a list of installed applications with the first row highlighted, and the hint row `Enter launch · Right-click pin · Escape close`.
- **Close.** Toggle again. Run `V run -- rshell launcher`. Exit code `0` and stdout `closed`.
- **Surface gone.** Run `V wait-layer rshell-launcher --absent` and `V wait-layer rshell-popup-backdrop --absent`. Both report 0 layer surfaces.
- **Proof.** Run `V shot launcher-closed`. Its `layers.json` lists only `rshell.wallpaper` and `rshell-bar`. Keep `launcher-open.png`, `launcher-open.layers.json`, `launcher-closed.layers.json`, and the two `rshell-launcher` `.run.txt` files.
- **Search, launch, and pin.** Report these as unreachable. Typing into the search field, pressing Enter or Escape, and clicking need a virtual keyboard or pointer, and the harness has neither.

## Gotchas

- The launcher's own layer surface reports a larger geometry than the visible panel (1280x684 at 380,140). Use `rshell-popup-blur` for the panel's visible bounds.
- The panel animates in. A shot taken without `--settle rshell-launcher` can catch it partly drawn.
- The catalog comes from the host's XDG data dirs, such as `/usr/share/applications`, because the run only isolates `XDG_DATA_HOME`. Its contents differ between machines. Assert the panel's structure, not specific application names.
- Opening the launcher closes Settings and the system menu.
- Launching an application from a run would start it inside the nested session. Cleanup stops it, because it inherits the run marker.

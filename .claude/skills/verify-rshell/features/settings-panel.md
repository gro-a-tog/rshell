# Settings panel

Settings is a frosted panel under the right side of the bar, with Wallpaper, Appearance, Shell, and Default Apps pages. A user opens it, changes wallpaper, appearance, and shell options, applies them, and expects the change to take effect at once and to persist in `~/.config/rshell/`.

## Sub-features

- `settings-open` maps the panel on the Wallpaper page, showing the current wallpaper configuration.
- `settings-close` removes the panel.
- `settings-pages` switches between Wallpaper, Appearance, Shell, and Default Apps.
- `settings-control` changes an option on a page without applying it.
- `settings-apply` validates a change, applies it, and saves `wallpaper.json` or `shell.json` atomically.

## How to get to it (user POV)

- Run `rshell settings`, usually from a compositor keybinding. It toggles the panel.
- Open the system menu from the bar's status area, then choose `Settings`.
- Click a tab to switch page, click a control to change it, and click the page's Apply button to apply and save.
- Close it with the panel's close button or by running `rshell settings` again.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- `V run -- hyprctl -j layers` lists no `rshell-system-menu`.
- No `shell.json` exists: `V run -- sh -c 'ls "$XDG_CONFIG_HOME/rshell"'` prints only `wallpaper.json`.

- **Open.** Run `V run -- rshell settings`. Exit code `0` and stdout `opened`.
- **Surface mapped.** Run `V wait-layer rshell-system-menu`. It reports 1 layer surface, 428x464 at 852,24 on the 1280x720 output, next to an `rshell-popup-backdrop` and an `rshell-popup-blur`. The panel itself is 384x400 at 884,44. The rest of the surface is the room for its shadow.
- **Current configuration shown.** Run `V shot settings-open --settle rshell-system-menu`. The screenshot shows the title `Settings`, the `Wallpaper`, `Appearance`, `Shell`, and `Default Apps` tabs with Wallpaper selected, `Fit` set to `Fill`, the `Static path` field holding the run's fixture path (`.../scratch/fixtures/wallpaper.png`), an `Apply Static` button, and the status `Ready`.
- **Switch page.** Click the `Shell` tab. Run `V pointer click 1094 115`. It prints `clicked left at 1094,115` and `cursor at 1094,115`. The `Wallpaper` tab is at 937,115, `Appearance` at 1022,115, and `Default Apps` at 1168,115.
- **Page changed.** Run `V pointer move 640 600`, then `V shot settings-shell --settle rshell-system-menu`. The screenshot shows the `Shell` tab selected, the heading `Shell`, the `24-hour` and `12-hour` buttons with `24-hour` selected, and the `Bar output` field. The Wallpaper page's `Fit:` row is gone.
- **Change a control.** Click `12-hour`. Run `V pointer click 998 188`, then `V shot settings-12-hour --settle rshell-system-menu`. `12-hour` is now the selected button. The bar clock still reads 24-hour time, such as `00:21`, because nothing is applied yet.
- **Reach Apply.** Scroll the page to its end. Run `V pointer scroll 1076 300 20`. The page stops at the bottom, where `Apply Shell` sits at 942,381.
- **Apply.** Run `V pointer click 942 381`, then `V pointer move 640 600` and `V shot settings-applied --settle rshell-system-menu`. The panel's status line reads `Applied` in place of `Ready`, and the bar clock now reads 12-hour time, such as `12:30 AM`.
- **Saved.** Run `V run -- sh -c 'cp "$XDG_CONFIG_HOME/rshell/shell.json" "$RSV_EVIDENCE/shell-after-apply.json" && jq -r .shell.clock_format "$RSV_EVIDENCE/shell-after-apply.json"'`. Stdout `twelvehour`. Before Apply the file did not exist.
- **Close.** Run `V run -- rshell settings`. Exit code `0` and stdout `closed`. Then `V wait-layer rshell-system-menu --absent` reports 0 layer surfaces.
- **Proof.** The end state that proves pages, control, and Apply together is `settings-applied.png` showing a 12-hour bar clock, with `shell-after-apply.json` holding `"clock_format": "twelvehour"`. Keep those two, `settings-open.png`, `settings-shell.png`, `settings-12-hour.png`, their `layers.json` files, and the `rshell-settings` and `pointer` `.run.txt` files.

## Gotchas

- The `opened` reply arrives before the surface maps, and the panel animates in. Without `--settle`, the first shot often shows an empty rounded card.
- The coordinates hold for the baseline: one 1280x720 output at scale 1 and default settings. When a shot shows a control somewhere else, read its new position off the shot.
- The cursor is drawn in screenshots and a hovered button changes style. Park the cursor on the wallpaper with `V pointer move 640 600` before a shot.
- The bar clock ticks, so `--settle rshell-bar` never settles. Settle on `rshell-system-menu` and read the clock from the same full-output shot.
- A click outside the panel lands on `rshell-popup-backdrop` and closes Settings.
- Settings, the system menu, sensors, and notification history share the `rshell-system-menu` namespace. The screenshot, not the namespace, tells them apart.
- Opening Settings closes the launcher, the clipboard history, and any notification toast.
- The bar's system-menu button and the controls behind it (Wi-Fi, Bluetooth, power profile, Keep Awake, brightness) act on the real machine through the system bus and sysfs. The run blocks the system bus, so those rows read as unavailable. Never unblock it to exercise them.

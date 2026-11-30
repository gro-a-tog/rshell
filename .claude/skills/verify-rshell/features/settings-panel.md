# Settings panel

Settings is a frosted panel under the right side of the bar, with Wallpaper, Appearance, Shell, and Default Apps pages. A user opens it, changes wallpaper, appearance, and shell options, applies them, and expects the change to take effect at once and to persist in `~/.config/rshell/`.

## Sub-features

- `settings-open` maps the panel on the Wallpaper page, showing the current wallpaper configuration.
- `settings-close` removes the panel.
- `settings-pages` switches between Wallpaper, Appearance, Shell, and Default Apps.
- `settings-control` changes an option on a page without applying it: a segment of a segmented control, or a toggle.
- `settings-keyboard` moves between the controls with Tab and Shift+Tab, shows the focus ring on the control that has the keyboard, and flips a toggle or chooses a segment with Space or Enter.
- `settings-focus-scroll` scrolls the page to the control that Tab or Shift+Tab reaches when it is not fully visible.
- `settings-focus-shapes` draws focus by the kind of control: one ring on a row or tab, a blue border with a ring on a text field, and two rings on a page's Apply button.
- `settings-night-light` shows a sentence under the Night Light row when Night Light cannot run, and never the raw error.
- `settings-apply` validates a change, applies it, and saves `wallpaper.json` or `shell.json` atomically.

## How to get to it (user POV)

- Run `rshell settings`, usually from a compositor keybinding. It toggles the panel.
- Open the system menu from the bar's status area, then choose `Settings`.
- Click a tab to switch page, click a control to change it, and click the page's Apply button to apply and save.
- Press Tab or Shift+Tab to move between the controls, and Space or Enter to activate the one with the focus ring.
- Close it with the panel's close button or by running `rshell settings` again.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- `V run -- hyprctl -j layers` lists no `rshell-system-menu`.
- No `shell.json` exists: `V run -- sh -c 'ls "$XDG_CONFIG_HOME/rshell"'` prints only `wallpaper.json`.

- **Open.** Run `V run -- rshell settings`. Exit code `0` and stdout `opened`.
- **Surface mapped.** Run `V wait-layer rshell-system-menu`. It reports 1 layer surface, 428x464 at 852,24 on the 1280x720 output, next to an `rshell-popup-backdrop` and an `rshell-popup-blur`. The panel itself is 384x400 at 884,44. The rest of the surface is the room for its shadow.
- **Current configuration shown.** Run `V shot settings-open --settle rshell-system-menu`. The screenshot shows the title `Settings`, the `Wallpaper`, `Appearance`, `Shell`, and `Default Apps` tabs, the `Fit` segmented control with `Fill` chosen, the `Shuffle slideshow` toggle switched off, the `Static path` field holding the run's fixture path (`.../scratch/fixtures/wallpaper.png`), an `Apply Static` button, and the status `Ready`. The `Wallpaper` tab is the selected one: a white box with a blue border and bold blue text. `Fill` is the chosen segment: a pale blue pill with bold blue text.
- **Switch page.** Click the `Shell` tab. Run `V pointer click 1115 120`. It prints `clicked left at 1115,120` and `cursor at 1115,120`. The `Wallpaper` tab is at 945,120, `Appearance` at 1038,120, and `Default Apps` at 1193,120.
- **Page changed.** Run `V pointer move 640 600`, then `V shot settings-shell --settle rshell-system-menu`. The screenshot shows the `Shell` tab selected, the heading `Shell`, the `24-hour` and `12-hour` segments with `24-hour` chosen, and the `Bar output` field. The Wallpaper page's `Fit:` row is gone.
- **Change a control.** Click `12-hour`. Run `V pointer click 1018 195`, then `V shot settings-12-hour --settle rshell-system-menu`. `12-hour` is now the chosen segment. The bar clock still reads 24-hour time, such as `00:21`, because nothing is applied yet.
- **Reach Apply.** Scroll the page to its end. Run `V pointer scroll 1076 300 20`. The page stops at the bottom, where `Apply Shell` sits at 948,375.
- **Apply.** Run `V pointer click 948 375`, then `V pointer move 640 600` and `V shot settings-applied --settle rshell-system-menu`. The panel's status line reads `Applied` in place of `Ready`, and the bar clock now reads 12-hour time, such as `12:30 AM`.
- **Saved.** Run `V run -- sh -c 'cp "$XDG_CONFIG_HOME/rshell/shell.json" "$RSV_EVIDENCE/shell-after-apply.json" && jq -r .shell.clock_format "$RSV_EVIDENCE/shell-after-apply.json"'`. Stdout `twelvehour`. Before Apply the file did not exist.
- **Flip a toggle with the pointer.** Click the `Appearance` tab with `V pointer click 1038 120`. The page lists five toggles, all off: grey pill tracks with the knob on the left, at x 1218 and y 193, 233, 273, 313, and 353. Click `Reduced motion` with `V pointer click 1218 313`, then run `V pointer move 640 600` and `V shot toggle-pointer --settle rshell-system-menu`. Its track is now blue with the knob on the right.
- **Flip a toggle with the keyboard.** Run `V key Tab`, then `V shot toggle-focus --settle rshell-system-menu`. A blue ring with a gap surrounds the next row, `Use wallpaper accent`, and the `Appearance` tab keeps its white selection box, so the selected tab and the focused control look different. Run `V key space` and take a shot: the toggle is on. Run `V key Return` and take a shot: it is off again.
- **Focus on a text field and on Apply.** In a fresh Settings, on the Wallpaper page, run `V key Tab` twelve times, then `V shot settings-field-focus --settle rshell-system-menu`. The `Static path` field, a white rounded box, has a blue border and a wider, paler blue ring at its edge. Run `V key Tab` once more and take `V shot settings-primary-focus --settle rshell-system-menu`. `Apply Static`, at 950,375, has two rings around it: a blue one that stands off the pill, and a paler one outside that. Both are whole at the page's left edge.
- **Tab past the fold.** From `Apply Static` run `V key Tab` and take `V shot scroll-stop-14 --settle rshell-system-menu`. The page has scrolled: `Slideshow folder` and its field, which has the blue border and ring, sit at the bottom of the visible part. Run `V key Tab` three more times and take `V shot scroll-apply-slideshow --settle rshell-system-menu`: `Apply Slideshow`, the page's last control, is at 964,374 with both rings whole. Run `V key shift+Tab` ten times and take a shot: the page has scrolled back, and `Fill` has the ring at the top of the visible part.
- **Night Light cannot run.** Click the `Shell` tab, run `V pointer scroll 1076 300 20`, park the cursor, and take `V shot settings-night-light --settle rshell-system-menu`. The `Night Light` row is dimmed and reads `Unavailable`, and the line under its description reads `Night Light needs Gammastep installed as a systemd user service`. The run has no `systemctl` to answer, so `logs/rshell.log` holds `Read Night Light status failed: No such file or directory (os error 2)`, and the panel shows none of that text.
- **Labels read.** Run `V contrast toggle-focus 914 186 1050 201 --min 4.5` for a toggle's label (10.74:1) and `V contrast toggle-focus 1000 113 1077 128 --min 4.5` for the selected tab's label (6.07:1). On `settings-open`, `V contrast settings-open 921 186 941 201 --min 4.5` measures the chosen segment's label (4.76:1).
- **Close.** Run `V run -- rshell settings`. Exit code `0` and stdout `closed`. Then `V wait-layer rshell-system-menu --absent` reports 0 layer surfaces.
- **Proof.** The end state that proves pages, control, and Apply together is `settings-applied.png` showing a 12-hour bar clock, with `shell-after-apply.json` holding `"clock_format": "twelvehour"`. Keep those two, `settings-open.png`, `settings-shell.png`, `settings-12-hour.png`, their `layers.json` files, and the `rshell-settings` and `pointer` `.run.txt` files. The toggle and keyboard proof is `toggle-pointer.png`, `toggle-focus.png`, the two shots after Space and Return, and the `key` and `contrast` `.run.txt` files.

## Gotchas

- The `opened` reply arrives before the surface maps, and the panel animates in. Without `--settle`, the first shot often shows an empty rounded card.
- The coordinates hold for the baseline: one 1280x720 output at scale 1 and default settings. When a shot shows a control somewhere else, read its new position off the shot.
- The cursor is drawn in screenshots and a hovered button changes style. Park the cursor on the wallpaper with `V pointer move 640 600` before a shot.
- The bar clock ticks, so `--settle rshell-bar` never settles. Settle on `rshell-system-menu` and read the clock from the same full-output shot.
- A click outside the panel lands on `rshell-popup-backdrop` and closes Settings.
- The focus ring shows only after a key press. A click moves the keyboard to the control it lands on without drawing the ring, and the next `V key Tab` draws it on the following control.
- Tab stops on the two buttons in the menu's title bar first, then on the tabs, then on the page's controls. A text field is one stop.
- The Night Light sentence needs a host without a `gammastep.service` user unit, or without `systemctl`. On a host that has both, the row reads `Off` and no sentence shows.
- Tab follows the order on the page and scrolls a control that is not fully visible into view, by the least that shows it and its ring. A label above the control can stay hidden.
- Opened from the system menu's gear, the panel sits 4 pixels lower than when `rshell settings` opens it, so add 4 to each y.
- Settings, the system menu, sensors, and notification history share the `rshell-system-menu` namespace. The screenshot, not the namespace, tells them apart.
- Opening Settings closes the launcher, the clipboard history, and any notification toast.
- The bar's system-menu button and the controls behind it (Wi-Fi, Bluetooth, power profile, Keep Awake, brightness) act on the real machine through the system bus and sysfs. The run blocks the system bus, so those rows read as unavailable. Never unblock it to exercise them.

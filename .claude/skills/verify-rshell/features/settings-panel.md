# Settings panel

Settings is a frosted panel under the right side of the bar, with Wallpaper, Appearance, Shell, and Default Apps pages. A user opens it, changes wallpaper, appearance, and shell options, applies them, and expects the change to take effect at once and to persist in `~/.config/rshell/`.

## Sub-features

- `settings-open` maps the panel on the Wallpaper page, showing the current wallpaper configuration.
- `settings-close` removes the panel.
- `settings-pages` switches between Wallpaper, Appearance, and Shell. Unreachable with this harness.
- `settings-apply` validates a change, applies it, and saves `wallpaper.json` or `shell.json` atomically. Unreachable with this harness.

## How to get to it (user POV)

- Run `rshell settings`, usually from a compositor keybinding. It toggles the panel.
- Open the system menu from the bar's status area, then choose `Settings`.
- Close it with the panel's close button or by running `rshell settings` again.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- `V run -- hyprctl -j layers` lists no `rshell-system-menu`.

- **Open.** Run `V run -- rshell settings`. Exit code `0` and stdout `opened`.
- **Surface mapped.** Run `V wait-layer rshell-system-menu`. It reports 1 layer surface, 384x400 at 884,44 on the 1280x720 output, next to an `rshell-popup-backdrop`.
- **Current configuration shown.** Run `V shot settings-open --settle rshell-system-menu`. The screenshot shows the title `Settings`, the `Wallpaper`, `Appearance`, `Shell`, and `Default Apps` tabs with Wallpaper selected, `Fit` set to `Fill`, the `Static path` field holding the run's fixture path (`.../scratch/fixtures/wallpaper.png`), an `Apply Static` button, and the status `Ready`.
- **Close.** Run `V run -- rshell settings`. Exit code `0` and stdout `closed`. Then `V wait-layer rshell-system-menu --absent` reports 0 layer surfaces.
- **Proof.** Keep `settings-open.png`, its `layers.json`, and the two `rshell-settings` `.run.txt` files.
- **Pages and Apply.** Report these as unreachable. Switching tabs, editing a field, and pressing Apply need a virtual pointer or keyboard. When a driver exists, prove Apply with a second view: copy `scratch/config/rshell/shell.json` or `wallpaper.json` from the run directory into `evidence/` before cleanup, and compare it with the screen.

## Gotchas

- The `opened` reply arrives before the surface maps, and the panel animates in. Without `--settle`, the first shot often shows an empty rounded card.
- Settings, the system menu, sensors, and notification history share the `rshell-system-menu` namespace. The screenshot, not the namespace, tells them apart.
- Opening Settings closes the launcher, the clipboard history, and any notification toast.
- The bar's system-menu button and the controls behind it (Wi-Fi, Bluetooth, power profile, Keep Awake, brightness) act on the real machine through the system bus and sysfs. The run blocks the system bus, so those rows read as unavailable. Never unblock it to exercise them.

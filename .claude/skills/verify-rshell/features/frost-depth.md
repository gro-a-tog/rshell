# Frost depth

A frost panel and the notification toast lift off the wallpaper: each has a soft shadow that falls below it, a light rim inside its edge and a dark rim outside it. A panel that opens from a bar control also has a small nub on its top edge that points at that control. The shadow needs room, so each of these layer surfaces is larger than the card it shows. A click in that room is a click outside the card.

## Sub-features

- `depth-shadow` draws the two-stage shadow around the system menu, the launcher, and the toast. Over a pale wallpaper the card stands out from the desktop.
- `depth-rims` draws a light line inside the card's edge and a dark line outside it.
- `depth-nub` draws a 22x9 nub on a panel opened from the bar, under the centre of its control. A panel opened from the CLI has none.
- `depth-margin` makes each surface larger than its card by the room for the shadow, and keeps the card where it was.
- `depth-margin-click` closes a panel when the user clicks in the room for its shadow.
- `depth-contrast` keeps the text on each card at 4.5:1 or better.
- `depth-fallbacks` keeps the shadow and rims on the solid fill of reduced transparency, and swaps the rims for the 1 px dark edge under high contrast. No recipe yet.

## How to get to it (user POV)

- Click the status cluster at the right end of the bar. The system menu emerges from it.
- Run `rshell launcher` or `rshell settings`. The panel opens without a nub, because no control opened it.
- Let any application post a notification. The toast appears under the bar's right end.
- Click just outside a panel's edge, in its shadow, to close it.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- `V run -- hyprctl -j layers` lists only `rshell.wallpaper` and `rshell-bar`.
- The dark and the pale 1280x720 image of [Wallpaper backdrop](./wallpaper-backdrop.md), saved under `$RSV_EVIDENCE`. The contrast figures below are for those two images.

- **Show the dark image.** Apply it as `wallpaper-backdrop.md` does under "Change the wallpaper", and close Settings.
- **System menu from the bar.** Run `V pointer click 1228 18`, `V wait-layer rshell-system-menu`, `V pointer move 640 600`, and `V shot menu-dark --settle rshell-system-menu`. The screenshot shows the card at 884,48, 384 px wide and 400 px tall, with a nub on its top edge at about x 1182, under the middle of the status cluster.
- **Room for the shadow.** `menu-dark.layers.json` lists `rshell-system-menu` and `rshell-popup-blur`, both 428x461 at 852,31. That is the card, 32 px on its left, the 12 px to the output's edge on its right, 44 px below it, and the 17 px above it that reach up to the bar control.
- **Menu text reads.** Run `V contrast menu-dark 924 72 982 94 --ink 2E3436 --min 4.5` for the time and `V contrast menu-dark 924 116 1056 132 --ink 656769 --min 4.5` for the date. They print `ratio 10.26:1` and `ratio 4.64:1`, and exit 0.
- **A click in the shadow closes the menu.** Run `V pointer click 1076 470`, which is 22 px under the card and inside the surface. Then `V wait-layer rshell-system-menu --absent --timeout 5` reports 0 layer surfaces, `V run -- hyprctl -j layers` lists no `rshell-popup-blur` and no `rshell-popup-backdrop`, and `V doctor` still ends with `0 ERROR lines`.
- **Launcher.** Run `V run -- rshell launcher`, `V wait-layer rshell-launcher`, `V pointer move 640 700`, and `V shot launcher-dark --settle rshell-launcher`. The card is 520x440 at 380,140 and has no nub. `launcher-dark.layers.json` lists `rshell-launcher` and `rshell-popup-blur`, both 584x504 at 348,120: 32 px at each side, 20 px above, and 44 px below the card.
- **Launcher text reads.** Run `V contrast launcher-dark 396 548 612 562 --ink 656769 --min 4.5` for the hint row. It prints `ratio 4.64:1` and exits 0.
- **A click in the shadow closes the launcher.** Run `V pointer click 640 600`, 20 px under the card. Then `V wait-layer rshell-launcher --absent --timeout 5` reports 0 layer surfaces.
- **Toast.** Run `V run -- notify-send -p -a verify "Depth check" "A toast over the wallpaper"` and `V wait-layer rshell-notification-toast`, then `V shot toast-dark` within the toast's five seconds. The card is 352x132 at 916,44. `toast-dark.layers.json` lists `rshell-notification-toast` and `rshell-popup-blur`, both 396x196 at 884,24.
- **Toast text reads.** Run `V contrast toast-dark 951 83 1042 99 --ink 2E3436 --min 4.5` for the summary and `V contrast toast-dark 951 59 982 73 --ink 656769 --min 4.5` for the application name. They print `ratio 10.26:1` and `ratio 4.54:1`, and exit 0.
- **Show the pale image and repeat.** Apply the pale image and run the same steps with `bright` in each name. The shadow now shows as a soft grey band under each card, widest at the bottom, and the rims show as a light line inside a faint dark one. The layer sizes are the same. The contrast commands print `11.72:1` and `5.26:1` for the menu, `5.05:1` for the launcher's hint row, and `11.72:1` and `5.18:1` for the toast.
- **Proof.** Keep the six screenshots and their `layers.json` files, the two wallpaper images, the `.run.txt` file of each `contrast` command, and the `.run.txt` files of the two `pointer click` commands with the `wait-layer` output that follows them.

## Gotchas

- The shadow is black, so it barely shows over the dark image. Judge the shadow in the `bright` shots and the rims in both.
- The status cluster moves with the width of the clock and the date. If `V pointer click 1228 18` misses it, read its position off a `V shot`.
- The nub belongs to the settled panel. A shot taken while the panel still emerges shows the neck of the animation in its place, so always pass `--settle`.
- A surface never reaches past the output. The system menu's card is 12 px from the right edge, so its surface has 12 px there instead of 32.
- Over the dark image, and under the bar's blur, the menu and the toast keep the tint that reads over any backdrop, 93%. The launcher is far from the bar, so over the pale image it is drawn at 54% and its hint row measures lower than the menu's date.
- The toast closes after five seconds. Take its shot right after `wait-layer`, and wait for `V wait-layer rshell-notification-toast --absent --timeout 8` before posting the next one.

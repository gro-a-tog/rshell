# Wallpaper backdrop

Glass and frost are only as opaque as their text needs to read at 4.5:1. While only the wallpaper is behind the bar or a panel, rshell checks the text against the wallpaper's colours there, so the surface is thinner over a light wallpaper. A window under the surface, or within the reach of the compositor's blur around it, returns it to the tint that reads over any backdrop.

## Sub-features

- `backdrop-bar` draws the bar at the tint the wallpaper behind it needs: 98% over the teal fixture, 99% over a dark image, and 85% over a pale one.
- `backdrop-window` raises the bar to 99% while a window lies under it, and lowers it again when the window leaves.
- `backdrop-popover` draws a panel under the bar at the wallpaper's tint only when the blur is xray or off. With the live blur the bar is within the blur's reach, so the panel keeps 93%.
- `backdrop-caption` reports the drawn opacity under each opacity setting in Settings > Appearance.

## How to get to it (user POV)

- Start rshell with a wallpaper. The bar settles within a second.
- Change the wallpaper in Settings > Wallpaper, or let a slideshow advance.
- Move a floating window under the bar, or open a window next to it.
- Open Settings, the system menu, or any other panel.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- `V run -- hyprctl -j clients` prints `[]`.
- `$L` is the run's `logs/rshell.log`. rshell logs one `rshell::ui::shell::backdrop` line each time a surface's backdrop changes, such as `rshell-bar on WAYLAND-1: checked against #105C75 to #39859E (wallpaper), glass 52%, frost 54%`.
- Two images to show: a dark one and a pale one, 1280x720, saved under `$RSV_EVIDENCE`. Any image works. The figures below are for a `#0A0E1C` to `#28344E` gradient and a `#F7F6F0` to `#ECE8DC` gradient with a few levels of grain.

- **Bar over the teal fixture.** Run `V pointer move 640 600`, then `V shot bar-teal`. The last `rshell-bar` line in `$L` ends `(wallpaper), glass 52%, frost 54%`.
- **Bar text reads.** Run `V contrast bar-teal 40 9 146 27 --ink 6E7274 --min 4.5` for `No active window` and `V contrast bar-teal 1195 9 1262 27 --ink 4B5052 --min 4.5` for the clock. They print `ratio 4.53:1` and `ratio 7.62:1` over the backing `#F6F7F7`, and exit 0.
- **Change the wallpaper.** Run `V run -- rshell settings` and `V wait-layer rshell-system-menu`. Click the `Static path` field with `V pointer click 1075 335`, select its text with `V key ctrl+a`, type the image's path with `V type "<path>"`, and click `Apply Static` with `V pointer click 950 373`. Close Settings with `V run -- rshell settings` and `V wait-layer rshell-system-menu --absent`.
- **Bar over the dark image.** Run `V shot bar-dark`. `$L` gains two `rshell-bar` lines: `(assumed), glass 62%, frost 63%` when the wallpaper changes, then `(wallpaper), glass 62%, frost 63%` once it is measured. The two `V contrast bar-dark ...` commands print `4.53:1` and `7.63:1`.
- **Bar over the pale image.** Apply the pale image the same way and run `V shot bar-bright`. The last `rshell-bar` line ends `(wallpaper), glass 85%, frost 54%`, and the wallpaper's grain shows through the bar. The two `V contrast bar-bright ...` commands print `4.62:1` and `7.89:1`.
- **A floating window away from the bar.** Run `V run -- sh -c 'foot sleep 600 >/dev/null 2>&1 &'` and poll `V run -- hyprctl -j clients` until it lists one client. Read its `address`; the steps below call it `<A>`. Float it, size it, and place it with:
  - `V run -- hyprctl dispatch 'hl.dsp.window.float({ action = "enable", window = "address:<A>" })'`
  - `V run -- hyprctl dispatch 'hl.dsp.window.resize({ x = 400, y = 300, window = "address:<A>" })'`
  - `V run -- hyprctl dispatch 'hl.dsp.window.move({ x = 440, y = 300, window = "address:<A>" })'`

  Then `V shot window-away`. `$L` shows the bar going to `(assumed)` while the window was still tiled against it, and back to `(wallpaper), glass 85%` once it floats at 440,300.
- **Move it under the bar.** Run `V run -- hyprctl dispatch 'hl.dsp.window.move({ x = 440, y = 10, window = "address:<A>" })'`, wait a second, and run `V shot window-under-bar`. The last `rshell-bar` line ends `(assumed), glass 62%, frost 63%`, and `V contrast window-under-bar 40 9 146 27 --min 4.5` reports the backing `#FAFAF9` and exits 0.
- **Move it away again.** Move it back to 440,300 and run `V shot window-away-again`. The last `rshell-bar` line ends `(wallpaper), glass 85%, frost 54%`.
- **Panel under the live blur.** Move the window to 40,380, open Settings, and run `V shot popover-live-blur --settle rshell-system-menu`. The last `rshell-system-menu` line ends `(assumed), glass 62%, frost 63%`: the panel starts 8 px under the bar, inside the 31 px the blur reaches.
- **Panel over an empty workspace, xray blur.** Close Settings. Run `V run -- hyprctl eval 'hl.config({ decoration = { blur = { xray = true } } })'`, which prints `ok`, and send the window away with `V run -- hyprctl dispatch 'hl.dsp.window.move({ workspace = 2, window = "address:<A>", follow = false })'`. Open Settings and run `V shot popover-empty --settle rshell-system-menu`. The last `rshell-system-menu` line ends `(wallpaper), glass 87%, frost 54%`. `V contrast popover-empty 924 64 992 86 --ink 2E3436 --min 4.5` prints `11.84:1` for the title, and `V contrast popover-empty 900 212 1128 230 --ink 656769 --min 4.5` prints `5.28:1` for the caption.
- **Panel over a window.** With Settings open, bring the window back with the same dispatch and `workspace = 1`, move it to 700,120, wait a second, and run `V shot popover-over-window --settle rshell-system-menu`. The last `rshell-system-menu` line ends `(assumed), glass 62%, frost 63%`, the dark window barely shows through the panel, and the same two `V contrast` commands print `11.82:1` and `4.65:1`.
- **Appearance captions.** Move the window to 40,380, click the `Appearance` tab with `V pointer click 1038 120`, and run `V shot settings-appearance-captions --settle rshell-system-menu`. Under `Glass opacity` it reads `The bar is drawn at 85%, raised as far as its text needs to read at 4.5:1 over what is behind it.`, and under `Frost opacity` `This panel is drawn at 54%, ...`.
- **Proof.** Keep every screenshot named above, the two wallpaper images, `logs/rshell.log`, and the `.run.txt` file of each `contrast`, `hyprctl dispatch`, and `hyprctl eval` step.

## Gotchas

- A window that opens tiled touches the bar's blur, so the bar goes to `(assumed)` until the window floats away. Read the last `rshell-bar` line after each step, not the first.
- rshell asks the compositor where its windows are after every compositor event, and every 250 ms while the wallpaper behind a mapped surface asks for other tints than the assumed backdrop. A window that moves sends no event, so the timer is what sees it. The tint then fades for 260 ms. Wait a second after moving a window before a `shot`.
- Over a wallpaper that asks for the assumed tints, such as a black one, and with `measure_wallpaper = false`, rshell does not poll, so a tint there changes only after a compositor event.
- The `40 9 146 27` region holds `No active window` in the secondary ink while no window has focus, and the focused window's title in the primary ink afterwards. Compare ratios only between shots with the same text.
- A pale wallpaper with grain shows through a thin surface, so the most common colour is a smaller share of the region and the ratio moves by a few hundredths between shots.
- `hyprctl keyword` answers `unknown request` in Hyprland 0.57. Change an option with `hyprctl eval 'hl.config({ ... })'`.
- The figures depend on the compositor's blur options. The baseline has Hyprland's defaults: size 8, one pass, contrast 0.8916, vibrancy 0.1696, noise 0.0117, brightness 1, and no xray.

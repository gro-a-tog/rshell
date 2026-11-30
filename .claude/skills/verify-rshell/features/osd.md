# OSD pill

rshell gives feedback in one place: a single-line frost pill that hangs under the bar, centred on the bar's output. It shows the result of an action, such as `Launched Foot`, for two seconds. A failure shows as a plain sentence in danger red with an alert icon, such as `Couldn't turn on Keep Awake`, and the raw error goes to the log and to the system menu's Information page. The bar never shows feedback, so its layout stays the same while the pill comes and goes.

## Sub-features

- `osd-failure` shows a failed action as a sentence in the danger tone with an icon.
- `osd-message` shows the result of an action in ink.
- `osd-bar-unchanged` leaves the bar's layout as it was.
- `osd-contrast` keeps the pill's text at 4.5:1 or more over what is behind it.
- `osd-backdrop` draws the pill's frost at the tint the wallpaper behind it needs when the blur is xray or off and no window is under the pill, and at the tint that reads over any backdrop otherwise.
- `osd-depth` draws frost's shadow and rims around the pill, on a surface with room for the shadow.
- `osd-replace` shows a new message in the same pill. No recipe yet.
- `osd-level` shows `Volume 45%` or `Brightness 60%` when a level changes. Unreachable in a run: there is no audio server and no backlight.

## How to get to it (user POV)

- Do something that fails. In a run, click `Keep Awake` in the system menu: the system bus is blocked, so it fails.
- Do something that succeeds and reports it. Launch an application from the launcher.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- No pill is showing: `V run -- hyprctl -j layers` lists no `rshell-osd`.

- **Baseline bar.** Run `V pointer move 640 500`, then `V shot bar-baseline`. It is the bar to compare the later shots with.
- **Failure.** Open the system menu with `V pointer click 1180 18` and `V wait-layer rshell-system-menu`. Wait a second for the menu to settle, click `Keep Awake` with `V pointer click 1175 361`, wait half a second, and run `V shot osd-failure`.
- **Failure shown.** `osd-failure.layers.json` lists `rshell-osd`, 292x92 at 494,36: the surface starts at the bar's bottom edge, 8 px over the pill, and keeps 32 px at each side and 44 px below it for the pill's shadow. An `rshell-popup-blur` layer of the same size lies behind it and blurs only behind the pill. The screenshot shows a pill at 526,44 to 754,84 with a red alert icon and `Couldn't turn on Keep Awake` in red, a light inner rim, and a soft shadow that falls below it. `logs/rshell.log` has a `Keep Awake failed:` line with the D-Bus error, and the pill does not show that error.
- **Failure contrast.** Run `V contrast osd-failure 566 54 736 72 --ink C01C28 --min 4.5`. It reports the text `#C01C28` at 5.19:1 over the `#1f6f8b` wallpaper.
- **Message.** Close the menu with `V key Escape`. Run `V run -- rshell launcher`, `V wait-layer rshell-launcher`, `V type "foot"`, and `V key Return`. Wait half a second and run `V shot osd-message`. The screenshot shows `Launched Foot` in a 124 px pill over the new terminal window, and `osd-message.layers.json` lists `rshell-osd`, 188x92 at 546,36.
- **Message contrast.** Run `V contrast osd-message 595 55 685 72 --ink 2E3436 --min 4.5`. It reports the text `#2E3436` at about 10:1 over the dark terminal.
- **Bright backdrop.** Close the terminal with `V key ctrl+d`, start a white one with `V run -- sh -c 'foot -o colors.background=ffffff -o colors.foreground=000000 >/dev/null 2>&1 &'`, and repeat the failure steps. `V contrast` on the same region reports about 5.7:1.
- **Wallpaper backdrop.** In the baseline the bar is within the reach of the live blur around the pill, so each `rshell-osd` line in `logs/rshell.log` ends `(assumed), glass 99%, frost 93%`. Run `V run -- hyprctl eval 'hl.config({ decoration = { blur = { xray = true } } })'`, which prints `ok`, read the terminal's `address` from `V run -- hyprctl -j clients`, and send it away with `V run -- hyprctl dispatch 'hl.dsp.window.move({ workspace = 2, window = "address:<A>", follow = false })'`. Repeat the failure steps, wait 0.7 s after the click, and run `V shot osd-failure-wallpaper`. The last `rshell-osd` line ends `(wallpaper), glass 98%, frost 90%`, and `V contrast osd-failure-wallpaper 566 54 736 72 --ink C01C28 --min 4.5` reports 4.99:1. Launch the terminal again: its window opens under the pill, and the `rshell-osd` line for `Launched Foot` ends `(assumed), glass 99%, frost 93%`.
- **Shadow over a pale wallpaper.** Apply a pale image as `features/wallpaper-backdrop.md` does, repeat the failure steps, and run `V shot osd-failure-pale`. Under the pill the wallpaper darkens toward the pill's lower edge, from `#F3F1E9` 40 px below it to about `#C3C2BB` just under it, and `V contrast osd-failure-pale 566 54 736 72 --ink C01C28 --min 4.5` reports 5.66:1.
- **Bar unchanged.** In every shot the workspace chips, the status icons, and the clock are where `bar-baseline.png` has them. The title changes only when a window takes focus, and the system-menu button is drawn open while its menu is.
- **Expiry.** Each pill closes its surface about two seconds after it appears. The `layers.json` of every later shot lists one `rshell-osd`, the new pill, and none of the earlier ones.
- **Proof.** Keep the four screenshots, their `layers.json` files, the `contrast` `.run.txt` files, and `logs/rshell.log`.

## Gotchas

- The pill stays two seconds and `V shot` takes most of one. Shoot half a second after the action, and do not pass `--settle`.
- `Keep Awake` answers after its D-Bus call fails, so a shot taken at once shows no pill or a pill still sliding out from behind the bar.
- A volume change cannot fail in a run. With no audio server the volume is unavailable, and scrolling over the volume icon does nothing.
- The pill hugs its text, so its width and the `contrast` region move with the message. Read the region off the screenshot.
- rshell logs two `rshell-osd` lines for a pill over wallpaper: `(assumed)` when the pill maps, then `(wallpaper)` once that part of the wallpaper is measured. The tint then fades for 260 ms, so shoot 0.7 s after the action.
- The pill takes no pointer input and no keyboard focus. A click on it reaches the window below.

# Top bar and wallpaper on outputs

rshell puts one top bar on the bar output and a wallpaper surface on every output. The bar shows workspaces on the left, the focused window's title, and on the right the sensors, network and volume status, and the clock. When outputs are added or removed, the wallpaper follows them and the bar stays put.

## Sub-features

- `bar-mapped` maps one 36-pixel `rshell-bar` across the top of the bar output.
- `bar-content` shows the workspace button, the title area, the sensor summary, the status icons, and the clock.
- `wallpaper-static` fills each output with the configured static image.
- `outputs-hotplug` adds a wallpaper surface for a new output and removes it again when the output goes away, while the bar stays on its output.
- `bar-click` switches workspaces and opens panels from bar buttons. No recipe yet.

## How to get to it (user POV)

- Start rshell. The bar and wallpaper appear on their own.
- Connect or disconnect a monitor.
- Choose the bar output with `bar_output` in Shell settings or with the `RSHELL_OUTPUT` environment variable.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- `V run -- hyprctl -j monitors` lists only `WAYLAND-1`.

- **Baseline surfaces.** Run `V shot baseline`. `baseline.layers.json` lists `rshell.wallpaper` at 0,0 1280x720 and `rshell-bar` at 0,0 1280x36, both under `WAYLAND-1`.
- **Bar and wallpaper content.** Look at `baseline.png`. It shows the bar, with workspace `1` and `No active window` at the left, CPU and RAM figures, network and volume icons, and the time and date at the right, over a solid `#1f6f8b` wallpaper. To check the color, run `magick baseline.png -crop 1x1+640+400 txt:`, which reports `#1F6F8B`. The fixture is 64x64 and is drawn enlarged, and its edges are the same colour: the same command at `+0+400`, `+1279+400`, and `+640+719` reports `#1F6F8B` each time.
- **Edges of a very small wallpaper.** The baseline's `wallpaper.json` names the fixture file under the run's `scratch/fixtures/`. Replace that file with a solid image of 16, 8, 2, or 1 pixels, such as `python3 -I -c 'import sys; from PIL import Image; Image.new("RGB", (2, 2), (208, 64, 32)).save(sys.argv[1])' <fixture>`. Open Settings with `V run -- rshell settings`, click a fit (`Fill` at 931,193, `Fit` at 974,193, `Cover` at 1025,193, `Center` at 1088,193) and `Apply Static` at 950,374, park the cursor with `V pointer move 200 600`, and take a shot. In `Fill` and `Cover`, `magick <shot>.png -crop 1x1+0+400 txt:`, and the same at `+1279+600` and `+640+719`, report `#D04020`. In `Fit` the image is 720 pixels wide from x 280, so check `+280+400` and `+999+600`. In `Center` the image is drawn at its own size around 640,360. A 64-pixel and a 1280x720 image give the same colours.
- **Add an output.** Run `V run -- hyprctl output create headless RSV-2`. Exit code `0` and stdout `ok`. Then `V wait-layer rshell.wallpaper --count 2` reports 2 layer surfaces.
- **State with two outputs.** Run `V shot outputs-two`. `outputs-two.monitors.json` lists `WAYLAND-1` at 0,0 and `RSV-2` at 1280,0. `outputs-two.layers.json` lists `rshell.wallpaper` under both monitors and `rshell-bar` only under `WAYLAND-1`.
- **Remove the output.** Run `V run -- hyprctl output remove RSV-2`. Exit code `0` and stdout `ok`. Then `V wait-layer rshell.wallpaper --count 1` reports 1 layer surface.
- **Shell still healthy.** Run `V run -- rshell ping`. Stdout `pong`.
- **Proof.** Keep `baseline.png`, `baseline.layers.json`, `outputs-two.png`, `outputs-two.layers.json`, `outputs-two.monitors.json`, and the `.run.txt` files for the `hyprctl output` and `rshell ping` steps.
- **Bar clicks.** No recipe yet. Drive them with `V pointer click X Y` on a button whose position you read off `baseline.png`, prove the result with `V wait-layer` or `V run -- hyprctl -j activeworkspace`, and add the steps here.

## Gotchas

- The run has no audio server, so volume is unavailable. The bar shows the crossed-out speaker, the same icon as muted, and no `wpctl` or PipeWire text. The system menu's Information page lists Volume as unavailable with `wpctl`'s error.
- The system bus is blocked, so battery and network rows read as unavailable, and the Wi-Fi icon is crossed out.
- The CPU and RAM figures and the clock change from one second to the next, so two screenshots of the bar are never byte-identical. `--settle rshell-bar` will not settle. Settle on the panel you are proving instead.
- `hyprctl output create headless` without a name picks `HEADLESS-N`. Name the output, so that the remove step and the assertions are literal.
- A fractional scale on the bar output can start the bar at the integer-scaled width until the compositor snapshot corrects it. The baseline uses scale 1, so this does not show up there.

# Tooltips and dock

A control of the bar or a tile of the dock shows a tooltip once the pointer has rested on it for about half a second. The tooltip is one line of white text on dark frost, on a layer surface of its own: 6 px under the bar or 6 px over the dock, centred on its control and drawn whole. Only one tooltip exists at a time. It goes away when the pointer leaves its control, when the control is pressed, and when the launcher, a panel, or the overview opens. The dock is utility glass with a rim while it is always shown, and frost when it is revealed from the screen edge.

## Sub-features

- `tooltip-bar` shows a bar control's tooltip under the bar.
- `tooltip-dock` shows a dock tile's tooltip over the dock, outside the dock's surface.
- `tooltip-single` replaces the tooltip when the pointer rests on another control.
- `tooltip-leave` closes the tooltip when the pointer leaves its control.
- `tooltip-surface-opens` closes the tooltip when the launcher opens by command, and shows none while the overview is open.
- `tooltip-contrast` keeps the tooltip's text at 4.5:1 or more over a dark and a pale wallpaper.
- `dock-glass` draws the persistent dock as utility glass with its rim, and the running dot at 3:1 on its tile.
- `tooltip-press` closes the tooltip when its control is pressed. No recipe yet.
- `tooltip-motion` fades the tooltip in over 90 ms with a 4 px rise. Unreachable in a run: a `shot` takes longer than the fade.
- `dock-frost` draws the dock as frost when it is revealed from the screen edge. The `dock-edge-reveal` shot shows it; no colour figures yet.
- `dock-edge-reveal` reveals the dock after a dwell on the bottom edge, keeps it while the pointer is on it, and hides it once the pointer has left: from a tile, from the padding, or through the top edge.
- `tooltip-control-gone` closes the tooltip when its control is no longer drawn. Unreachable in a run: the battery needs the system bus and the weather needs the network. The scenario test `test_app_bar_tooltip_closes_when_its_surface_draws_a_frame_without_its_control` covers it.

## How to get to it (user POV)

- Rest the pointer on the sensors, the network icon, the battery, or the weather on the bar.
- Rest the pointer on a tile of the dock. The dock shows on a workspace in floating mode that has a running or pinned application.
- Open the launcher with `rshell launcher`, or the overview from the system menu, while the pointer is over a control.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- The dock is shown with one tile. Run `V run -- sh -c 'mkdir -p "$XDG_RUNTIME_DIR/hypr-float-ws" && touch "$XDG_RUNTIME_DIR/hypr-float-ws/1"; foot sleep 900 >/dev/null 2>&1 &'`, read the window's `address` from `V run -- hyprctl -j clients`, and float it away from the bar and the dock with the three dispatches of `features/wallpaper-backdrop.md`: 300 by 200 at 40,250. `V wait-layer rshell-dock` then reports one surface, 60x60 at 610,648.
- A dark and a pale wallpaper, applied as `features/wallpaper-backdrop.md` does. The figures below are for solid `#10141C` and solid `#F4F2EA`.

- **Bar tooltip.** Run `V pointer move 640 400`, then `V pointer move 990 18` to rest on the sensors. `V wait-layer rshell-tooltip` reports one surface, and after 0.4 s `V shot dark-bar-tooltip` shows `System sensors` in white on a dark rounded rectangle under the bar. `dark-bar-tooltip.layers.json` lists `rshell-tooltip`, 126x38 at about 930,38: the 118x30 card 6 px under the bar, and 4 px around it for its rise. Its x follows the width of the sensors' text.
- **Dock tooltip.** Run `V pointer move 640 678` to rest on the dock's tile, wait a second, and run `V shot dark-dock-tooltip`. The layers list one `rshell-tooltip`, 166x38 at 557,608, and `rshell-dock`, 60x60 at 610,648: the bar's tooltip is gone, and the new one is a surface of its own that ends 2 px over the dock. The screenshot shows `Foot · Right-click to pin` whole, centred over the tile.
- **Contrast.** Run `V contrast dark-bar-tooltip <X+16> 48 <X+112> 68 --ink FFFFFF --min 4.5`, where `<X>` is the tooltip's x in the layers, and `V contrast dark-dock-tooltip 573 618 709 638 --ink FFFFFF --min 4.5`. Both report 13.19:1 over the dark wallpaper, 9.58:1 over the pale one, and 11.74:1 over the teal fixture.
- **The launcher opens by command.** With the dock tooltip showing and the pointer at rest, run `V run -- rshell launcher`, which prints `opened`. `V wait-layer rshell-tooltip --absent --timeout 3` reports 0 surfaces. Close the launcher with `V run -- rshell launcher`.
- **Leave.** Run `V pointer move 640 678`, wait a second for the tooltip, then `V pointer move 640 400`. Half a second later `V run -- hyprctl -j layers` lists no `rshell-tooltip`.
- **The overview is open.** Open the system menu with `V pointer click 1180 18` and `V wait-layer rshell-system-menu`, wait a second, and click the overview button with `V pointer click 991 393`. After `V wait-layer rshell-overview`, run `V pointer move 640 678`, wait 1.2 s, and run `V shot overview-no-tooltip`: its layers list `rshell-overview` and `rshell-dock` and no `rshell-tooltip`. Close the overview with `V key Escape`, run `V pointer move 640 670`, and a second later the layers list the tile's tooltip again.
- **Dock glass.** Run `V pointer move 640 400` and `V shot dark-dock`. The dock is a rounded rectangle of pale glass with a light inner rim, `#D4D7DB` over the dark wallpaper and `#F0EFED` over the pale one, around a tile of `#E5EAEF` and `#EAEDF1`. The last `rshell-dock` line in `logs/rshell.log` ends `(wallpaper), glass 84%, frost 54%` over the pale wallpaper. `V contrast dark-dock 634 688 648 700 --ink 3584E4` measures the running dot against its tile: 3.11:1 over the dark wallpaper and 3.21:1 over the pale one.
- **Edge reveal.** Turn on the Apps button as `features/frost-depth.md` does under "Launcher from the dock", so the dock has two tiles. Run `V run -- rshell settings` and `V wait-layer rshell-system-menu`, click the Shell tab with `V pointer click 1115 120`, run `V pointer scroll 1076 300 20`, switch on `Reveal dock at the bottom edge` with `V pointer click 1217 209`, click `Apply Shell` with `V pointer click 949 373`, and close Settings with `V key Escape`. Run `V pointer move 640 300`. `V wait-layer rshell-dock-edge` reports one surface, 110x3 at 585,717, and `V wait-layer rshell-dock --absent` reports none.
- **The revealed dock stays under the pointer.** Run `V pointer move 640 718` and then `V pointer move 615 690` with nothing between them. Three seconds later `V shot dock-revealed-resting` shows the frost dock and the tooltip `Foot · Right-click to pin`, and its layers list `rshell-dock`, 110x60 at 585,660, and `rshell-tooltip`.
- **It hides after the pointer leaves from a tile.** Run `V pointer move 640 300`. `V wait-layer rshell-dock --absent --timeout 3` reports 0 surfaces and `V wait-layer rshell-dock-edge` reports one.
- **From the padding and through the top edge.** Reveal the dock again each time. For the padding, replace the tile with `V pointer move 588 690`. For the top edge, rest on the tile, then run `V pointer move 615 654`, which is 6 px over the dock. Both end with `rshell-dock` absent and `rshell-dock-edge` mapped.
- **Proof.** Keep the screenshots named above with their `layers.json` files, the `.run.txt` file of each `contrast`, `pointer`, `wait-layer`, and `rshell launcher` step, and `logs/rshell.log`.

## Gotchas

- A tooltip waits 450 ms and `V pointer move` takes about 0.6 s, so the tooltip is usually up when the command returns. Wait on `V wait-layer rshell-tooltip` for the first one. For a second one a stale surface satisfies the wait, so sleep a second instead.
- `V pointer move` warps the pointer. The control it left sees the pointer leave its surface, not move off the control, which is the path that once brought a tooltip back.
- The overview has no command and no key binding, and the system menu that opens it keeps tooltips away, so a tooltip cannot be showing at the moment the overview opens. The scenario test `test_app_dock_tooltip_is_drawn_whole_on_its_own_surface_over_the_dock` covers that moment.
- The dock shows only while `$XDG_RUNTIME_DIR/hypr-float-ws/<workspace>` exists and a tile has something to show. rshell reads that every 250 ms.
- A tiled window lies under the bar and the dock, so their tint rises to the assumed backdrop. Float the window away first, or the dock's colours differ from the figures.
- The tooltips of the system menu's icon and tray rows are drawn inside the menu's surface. They are dark frost too, and no `rshell-tooltip` layer maps for them.
- A revealed dock gives the pointer 750 ms to reach it. Each `V pointer move` removes its pointer device when it returns, so a dock that maps after that hears of no pointer, where a real mouse would enter it. Send the move onto the dock straight after the move to the edge: a `sleep`, a `shot`, or a `hyprctl` call between the two lets the 750 ms pass, and the dock hides as it does for a pointer that never arrived.
- The same removal sends no leave, so the dock stays while the pointer rests on it for as long as no other `V pointer` command runs.

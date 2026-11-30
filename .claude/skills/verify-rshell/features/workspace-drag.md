# Workspace drag

While a user drags a window, a pane with one card per workspace opens along the top of the output, in place of the bar. Holding the window over a card shrinks it to a preview, moving off the pane restores it, and releasing it over a card moves the window to that workspace.

## Sub-features

- `drag-pane` maps the workspace pane when a drag begins and unmaps it when the drag ends.
- `drag-preview` shrinks the dragged window while the pointer is over a workspace card, and restores it when the pointer leaves the pane.
- `drag-drop` moves the window to the workspace whose card it is released over.

## How to get to it (user POV)

- Hold Super and drag a window with the left mouse button. The owner's Hyprland mouse binding starts the native drag and publishes `rshell:workspace-drag:begin:<address>`, and publishes `rshell:workspace-drag:end:<x>,<y>` when the button is released. `docs/hyprland-integration.md` describes the binding.
- Move the pointer over a workspace card, off the pane, and back.
- Release the button over a card.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- `V run -- hyprctl -j clients` prints `[]`.
- The harness cannot hold a mouse button, so the recipe publishes the two events that the binding publishes and moves the pointer between them. The binding itself is not exercised.

- **A window to drag.** Run `V run -- sh -c 'foot sleep 600 >/dev/null 2>&1 &'` and poll `V run -- hyprctl -j clients` until it lists one client. Read its `address`; the steps below call it `<A>`.
- **Place it.** Run these three, each of which prints `ok`:
  - `V run -- hyprctl dispatch 'hl.dsp.window.float({ action = "enable", window = "address:<A>" })'`
  - `V run -- hyprctl dispatch 'hl.dsp.window.resize({ x = 800, y = 500, window = "address:<A>" })'`
  - `V run -- hyprctl dispatch 'hl.dsp.window.move({ x = 240, y = 180, window = "address:<A>" })'`
- **A second workspace.** Run `V run -- hyprctl dispatch 'hl.dsp.focus({ workspace = 2 })'`, start a second `foot sleep 600` the same way, poll until `hyprctl -j clients` lists two clients, and run `V run -- hyprctl dispatch 'hl.dsp.focus({ workspace = 1 })'`. `<A>` is on workspace 1 at 240,180 with size 800x500.
- **Begin the drag.** Run `V pointer move 440 280`, then `V run -- hyprctl dispatch 'hl.dsp.event("rshell:workspace-drag:begin:<A>")'`. Stdout `ok`.
- **Pane mapped.** Run `V wait-layer rshell-workspace-drag`, then `V shot drag-pane --settle rshell-workspace-drag`. The layer is 1280x144 at 0,0. The screenshot shows the pane where the bar was, with the card for workspace 1 at x 446 to 634 and the card for workspace 2 at x 646 to 834, both at y 14 to 130.
- **Preview over a card.** Run `V pointer move 740 72`, then poll `V run -- hyprctl -j clients` until the size of `<A>` stops changing. It shrinks from 800x500 to about 512x320 and stays on workspace 1.
- **Leave the pane.** Run `V pointer move 840 400` and poll again. `<A>` is back at 800x500.
- **Return to the card.** Run `V pointer move 740 72` and poll again. `<A>` shrinks again, to about 412x258.
- **Drop.** Run `V run -- hyprctl dispatch 'hl.dsp.event("rshell:workspace-drag:end:740,72")'`. Stdout `ok`. Then `V wait-layer rshell-workspace-drag --absent` reports 0 layer surfaces.
- **Proof.** Run `V shot drag-dropped`. In `drag-dropped.clients.json`, `<A>` has `workspace.id` 2 and size 800x500, and `drag-dropped.layers.json` lists only `rshell.wallpaper` and `rshell-bar`. Keep it with `drag-pane.png`, its `layers.json`, and the `.run.txt` files of the `hyprctl -j clients` polls that show the two sizes.

## Gotchas

- The preview sizes come from a spring, so a poll can catch a size one pixel short, such as 511x319. Assert that the width dropped well below 800, not an exact size.
- The nested Hyprland lacks the owner's `rshell-drag-preview` patch, so the shell falls back to resizing the window itself. The sizes above are the fallback's.
- The window follows the pointer while it is dragged. After the pointer leaves the pane, `<A>` is at 340,508, not at 240,180.
- `foot` on its own would start the user's login shell with its real configuration. `foot sleep 600` keeps the window inert. Cleanup stops it with the rest of the run.
- Poll `hyprctl -j clients` for the size. A fixed sleep either wastes time or reads the size mid-spring.
- The window address changes with every run. Never reuse one from an earlier run.

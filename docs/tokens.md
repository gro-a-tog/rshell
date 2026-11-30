# Appearance tokens

rshell draws every colour, radius, spacing, shadow, and motion value from one token set: the values of the [Meniscus design language](design/meniscus/meniscus-design-language.md). Two files change how it looks, and both live in `$XDG_CONFIG_HOME/rshell/` (usually `~/.config/rshell/`):

- `tokens.toml` overrides any token. rshell reads it at startup.
- The `appearance` section of `shell.json` holds three tuning settings, which Settings > Appearance also edits.

## `tokens.toml`

Every key is optional. A key you set replaces that one built-in value, and every other token keeps its Meniscus value. rshell checks the whole file before it uses it:

- An unknown key, a value of the wrong kind, or a value out of range is an error that names its key, such as ``token `glass.opacity`: an opacity is a percentage from 0 to 100, got 140``.
- A token set that breaks the design language's rules is an error too. Examples: an ink below 4.5:1 on its surface, radii or durations out of order, or a light rim darker than its dark line.

When the file has an error, rshell uses the built-in tokens, logs a warning, and records the error as "Load tokens.toml" under the Diagnostics panel's recent failed actions. A missing file is not an error.

### Values

| Kind | Form | Example |
|---|---|---|
| Colour | `"#RRGGBB"`, or `"#RRGGBBAA"` where a translucent colour fits (rims, edges, shadows) | `"#FAFAF9"`, `"#0000001F"` |
| Opacity | whole percent, 0 to 100 | `52` |
| Length | px, 0 or more | `14`, `1.5` |
| Fraction | 0 to 1 | `0.27` |
| Duration | whole milliseconds, 1 to 10000 | `260` |
| Curve | `[x1, y1, x2, y2]` of a CSS `cubic-bezier`, with both x values from 0 to 1 | `[0.33, 1.0, 0.68, 1.0]` |
| Spring | `{ omega = ..., damping = ... }`, with omega 0 or more and damping above 0 | `{ omega = 13.0, damping = 5.5 }` |

### Keys

| Table | Keys |
|---|---|
| `[colors]` | `paper`, `paper_tab`, `paper_empty`, `ink`, `ink_2`, `ink_3`, `ink_glass`, `ink_glass_2`, `ink_inverse`, `accent`, `accent_ink`, `selection`, `current_line`, `danger`, `danger_wash`, `success`, `warning`, `terminal`, `terminal_text` |
| `[glass]` | `tint`, `opacity`, `utility_tint`, `utility_opacity`, `hairline`, `rim = { light, dark }`, `edge = { light, dark }` |
| `[paper]` | `edge`, `shadow` |
| `[frost]` | `tint`, `menu_opacity`, `popover_opacity`, `see_through_opacity`, `rim = { light, dark }`, `shadow` |
| `[dark_frost]` | `tint`, `opacity`, `rim = { light, dark }` |
| `[droplet]` | `body`, `underlay`, `gradient = { top, bottom }`, `hover_gradient = { top, bottom }`, `wash`, `tone_wash`, `hover_wash_scale`, `sheen = { inset, opacity, hover }`, `glint = { x, y, opacity, rotation, hover_scale }`, `caustic = { offset, width, opacity }`, `rim_light = { width, top, bottom, hairline }`, `refraction = { inset, opacity }`, `shadow`, `pressed = { width, height, wash_scale, glint_x, glint_y, shadow }`, `disabled`, `sizes = { large, medium, small, pill_min_width }`, `label = { size, icon, gap, spinner, spinner_stroke }` |
| `[fallback]` | `glass`, `utility`, `frost`, `edge`: the solid fills for reduced transparency and high contrast |
| `[radii]` | `chip`, `button`, `field`, `group`, `container`, `minimum` |
| `[spacing]` | `scale` (eight growing steps), `panel_padding` |
| `[motion]` | `micro`, `small`, `medium`, `large`, `hero`, `reduced`, `ease_in_out`, `ease_out`, `overshoot`, `overshoot_soft`, `press_spring`, `tooltip_delay`, `popover = { open, close, seed, trigger_spring, page_blob_opacity, page_fade_end }`, `drag = { slide, settle, spring }`, `dock = { reveal_delay, hide_delay, enter_timeout }`, `marquee = { pause, speed }` |
| `[contrast]` | `darkest`, `lightest`: the range of colours that can show through translucent surfaces |

A `shadow` is `{ key = { sigma, y, color }, contact = { sigma, y, color } }`, and the pressed droplet's `shadow` is one `{ sigma, y, color }` layer.

Some tokens describe things rshell does not draw yet. These are the droplet's layers other than its body and refraction edge, its sizes and pressed state, dark frost, the paper, frost, and droplet shadows, and palette colours such as `selection` and `terminal`. rshell checks them now, and they take effect when those surfaces are drawn.

### Example

```toml
# A warmer accent and rounder panels.
[colors]
accent = "#2A7AE2"
accent_ink = "#1A5FB4"

[radii]
container = 16

# Nothing darker than this ever sits behind the shell, so translucent
# surfaces need less tint for their text to read.
[contrast]
darkest = "#303030"

[motion]
medium = 240
popover = { open = 400 }
```

## How contrast raises the tint

Text keeps its designed colour: `#4B5052` and `#6E7274` on glass, `#2E3436` and `#656769` on frost. Each translucent surface starts at its opacity floor and rises one percent at a time until every ink on it reaches 4.5:1 over the darkest and the lightest backdrop. Controls are checked resting, hovered, focused, and pressed. With the built-in tokens over a black backdrop, glass rises from 52% to 99% and frost from 54% to 93%.

With reduced transparency or high contrast on, each surface is its solid fallback instead. If an ink does not read on that fill, the surface's tint is laid over it until the ink reads. Solid glass `#ECEEF2` gets this treatment, because `#6E7274` reads on it at only 4.18:1.

The pane of workspace miniatures shown while you drag a window keeps thinner frost, `frost.see_through_opacity` (20%), so the window you drag shows through it. Its labels and window titles sit on frost raised like any other, and the pane turns solid with frost.

## `shell.json` appearance settings

| Key | Value | Default |
|---|---|---|
| `glass_opacity` | `"auto"` or a whole percent from 0 to 100 | `"auto"` |
| `frost_opacity` | `"auto"` or a whole percent from 0 to 100 | `"auto"` |
| `min_corner_radius` | `"auto"` or whole px from 0 to 14 | `"auto"` |

`"auto"` follows the token: `glass.opacity`, `frost.popover_opacity`, or `radii.minimum`. The opacity settings are minimums. Contrast raises them as far as the text needs and never lowers them, so a low setting can have no visible effect. `min_corner_radius` is the smallest radius a corner inside a panel takes. Panels keep 16 px of padding, so their contents take this minimum.

```json
{
  "appearance": {
    "glass_opacity": "auto",
    "frost_opacity": 96,
    "min_corner_radius": 4
  }
}
```

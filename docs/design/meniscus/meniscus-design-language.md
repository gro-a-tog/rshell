# Meniscus — a design language for the suite

Working draft v0.2 · 23 November 2026 · Rust + GPUI implementation direction · ‘Meniscus’ remains a working title · grown out of the rcodE mocks

## 0. On one page

- **One rule:** the material of a surface says how often you look at it. Rarely looked at → transparent glass. Worked in constantly → solid paper. The one thing a screen is for → a droplet. Here for a moment → frost.
- **Shapes carry meaning:** circles and pills mean *do the main thing*; rounded rectangles mean *tools*; paper means *work*.
- **Motion carries relationships:** things flow into one another like water. They merge, split, stretch and emerge instead of blinking in and out.
- **Three specimen sheets** accompany this document: foundations, components, and motion (animated). This text explains the reasoning and holds the numbers.
- **Provenance tags:** values marked *(rcodE)* are carried over from the editor mocks and were built and checked there; values marked *(new)* are proposals written for this language and have not been tried in an app yet; rules marked *(new, rshell)* are rshell’s own decisions for its shell surfaces.

## 1. The attention rule

Most interfaces give every surface the same weight. Meniscus assigns material by **attention**: how long eyes rest on a thing, and how often hands touch it. Transparency is a gift to things you barely look at, because they stop competing with the work. Solidity is a gift to things you live in, because they stay crisp and legible for hours.

| Material | Attention it gets | Typical members | How it behaves |
|---|---|---|---|
| Ambient glass | glanced at, almost never touched | status bar, window margins, the strip around the tabs | transparent and blurred; quiet text; asks for nothing |
| Utility glass | scanned, sometimes clicked | sidebars, file trees, navigation lists | glass, but denser so rows stay legible |
| Paper | read or typed into for minutes | editor page, active tab, text inputs, dialogs | opaque, warm white, crisp edge, casts a shadow |
| Droplet | the single thing to do | Run, Save, Add, window close | pill or circle with rich optics (section 4) |
| Frost | exists for seconds | menus, popovers, tooltips, toasts | see-through, blurred, anchored to its source |

### 1.1 How to classify any element

Ask in this order and stop at the first yes:

1. Does it disappear on its own or on the next click (menu, popover, tooltip, toast)? → **frost**.
2. Do eyes rest on it for more than a few seconds, or do hands work inside it (document, input, active tab, dialog)? → **paper**.
3. Is it the main action of this view? → **droplet**.
4. Otherwise it is chrome. If it lists things you pick from → **utility glass**; if it only reports state or frames the work → **ambient glass**.

### 1.2 Budget rules *(new)*

- One paper surface dominates a window. Small paper objects (tabs, inputs, dialogs) are fine, but there is one page.
- At most one or two droplets per view. If everything is a droplet, nothing is.
- Paper never sits directly on paper without a shadow.
- Glass is never stacked on glass (blur on blur is muddy). The only glass over glass is transient frost.
- Keep paper under roughly 60% of the window area, so the glass still reads as the frame around it.

### 1.3 Where this already exists

rcodE is the first application of the rule: the editor page, the tabs and the terminal card are paper; the sidebar, the status bar and the margins are glass; Run and the window close button are droplets; every menu and popover is frost. The sheets show each of those side by side.

## 2. Materials

### 2.1 Glass *(rcodE)*

| Token | Value |
|---|---|
| Blur | Gaussian σ 26 on whatever is behind the window |
| Saturation | ×1.25 after blur |
| Tint | #FAFAF9 at 52% over the whole window |
| Utility layer | extra #ECEEF2 at 27% (sidebar), so lists sit on a denser, cooler surface |
| Rim | inner 1 px white 70%; outer 1 px black 12% |
| Edge between glass areas | hairline pair: black 7% beside white 55% |
| Text on glass | #4B5052 and #6E7274, a step darker than the inks used on paper |

In an application the blur comes from the compositor behind a transparent window (for example KDE’s blur-behind, or the blur of a Wayland compositor such as Hyprland), or from an in-app blur of the application’s own wallpaper layer. Only the window background is glass; content never is.

### 2.2 Paper *(rcodE)*

| Token | Value |
|---|---|
| Fill | #FFFEFC (empty or inactive areas: #F5F3EF; inactive tab: #EAE8E2) |
| Edge | 1 px black 8% |
| Radius | 14 |
| Shadow | σ 16, offset y 10, black 26%, plus σ 3, offset y 1.5, black 20% |
| Tabs | all the same height; the active tab is fused to the page by 8 px concave curves and never grows |

Paper is never translucent. If a paper surface needs to feel lighter, make it smaller, not clearer.

### 2.3 Frost *(rcodE)*

| Token | Value |
|---|---|
| Blur | σ 14 on what is directly behind it, saturation ×1.15 |
| Tint | #F2F7FC at 50% (menus) or 54% (popovers); dark frost #2E3436 at 90% (tooltips) |
| Rim | white 80% plus black 12% (dark frost: white 18% plus black 35%) |
| Shadow | σ 16, y +12, black 20%, plus σ 3, y +2, black 16% |
| Anchoring | a popover opened from a control on a window edge opens inward with a 22×9 nub pointing at the control; the hamburger menu is exempt |

Frost is always readable around itself: you can see what you were doing through it, which is why it may be transparent.

### 2.4 Fallbacks *(new)*

Transparency is decoration, never structure. Every material must degrade to something solid without changing the layout.

| Situation | Glass | Frost | Droplet |
|---|---|---|---|
| Reduced transparency (accessibility) | solid #ECEEF2; sidebar solid #E6E9EE | solid #F6F8FB, same rim and shadow | unchanged (it carries its own body) |
| Power saver or no blur available | keep the tint, drop the blur | keep the tint, drop the blur | drop the backdrop blur, keep layers |
| High contrast | solid, with a 1 px #2E3436 edge | solid, with a 1 px edge | add a 2 px accent-ink edge |

## 3. Shape language

| Shape | Meaning | Radius |
|---|---|---|
| Circle | icon-only main action | h ÷ 2 |
| Pill (stadium) | main action with a label | h ÷ 2 |
| Rounded rectangle | every other control, chips | 8 (chips, small), 9 (buttons), 10 (fields) |
| Control group | segmented controls, button groups | 12 |
| Container | windows, pages, popovers, dialogs | 14 |
| Notebook tab | tabs | 10 on the top corners, 8 for the curves into the page |
| Pill track | a state, not an action (toggle) | h ÷ 2 |

**Concentric rule:** the radius of anything inside a rounded container equals the container’s radius minus the padding between them (14 outside, 6 padding, 8 inside).

**Which shape?** Does it do the main thing here? Droplet. Does it flip a state? Pill track. Is it a tool or a secondary action? Rounded rectangle. Does it hold work? Paper.

A toggle is a pill but not a droplet: it shows a state and does not do the main thing, so it has no sheen or caustic, only its droplet-like knob.

## 4. The droplet

### 4.1 Anatomy *(new, built on rcodE’s Run button)*

Every droplet is the same eight layers, back to front. The numbers match the ‘Anatomy of a droplet’ diagram on the components sheet.

| # | Layer | Value |
|---|---|---|
| 8 | Shadow | σ 6, offset y 5, black 15%, plus a tight contact shadow σ 1.5, y 1, black 13% |
| 1 | Body | white underlay 40%, then a vertical gradient white 88% → 52% (hover 94% → 60%) |
| 2 | Accent wash | accent at 24% (danger and success 14%; neutral none) |
| 3 | Sheen | top half, inset 2 px, white 62% fading to 0 (hover 80%) |
| 4 | Glint | small tilted ellipse at about 27% across and 30% down, radial white 95% → 0, rotated −10° |
| 5 | Caustic | a bright crescent 3.4 px above the lower edge, 1.8 px, white fading 0 → 90% → 0 along its length |
| 6 | Rim light | 1.25 px stroke, white 98% at the top-left to 28% at the bottom-right, plus an outer hairline black 13% |
| 7 | Refraction edge | a 1 px ring inset 1.75 px in the accent-ink colour at 12% |

Label and icon sit on top: 13 px bold in the tone’s ink, icon 16 px, 8 px gap.

### 4.2 Sizes, tones and states

|  | Values |
|---|---|
| Sizes | L 40 (pill min width 128), M 32, S 24 tall; circles are the same heights |
| Tones | accent (default), neutral, danger, success; ink is accent-ink #1A5FB4, #2E3436, #C01C28, #1B7D3B |
| Rest | as in 4.1 |
| Hover | sheen and body brighter, glint 15% larger, wash +15% |
| Pressed | squashes to 104.5% wide and 93% tall about its bottom centre; wash ×1.6; glint slides 1.5 px right and 2 px down; shadow shrinks to σ 4, y 2, 10% |
| Focus | 2 px accent ring at 65% with a 3.5 px gap, plus a softer 2 px ring at 18% with a 6 px gap |
| Disabled | 50% opacity, no sheen, glint or caustic |
| Loading | the label is replaced by a 13 px spinner (arc, 1.8 px) in the tone’s ink; see motion study 6 |

### 4.3 Similar to, but not the same as, Apple’s Liquid Glass

Ideas we share, as publicly described: a translucent control that sits on top of content, a light rim, a highlight that gives the surface depth, and shapes that morph into one another. Where Meniscus deliberately differs:

1. **Material follows attention, not the platform.** Only the main action and transient surfaces get the rich treatment. Working surfaces are paper, and ambient surfaces are plain glass.
2. **Droplet optics, not a lens.** The cue is a water droplet resting on paper: a small glint at the top-left, a thin refraction edge, and a bright caustic crescent on the *lower* lip, where light focuses through a drop. There is no live refraction of the backdrop.
3. **Warm paper highlights.** Highlights are white with a paper-warm cast and the accent shows through the body as a wash, so the button reads as tinted water, not clear glass.
4. **Surface-tension motion.** Controls squash, stretch, merge and split with a visible neck (section 6), instead of only fading and scaling.
5. **Static-safe.** The whole look is built from gradients and strokes, so it renders in any toolkit and renderer; blur and shaders improve it but are not required.
6. **Paper beside glass.** The solid, shadowed paper next to glass is the signature of the suite; a glass-only interface would lose it.

## 5. Colour, type, icons and depth

### 5.1 Colour *(rcodE)*

| Role | Value |
|---|---|
| Paper / paper tab / empty paper | #FFFEFC / #EAE8E2 / #F5F3EF |
| Ink (on paper) | #2E3436, #656769, #939799 |
| Ink (on glass) | #4B5052, #6E7274 |
| Accent / accent ink | #3584E4 / #1A5FB4 |
| Selection / current line | #D4E3F6 / #F1F6FC |
| Danger / success / warning | #C01C28 (wash #F8E3E4) / #1B7D3B / #9A5F10 |
| Terminal | #242424 with #E4E4E0 text |

Rules: accent is used for *the thing you can act on or the thing that is selected*, never for decoration; **tint on tint** is avoided (a danger wash is never placed on an accent surface); colour is never the only signal (selected rows also hug and go bold; errors also get an icon).

### 5.2 Type and icons

UI text is Cantarell (or the platform UI font): 15 px bold titles, 13 px body and labels, 12 px captions, 11 px micro captions. Code is JetBrains Mono 12.5 px on a 21.5 px line. Icons are Lucide at 1.6 px stroke with round caps and joins, drawn at their native sizes (10–16 px). Weight marks state: bold means active or selected.

### 5.3 Depth, back to front *(rcodE)*

1. Ground: the wallpaper or desktop.
2. Glass: the window, ambient and utility.
3. Paper: pages and tabs, lifted by shadow.
4. Droplets: controls floating on glass or paper.
5. Frost: transient layers, always on top, with the largest shadow.

Spacing steps: 4, 6, 8, 10, 12, 14, 18, 24. Hit targets are at least 28 px, ideally 32.

## 6. Motion language

### 6.1 Principles

1. **Continuity.** Nothing blinks. A thing that appears comes from somewhere; a thing that leaves goes somewhere.
2. **Surface tension.** Things that belong together join with a neck; things that separate let go with one.
3. **Leading edge first.** A moving object stretches: its front accelerates before its back.
4. **Behind glass.** Objects that pass behind glass are blurred and dimmed by it, never clipped (this is how rcodE’s mode switch works).
5. **Motion explains a relationship.** If you cannot say what a movement tells the user, remove it.
6. **Interruptible.** Every animation can reverse from its current state at any moment.
7. **Quiet by default.** Paper does not animate on its own; it only follows what the user does.

### 6.2 Tokens *(new)*

| Token | Value |
|---|---|
| Durations | micro 90 ms · small 160 ms · medium 260 ms · large 420 ms · hero 600 ms |
| Ease in-out | cubic in-out, cubic-bezier(0.65, 0, 0.35, 1) |
| Ease out | cubic out, cubic-bezier(0.33, 1, 0.68, 1) |
| Ease out with overshoot | s(u) = 1 + (k+1)(u−1)³ + k(u−1)²; k = 1.1 gives a 4.5% overshoot, k = 0.8 gives 2.4% |
| Spring (press release) | ω = 13 rad/s, damping 5.5 per second (damping ratio about 0.39) |

The motion sheet runs roughly three times slower than a shipping app so that each step is readable. In an app, scale its times by about one third and keep the shapes of the curves.

### 6.3 The six studies

The numbers below are exactly what the motion sheet does. Studies 1–6 are *(new)* except the sliding-behind and merging of buttons, which was designed for rcodE’s sidebar switcher.

| Study | What happens |
|---|---|
| 1. Press | Squash to 104.5% wide and 93% tall about the bottom centre in 120 ms (ease out). Release with the spring: scale = (1 + 0.045·q, 1 − 0.07·q) where q = e^(−5.5t)·cos(13t); the first overshoot swings to about −29% of the squash, so the button briefly stands slightly narrower and taller. A ripple ring leaves the touch point (radius 3 → 65 px over 1.1 s, white stroke fading from 90%). |
| 2. Merge and split | Two circles (48 px) move from 180 px apart to 40 px apart over 1.0 s (cubic in-out), hold 1.2 s, then separate over 1.0 s. While moving they are drawn as blobs through a blur (σ 6.5) followed by an alpha threshold (×24, −10), which creates the neck. The crisp droplets crossfade to blobs over 0.15 s before moving and back after. Icons stay crisp on top. |
| 3. Emerge | A popover starts as a 24 px circle at the top centre of its button, grows to full size in 0.7 s (ease out, k 1.1) while rising 20 px clear of the button, and is joined to the button by a neck. At the end it crossfades (0.15 s) to the crisp frosted popover and its content fades in over 0.35 s. Return takes 0.65 s (cubic in-out) after the content fades out. The button stays crisp on top throughout. |
| 4. Stretch | A toggle knob is a rounded rectangle between two independent edges. The leading edge follows cubic in-out of u × 1.18; the trailing edge follows cubic in-out of (u − 0.18) ÷ 0.82; travel takes 0.5 s. The accent track fills to the knob’s leading edge plus 4 px and fades out when the knob returns. |
| 5. Flow | A selection is one rounded rectangle (radius 8, white 82%, accent border 38%). Each move takes 0.7 s after a 0.5 s hold. The leading edge uses cubic out of u × 1.25 (it arrives at 80% of the time); the trailing edge uses cubic in-out of (u − 0.2) ÷ 0.8 (it starts 20% late). The right edge re-hugs the new row’s text. Row text crossfades between normal and bold-accent by how much of the row the selection covers. |
| 6. Pending | The droplet contracts from 150 to 48 px wide in 0.5 s (cubic in-out) while its label fades in 0.25 s. A spinner arc appears and turns 360° per 0.8 s. On completion the droplet expands over 0.5 s (ease out, k 0.8), shows a check and ‘Done’ in success ink, and a success-ink ripple grows from 24 to 80 px over 0.8 s. |

### 6.4 Choreography rules

- Stagger siblings by 30–50 ms and let the leader go first.
- Objects passing behind a glass element are blurred (about σ 3) and the glass shows a frosted backing (white 50%) while they do. In rcodE’s mode switch the Outline and Plugins buttons slide behind the status cluster this way before merging into the sidebar switcher.
- On paper, animate only transform and opacity. Geometry (width, height, radius) animates only on droplets, selections and blobs.
- Budget *(new)*: at most three blobs in a merge at once; run the blur-and-threshold step only while a merge or emerge is moving, at half resolution; if a frame takes longer than about 8 ms, fall back to a plain morph of width, height and radius with no neck.

### 6.5 Reduced motion

Replace every study with a 120 ms crossfade between its end states. No squash, stretch, ripple or neck. The pending state shows a static arc and a label instead of a spinning one.

## 7. Component catalogue

| Component | Material | Shape | Motion |
|---|---|---|---|
| Window | glass | r 14 | none |
| Sidebar | utility glass | rows hug when selected | slides in with the page shift; selection flows |
| Status bar and chips | ambient glass | chips r 8 | chips can slide behind glass and merge into a switcher |
| Page, editor | paper | r 14 | scroll only |
| Tab | paper | notebook tab | active tab fuses to the page; reordering lets tabs flow past each other *(new)* |
| Primary action | droplet | pill or circle | press, loading, success |
| Secondary action | glass (or paper) | rounded rectangle r 9 | fill changes only |
| Ghost icon button | none until hover | r 9 | fill fades in |
| Segmented control | glass r 12 with a droplet slider | active segment is a mini droplet | the slider stretches like a knob *(new)* |
| Toggle | pill track with a droplet knob | pill | stretch (study 4) |
| Checkbox, radio | r 5 square; circle with a droplet dot | — | the dot grows from the centre *(new)* |
| Slider, progress | pill track, droplet thumb or flowing highlight | pill | the thumb stretches while dragged; the highlight flows *(new)* |
| Text input | paper | r 10 | the focus ring grows in from the edge |
| List and tree rows | utility glass | selection hugs; folder hover is full width | selection flows (study 5) |
| Menu, popover | frost | r 14, nub when anchored to an edge | emerges from its control (study 3) |
| Tooltip | dark frost | r 8 | 90 ms fade with a 4 px rise *(new)* |
| Toast | frost | pill | rises from the bottom edge and leaves the same way *(new)* |
| Dialog | paper over dimmed glass | r 14; the answer is a droplet | grows from its trigger when it has one *(new)* |

### 7.1 Shell surfaces *(new, rshell)*

A desktop shell has surfaces an editor does not: a bar that never closes, a dock, an on-screen display, notifications and a greeter. Each rule below applies the attention rule to one of them.

- **Dock.** The persistent dock is utility glass. It is frost only when it is revealed from the screen edge, because then it exists for seconds. *(new, rshell)*
- **On-screen display.** The OSD is a single-line frost pill under the bar. An error uses the danger tone, danger ink with an icon, never colour alone. The pill is 40 px tall with a radius of half its height, hugs its line up to 480 px, and hangs 8 px under the bar, centred on the bar’s output. It carries the frost rim. A failure’s pill takes frost raised until the danger ink reads on it, because red has no darker ink to take. It slides out from behind the bar’s glass in small time, 160 ms, and leaves the same way. A new message replaces the old one in place, and under reduced motion the pill crossfades for 120 ms. It takes no keyboard focus and no pointer input. *(new, rshell)*
- **Notifications.** Notifications stay frost cards, rounded rectangles at r 14 rather than pills, because they carry more than one line. *(new, rshell)*
- **Panels with fields.** A long-lived panel that holds fields, such as Settings, keeps its frost and uses ghost controls on it. A ghost control has no fill until hover, so its text sits on the frost and glass is never stacked on glass. *(new, rshell)*
- **Menu pages.** A page of the system menu, such as Settings or Clipboard history, emerges inside the menu’s one frost surface instead of opening a surface of its own. It grows from its control as a blob of that control’s focused fill at 35%, which thins out as the page settles, and its content has faded in by 85% of the emerge. Under reduced motion the page crossfades for the whole 120 ms. *(new, rshell)*
- **Greeter.** The greeter is a paper card on glass, or on the wallpaper when no glass is drawn. People type into it, so it is paper. *(new, rshell)*
- **Workspace drag pane.** While a window is dragged, the strip of workspace miniatures under the bar is see-through frost at 20%, because the compositor draws the dragged window below it. Its labels and window titles sit on frost, where their text reads by the contrast rule below, and the strip turns solid with frost when transparency is off. *(new, rshell)*
- **Blur.** The blur radius and saturation belong to the compositor (Hyprland’s `decoration:blur`). rshell asks for blur or no blur and never sets a radius. *(new, rshell)*
- **Keyboard.** The bar stays out of Tab order. It is glanced at, and its panels also open from compositor shortcuts bound to `rshell launcher` and `rshell settings`. *(new, rshell)*
- **Contrast.** Glass and frost stay thin. A surface’s tint opacity rises only until the darkest ink, `#2E3436`, reaches 4.5:1 on it over the worst backdrop. Text keeps its designed ink where that reads. Where it does not, primary text takes the darkest ink and secondary text takes its surface’s primary ink, so the two then differ by size and weight alone. This departs from section 8, which raises the tint for every ink: that made frost 93% opaque and the bar 99%, and hid the blur. Two things are handled on their own. A failure written in the danger ink has no darker ink to take, so its frost rises until the red reads. A small accent mark on a control, such as the dock’s running dot, keeps the accent where it stands out at 3:1 and takes the darkest ink where it does not. Where rshell cannot know what is behind a surface, it assumes black to white, or the narrower range the token manifest names. When transparency is off, the tint is laid over the solid fallback instead, as far as the darkest ink needs. Control text is checked in every enabled state. A user’s opacity setting is a minimum. Contrast can raise it, and nothing lowers it. *(new, rshell)*
- **Measured backdrop.** rshell draws the wallpaper itself. Where it can prove that only the wallpaper is behind a surface, the worst backdrop is the wallpaper’s own colours there: the least and the greatest red, green and blue of every pixel, never an average, widened by what the compositor’s blur does to colours besides averaging them. The tint rises only as far as those colours need, and text keeps its designed ink wherever that reads over them. The proof holds while no window on a visible workspace and no drawn layer surface below the surface touches its rectangle, grown by the reach of the blur. The reach is 3·(size+1)·(2^passes − 1) + 2·2^passes px from Hyprland’s `decoration:blur:size` and `decoration:blur:passes`: 31 px at Hyprland’s defaults and 0 with blur off. With `decoration:blur:xray` on, the blur mixes in only the wallpaper, so only what lies under the surface itself counts. In every other case, and whenever rshell cannot know what is behind a surface, the surface keeps the assumed backdrop. The token manifest can turn the measuring off for every surface. *(new, rshell)*
- **Backdrop changes.** When a surface moves between the measured and the assumed backdrop, its tint follows over the medium duration (260 ms) on ease in-out, and as the 120 ms crossfade under reduced motion. The proof is about where the compositor has settled its windows, which rshell reads every 250 ms and after every compositor event. While the compositor animates a window across a surface, or for up to 250 ms plus the fade after a window moves, the tint can lag. *(new, rshell)*
- **Corners.** A corner inside a panel follows the concentric rule of section 3 with a minimum of 6 px. Panels keep 16 px of padding, so their contents take the minimum unless the user sets another. *(new, rshell)*

## 8. Accessibility and fallbacks

- **Contrast:** text on glass must reach 4.5:1 against the *worst* backdrop under it, not the average. If a user wallpaper breaks that, raise the tint opacity of the surface until it holds *(new)*.
- **Focus:** droplets use the two-ring focus in 4.2; rounded rectangles a 2 px accent ring at 60% with a 3 px gap; inputs an accent border plus a 3 px ring at 35%.
- **Targets:** at least 28 px, 32 px preferred.
- **Modes:** reduced transparency, reduced motion, high contrast and power saver map to section 2.4 and section 6.5. If an app has a power-saver mode, tie glass blur to it.
- **Colour is never the only signal:** selection also hugs and goes bold; errors also carry an icon.
- **Keyboard:** every droplet and control is reachable by Tab; Enter or Space activates; Escape closes frost and returns focus to its source.
- **Assistive technology:** every custom control exposes a role, a name and its state.

## 9. Building Meniscus in Rust + GPUI (suite implementation direction)

The suite now targets Rust 2024 and GPUI. Keep the attention/material rule and the existing numeric tokens as the design specification; Qt Quick examples are historical prototypes, not a required runtime or portable API. For the initial crate implementation, evaluate the pinned GPUI Kit 0.9.0 family used by rshell, and verify the resolved GPUI package identity in Cargo.lock before combining components.

### 9.1 Ownership and dependency rules

Define immutable typed theme tokens (colors, spacing, radii, opacity, shadows and motion) independently of GPUI. GPUI view entities own interactive state, focus and rendering; domain/application structs remain plain Rust. A root theme provider resolves mode and accessibility overrides and exposes read-only values to views. The suite will now build a reusable meniscus-gpui crate as a dedicated first consumer-facing library. Keep its API intentionally small and ensure the launcher consumes it directly; validate the same components in rshell before widening the stable surface.

### 9.2 Surfaces, compositor and rendering

| Meniscus element | GPUI-oriented implementation and verification |
|---|---|
| Ambient / utility glass | Draw translucent tint, rims and content in GPUI. Background blur depends on compositor support; test Hyprland layer-shell behavior rather than claiming GPUI blurs wallpaper. |
| Paper | Use an opaque GPUI surface with the exact color, edge, radius and two-stage shadow tokens. Text input always uses paper. |
| Frost | A short-lived GPUI overlay/entity with focus scope, anchor geometry and a solid non-blur fallback. Hide on Escape and restore proper focus. |
| Droplet | Compose the eight visual layers using ordinary GPUI elements or a dedicated custom paint path only where necessary. Distinguish hover, pressed, focused, disabled, loading. |
| Selection / row | Use stable result IDs, a clear selection backdrop, bold label, keyboard action dispatch and scroll-to-selection; never key selection solely by row index. |
| Motion | Drive interruptible presentation state from a held entity/task. Profile any custom gradient/shader work, avoid animation requirements in the first functional vertical slice. |
| Wayland overlay | Treat layer-shell output selection, exclusive-zone and keyboard interactivity as platform integration requiring a real compositor test. A normal GPUI window is not proof of layer-shell support. |

### 9.3 Interaction contract

Use GPUI focus handles and key contexts. Preserve normal text input, IME composition, selection and clipboard behavior. Map navigation and activation to explicit actions rather than intercepting every key globally. A closed popup or launcher must stop receiving input; use compositor focus restoration and verify it with actual keyboard tests.

### 9.4 Token source and portability

Keep a human-reviewed token manifest (for example tokens.toml) with stable semantic names. rshell reads an optional `tokens.toml` beside its `shell.json` that overrides any token by its semantic name and is validated against this document’s rules. Apps can embed or consume the same values through Rust data types; any generated code must be reproducible and checked in or regenerated during a documented build step. No Qt dependency, QML module, Qt shader effect or JavaScript engine is required by the GPUI suite.

### 9.5 Release gates and performance

Check dark/light backgrounds, 4/3 and 5/3 scales, blur disabled, high contrast, reduced transparency, reduced motion and user-selected fonts. Screenshots are design evidence only: acceptance also requires keyboard navigation, screen-reader metadata where supported, correct focus cleanup, and measured cold-start and input latency on actual hardware. A solid fallback is mandatory if background blur is unavailable.

### 9.6 First two consumers

rshell remains the practical GPUI/material reference. The standalone launcher is a second consumer: opaque query paper, utility-glass results, clear selected row, optional frost feedback and no mandatory hero animation. Keep launch and stdin-picker semantics separate from presentation. Publish an initial meniscus-gpui crate with stable tokens, paper and glass surfaces, a field, selectable rows and a small focusable picker container; extract additional components only after concrete demand.

## 10. Do and don’t

**Do**

- Decide the material from the attention rule before choosing colours.
- Let one droplet be the loudest object on screen.
- Use paper for anything people read or type into for minutes.
- Make transient things anchored, and let them leave the way they came.
- Keep layout identical across fallbacks.

**Don’t**

- Don’t make working surfaces translucent to look modern.
- Don’t use a droplet for a secondary action, a toggle, or a toolbar full of icons.
- Don’t stack glass on glass, or paper on paper without a shadow.
- Don’t animate paper for decoration, and don’t run motion that explains nothing.
- Don’t rely on blur being available.

## 11. Open questions and next steps

1. **Name.** ‘Meniscus’ is only a placeholder.
2. **Dark theme** is not designed. It needs a decision on what paper becomes at night and how glass tints, while droplets likely keep their light body.
3. **App identities:** a fixed language with one accent hue per app, while danger, success and warning stay constant.
4. **App icon language:** a rounded square with a droplet glint, or something more distinct.
5. **More components:** tables, trees with drag and drop, sub-menus, date pickers, a notification centre.
6. Build and verify a small Meniscus GPUI reference kit: theme tokens, paper, utility glass, droplet and focused picker field first.
7. **Real-wallpaper contrast tests** for glass text, and a check that the small (S 24) droplet stays legible.

## Appendix: the specimen sheets

| File | Contents | Notes |
|---|---|---|
| meniscus_1_foundations.svg | the attention rule, shape language, tokens | 1600×1270, 135 KB, no SVG filters |
| meniscus_2_components.svg | droplets and their anatomy and states, rounded rectangles, controls, paper surfaces, frost and dialog | 1600×1770, 262 KB, no SVG filters; popover backdrops are pre-blurred images |
| meniscus_3_motion.svg | the six motion studies, looping | 1600×960, 197 KB, SMIL; uses one blur-and-threshold filter for the merge and emerge studies; needs a browser to play |

Original specimen provenance: all three SVGs parsed as XML; the two static sheets rendered in resvg and the historical Qt SVG renderer; the motion sheet was inspected as still frames at ten points. This does NOT establish GPUI visual parity. The existing sheets remain design references and are not GPUI components.

## Appendix B: legacy Qt prototype, migration status and GPUI checks

Historical reference only: the earlier meniscus_qt_kit.zip contained Theme.qml, DropletButton.qml, RectButton.qml, Toggle.qml, demo.qml and test_kit.py. Its previous headless Qt 6.12 interaction tests are evidence for the original visual prototypes, not validation of the Rust/GPUI implementation.

| Status | Meaning |
|---|---|
| Preserved | Material taxonomy, color/radius/motion values, three SVG specimen sheets and the Qt prototype test observations. |
| Superseded | The Qt Quick module layout, Theme.qml as canonical token source, MultiEffect, ShaderEffectSource, Popup.Item and Qt-specific animation lifecycle. |
| Planned GPUI equivalents | Plain Rust theme tokens, GPUI entities/components, compositor-aware overlays, explicit focus/action contexts and optional custom paint/shaders after profiling. |
| Not yet verified | GPUI equivalence of droplet rendering, blur behind layer-shell windows, GNOME/KDE/Hyprland portability, reduced-motion behavior and accessibility on the actual target. |

## Appendix C: launcher specimen checklist

Launcher default: centered compact picker on the focused display; immediate paper query focus; utility glass for results; distinct selected row and scroll feedback; legible empty/error states; Escape dismisses cleanly. Compare at 4/3 and 5/3 scale over bright and dark wallpaper and with blur disabled. Avoid treating any static SVG or screenshot as a functional test.

Implementation notes: GPUI Kit 0.9.0 is a project baseline, not a claim that its stock window API already exposes the necessary Wayland layer-shell protocol. Validate that integration explicitly and keep a normal-window diagnostic path separate from shipping acceptance.

# rshell Human Interface Guidelines

These guidelines say how rshell surfaces open, close, take focus, give feedback, and use words. They apply [Meniscus](meniscus/meniscus-design-language.md), rshell's design language, to a desktop shell. Meniscus holds the values for material, shape, colour, type, and motion. This document holds the behaviour.

Every entry has one of two statuses:

- **Rule** binds. A Meniscus section or a recorded owner decision supports it, and the entry cites which. "§" cites a section of `meniscus-design-language.md`, and D1 to D5 cite the owner decisions below.
- **Proposal** does not bind. It goes beyond Meniscus and the owner decisions, and it waits until the owner adopts it. Don't build a proposal before then.

Where this document and Meniscus disagree, Meniscus wins, and this document needs a fix.

The entries come from the design review of 30 November 2026, which studied v0.3.5. A "Today" line names the function, type, or file where rshell 0.4.0 breaks the entry.

## Owner decisions

The owner recorded D1 to D4 on 30 November 2026. D5 is the working scope set the same day. It stands until the owner changes it.

- **D1.** Glass and frost stay thin. A surface's tint rises only until the darkest ink reads on it at 4.5:1, and text whose designed ink would not read there takes a darker ink. The owner changed this on 2026-11-30: the first rule, which never changed a text colour, made frost 93% opaque and the bar 99%.
- **D2.** Concentric radii are derived: the inner radius is the outer radius minus the padding, with a minimum of 6.
- **D3.** Shell surfaces:
  - The persistent dock is utility glass, and frost only with edge reveal.
  - The OSD is a single-line frost pill under the bar, in the danger tone for errors.
  - Notifications are frost cards, not pills.
  - Long-lived panels with fields use ghost controls on frost.
  - The greeter is a paper card on glass or on the wallpaper.
  - The blur radius belongs to the compositor.
  - The bar stays out of Tab order.
- **D4.** Tokens are editable in `~/.config/rshell/tokens.toml`, and Settings has controls for glass opacity, frost opacity, and the minimum corner radius. Contrast wins over a user's opacity.
- **D5 (working scope).** Ideas beyond Meniscus are not built until the owner picks them. The work in progress covers what Meniscus and D1 to D4 already specify: the OSD pill with readable errors; frost shadows, rims, and the nub; the control shapes (toggle, segmented control, ghost button, selection hug, and focus ring), with "selected" separate from "focused"; and three defects. Those defects are the clipped dock tooltip, tooltips that stay after their trigger opens a surface, and a toast body cut without an ellipsis.

## 1. Attention and materials

### 1.1 Pick the material by the attention rule, then the colour

**Rule.** §1, §1.1, §1.2, §7; D3.

Classify each element with the questions in §1.1 before you choose a colour. In the shell:

| Element | Material |
|---|---|
| Bar | ambient glass |
| Persistent dock | utility glass, frost only with edge reveal |
| System menu, popovers, menus | frost |
| Tooltips | dark frost |
| Notification cards, the OSD pill | frost |
| Settings and other long-lived panels with fields | ghost controls on frost |
| Text inputs, such as the launcher query | paper |
| Greeter | a paper card on glass or on the wallpaper |

- **Why.** Material is Meniscus's main signal. It tells people how much to look at a thing.
- **Do.** Put rows directly on frost, and show selection with a hug.
- **Don't.** Stack glass on glass (§1.2).
- **Today.** `Dock::palette` (`src/ui/dock/view.rs`) draws the persistent dock as utility glass with the glass rim, and as frost with the frost rim when it is revealed from the screen edge. Its tiles are still bordered `materials::control` boxes, which puts glass on the dock's glass until they become ghost tiles. A dock revealed from the screen edge stays while the pointer is on it and hides 250 ms after the pointer has left its surface, from a tile, from the padding, or through the top edge (`Dock::set_pointer_over`).

### 1.2 Keep the material thin, and darken text that would not read

**Rule.** §2.4, §8; D1, D4.

Transparency never carries information. A surface's tint rises until the darkest ink, #2E3436, holds the contrast in 11.1 on it, and no further. Text keeps its designed ink where that reads. Where it does not, primary text takes the darkest ink and secondary text takes its surface's primary ink. A user's opacity setting never lowers the tint below that point.

- **Why.** Wallpapers are arbitrary, and the material is the main signal. Holding every designed ink over any backdrop needs frost at 93% and glass at 99%, which hides the blur. Holding only the darkest ink needs 63% and 62%.
- **Do.** Tell primary from secondary text by size and weight, so they still differ when both take one ink.
- **Don't.** Raise a tint to carry a lighter ink, or read a lighter ink straight from the palette.
- **Today.** `Tokens::text` (`src/theme/tokens.rs`) holds the ink of each text role, and `materials::bar_inks` and `materials::frost_palette` hand them to views. A failure written in the danger ink is the exception: its surface draws with `Tokens::for_failure`, whose frost rises until the red reads.

### 1.3 Give frost its shadow and rims

**Rule.** §2.2, §2.3, §5.3; D5.

Frost draws the two-stage shadow (σ 16, y +12, black 20%, plus σ 3, y +2, black 16%), a white 80% inner rim, and a black 12% outer rim. Paper draws its edge and shadow from §2.2.

- **Why.** Without a shadow, the system menu almost vanishes over a bright wallpaper.
- **Do.** Draw the shadow and both rims on every frost surface.
- **Don't.** Stand in for them with one 1 px border.
- **Today.** `Emerge::panel` (`src/ui/emerge/view.rs`) draws the shadow and both rims with `materials::FrostDepth` for the system menu and its pages, the launcher, clipboard history, the overview panel, and the notification card. Each of those layer surfaces is larger than its card by the room the shadow needs: 32 px at the sides, 20 px above, and 44 px below, as far as the output reaches. A panel that opens upward from the dock keeps the 44 px under its card as well, so its surface reaches over the dock's. The OSD pill (`src/ui/osd/view.rs`) draws them too: its surface starts at the bar's bottom edge and keeps 32 px at the sides and 44 px below. The dock (`src/ui/dock/view.rs`) and the tooltip (`src/ui/tooltip/view.rs`) draw both rims of their material with `materials::rimmed` and no shadow, and no paper surface draws its shadow.

### 1.4 Leave the blur to the compositor

**Rule.** §2.1, §9.2, §10; D3.

rshell draws tint, rims, and shadows, and it may ask the compositor to blur a region, as `src/services/popup_blur.rs` does. The compositor owns the blur radius. Every surface stays legible with blur off.

- **Why.** Blur depends on compositor support, and Meniscus forbids relying on it.
- **Do.** Check each surface with blur turned off.
- **Don't.** Set a blur radius from rshell.

### 1.5 Derive inner radii from the container

**Rule.** §3; D2, D4.

An inner radius is the container's radius minus the padding between them, and never less than the minimum corner radius. The minimum is 6 unless the user changes it in Settings.

- **Why.** Concentric corners keep nested shapes parallel.
- **Do.** A 14 container with 6 padding holds an 8 radius.
- **Don't.** Hard-code an inner radius.

## 2. Hierarchy and the droplet budget

### 2.1 Spend droplets only on the main action

**Rule.** §1.1, §1.2, §4, §10.

A droplet marks the main action of a view, and one droplet is the loudest object on screen. A view has at most two. Secondary actions, toggles, and toolbars never get one, and a surface without a main action has none.

- **Why.** "If everything is a droplet, nothing is" (§1.2).
- **Do.** One "Unlock" droplet on the greeter.
- **Don't.** Two "Apply" droplets for two alternative actions on one page.
- **Today.** `wallpaper_page` (`src/ui/settings/view.rs`) has "Apply Static" and "Apply Slideshow", and every Settings page ends in its own `primary_control`. `primary_control` draws a flat pill without the layers in §4.1, so it cannot be the loudest object.

### 2.2 Give each state its own signal

**Rule.** §3, §5.1, §6.3, §7, §8; D5.

| Meaning | Signal |
|---|---|
| On or off | toggle: a pill track with an accent fill and a droplet knob |
| One of a few, chosen | segmented control: the active segment is a mini droplet |
| Selected row | hug: white 82%, accent border 38%, bold accent-ink label, r 8 |
| Keyboard focus | a ring with a gap (4.3) |
| Failed | danger ink and an icon, never accent |

- **Why.** Colour is never the only signal, and accent means "act on this" or "selected" (§5.1). When one style means selected, on, open, focused, and failed, people cannot tell which.
- **Do.** Show the selected Settings page with a hug and the keyboard position with a ring.
- **Don't.** Use the focus style to show that something is selected or on.
- **Today.** No call site draws the focus style for another meaning. `quick_controls` (`src/ui/system_menu/view.rs`) shows the power profile in use with the hug on a list row, not as a segmented control, and `bar_trigger` (`src/ui/emerge/view.rs`) shows an open trigger with the hug until 2.6 is decided.

### 2.3 Use one type scale, with bold for active

**Rule.** §5.2.

Titles are 15 px bold, body text and labels 13 px, captions 12 px, and micro captions 11 px. Bold means active or selected.

- **Why.** One scale gives every surface the same reading order.
- **Do.** The date as a 15 px bold title.
- **Don't.** A 22 px title, or a window title that is always semibold.
- **Today.** `impl Render for SystemMenu` sets the title to 22 or 17 px, `interactive_control` (`src/theme/materials.rs`) renders labels at 12 px, `render_title` (`src/ui/bar/view.rs`) is always semibold, and `impl Render for Greeter` uses `text_2xl`. Proposed addition 10 would allow a display size on the greeter.

### 2.4 Write labels in sentence case, without colons

**Proposal.**

- **Do.** "Keep awake", "Log out…", "Fit".
- **Don't.** "Clipboard History", "Confirm Log Out", "Fit:".
- **Today.** `show_clipboard_history` (`src/ui/shell/clipboard.rs`), `quick_controls` and `shortcuts_and_tray` (`src/ui/system_menu/view.rs`), and `wallpaper_page`.

### 2.5 Prefer Cantarell, and keep tabular figures

**Proposal.** Use Cantarell when it is installed, then `system-ui`, and consider bundling it, since it is OFL. Keep `materials::tabular_numbers` for numbers. Where `system-ui` resolves to Liberation Sans, the shell looks generic beside the specimens.

### 2.6 Show an open trigger with a pressed fill

**Proposal.** The trigger of an open popover keeps a pressed fill, and the popover's nub points at it. It loses today's accent border.

## 3. Opening, dismissal and focus return

### 3.1 Open a transient surface from its source, and close it the same way

**Rule.** §2.3, §6.1, §6.3, §7, §10; D5.

A popover emerges from its trigger and returns into it (study 3). A popover anchored to the bar opens inward with a 22×9 nub that points at its trigger.

- **Why.** A thing that appears comes from somewhere (§6.1), and the nub ties a popover to its control (§2.3).
- **Do.** Emerge from the clock, with the nub over it.
- **Don't.** Float a card under the bar with nothing tying it to its trigger.
- **Today.** `src/ui/emerge/view.rs` emerges from the trigger, and the settled popover carries the nub under the centre of its bar control, or over it when it opens upward from the dock. The nub stays on the straight part of the popover's edge, so it stops 25 px short of a corner. The emerge itself draws a neck in place of the nub, and its blob has no shadow or rims.

### 3.2 Close frost with Escape or a click outside

**Rule.** §1.1, §8, §9.2.

Escape closes frost, and so does the next click outside it.

- **Why.** Frost exists for seconds (§1).
- **Do.** Close the system menu on Escape.
- **Don't.** Make a button the only way to close a popover.

### 3.3 Return focus to where it came from

**Rule.** §8, §9.3.

When frost closes, keyboard focus returns to its source, such as the window that had it. Inside a surface, Back returns focus to the control that opened the page.

- **Why.** A closed popup must stop receiving input (§9.3).
- **Do.** Open a surface with a key, close it with Escape, and type. The text lands in the previous window. Check this in `verify-rshell` with its virtual keyboard.
- **Don't.** Leave keyboard focus on a closed surface.

### 3.4 Give frost no permanent close button

**Proposal.** Escape, a click outside, and the trigger close frost, so frost has no close X. A notification card's X appears on hover only. Inside one surface, Back goes up a level and Escape closes the whole surface.

- **Today.** `impl Render for SystemMenu` draws the `close-system-menu` X, and `impl Render for ToastView` draws a permanent `notification-toast-close` X.

### 3.5 Keep one transient surface per output

**Proposal.** Opening a transient surface closes the others on the same output.

## 4. Keyboard and focus rings

### 4.1 Reach every control with Tab

**Rule.** §8, §9.3; D3.

In a surface with keyboard focus, Tab reaches every control, and Enter or Space activates it. The bar stays out of Tab order.

- **Why.** People who use the keyboard need every control (§8).
- **Do.** Make each Settings toggle a focusable control.
- **Don't.** Draw an on/off row as text that the keyboard cannot reach.
- **Today.** Every surface that takes the keyboard follows this. The system menu's surface moves focus on Tab (`impl Render for SystemMenu`), which covers Settings and the other menu pages, and `OverviewPanel` (`src/ui/overview/view.rs`) and `ClipboardHistoryWindow` (`src/ui/clipboard/view.rs`) do the same. `LauncherView` moves focus itself, from the query through every row and back, because its list draws only the rows in view. In the launcher and the clipboard history the selection follows the row that has the keyboard, the arrow keys move both, and typing on a launcher row goes to the query. A control that takes the keyboard outside the visible part of its scrolling container is scrolled into view: `controls::reveal_focus` does it for the Settings pages, the menu's own pages, the overview's list, and the clipboard history, and the launcher scrolls its own list. `sync_dock` (`src/ui/dock/view.rs`) gives the dock `KeyboardInteractivity::None`.

### 4.2 Give every bar surface a keyboard entry point

**Proposal.** Add socket commands that Hyprland can bind: `rshell menu`, `rshell notifications`, `rshell overview`, and `rshell clipboard`. They change the public command line, so they make a minor release. The bar is out of Tab order (D3), so its surfaces need another way in.

- **Today.** `src/main.rs` knows only `ping`, `settings`, and `launcher`.

### 4.3 Draw focus as a ring, never as a border change

**Rule.** §4.2, §8; D5.

A rounded rectangle gets a 2 px accent ring at 60% with a 3 px gap. A droplet gets the two rings of §4.2. An input gets an accent border plus a 3 px ring at 35%. Focus never looks like selection (2.2).

- **Why.** A border colour change is hard to find, and it looks like selection.
- **Do.** Draw a ring outside the control, with a gap.
- **Don't.** Change the border colour.
- **Today.** `src/theme/controls.rs` draws each kind: `focus_ring` the one ring of a rounded rectangle, `droplet_focus` the two rings of `primary_control`, and `field` the accent border and ring of a text input, which the launcher's query and the Settings fields use. `render_chip` (`src/ui/bar/view.rs`) draws the ring too, though the bar takes no keyboard (D3). A ring is drawn outside its control, so a container that clips keeps `controls::focus_room` clear around its controls: `controls::ring_room` does it for the scrolling lists of the system menu and the clipboard history and for the menu's Settings and clipboard pages, and the launcher's list, the overview's list, and `impl Render for SettingsPanel` keep the room themselves.

Proposed addition 5 would draw rings in accent ink #1A5FB4, because accent #3584E4 reaches only 3.0:1 on light glass. Until the owner adopts it, use the colour in §8.

### 4.4 Follow visual order with Tab, and arrows within a group

**Proposal.** Tab moves in visual order, and the arrow keys move within a group of controls, such as a segmented control or a list.

## 5. Pointer and hover

### 5.1 Show hover as a fill that fades in

**Rule.** §6.2, §7.

Hover fades a fill in over the micro duration, 90 ms. A ghost button has no fill at rest. A row's hover fill spans its full width.

- **Why.** A permanent box around every icon makes every control equally loud.
- **Do.** A ghost gear that fills on hover.
- **Don't.** Put every icon in a permanent bordered box.
- **Today.** The icon buttons in `shortcuts_and_tray` and the toast's close X are bordered `materials::control` boxes. A hover fill appears at once instead of fading in, in `controls::ghost` and in `interactive_control`.

### 5.2 Make targets at least 28 px

**Rule.** §5.3, §8.

Every target is at least 28 px, and 32 px where there is room.

- **Why.** Small targets slow every pointer action.
- **Do.** A 32 px ghost button.
- **Don't.** A 20 px icon as the whole target.

### 5.3 Make the top edge part of the bar's targets

**Proposal.** The bar's whole height, up to y = 0, is the target for each control on it, so clicking at y = 0 above a workspace chip switches to it. The screen edge stops the pointer, which makes such a target infinitely tall.

### 5.4 Draw tooltips as dark frost on their own surface

**Rule.** §2.3, §7; D5.

A tooltip is dark frost (#2E3436 at 90%, rim white 18% plus black 35%), r 8, and it fades in over 90 ms with a 4 px rise. It is drawn whole, never clipped by the surface of the control it describes. It disappears when its trigger opens a surface.

- **Why.** Light text on dark frost measures 8.3:1 over white and 12.1:1 over black. A tooltip that outlives its trigger covers the surface the person opened.
- **Do.** Hide a dock tooltip the moment the overview opens.
- **Don't.** Draw the dock's tooltip inside the dock's own surface.
- **Today.** `tooltip::attach` (`src/ui/tooltip/view.rs`) gives a bar control or a dock tile a dark frost tooltip on its own `rshell-tooltip` layer surface, 6 px under the bar or over the dock and centred on its control. At most one exists. It closes on a press, when the pointer leaves its control, when its surface draws a frame without its control (`ShellApp::count_trigger`), and when a panel, the launcher, the overview, or clipboard history opens (`ShellApp::tooltip_blocked`). The tooltips of the system menu's icon and tray rows (`shortcuts_and_tray` in `src/ui/system_menu/view.rs`) are dark frost as well, but GPUI still draws them inside the menu's surface, through `tooltip::inline`.

### 5.5 Give every right-click action a visible and a keyboard path

**Proposal.** A right-click action also appears in a visible menu and has a key.

- **Today.** `impl Render for Dock` and `impl Render for LauncherView` pin and unpin only on right-click.

### 5.6 Set a level with a slider

**Rule.** §7.

A level, such as volume or brightness, is a slider: a pill track and a droplet thumb that stretches while dragged. Scrolling over it is a shortcut, not the only way.

- **Why.** A passive bar with −/+ buttons hides the range, and it needs a line of text to explain scrolling.
- **Do.** Drag the thumb, or step it with the arrow keys.
- **Don't.** Pair a passive bar with −/+ buttons and a scrolling hint.
- **Today.** `SystemMenu::row` (`src/ui/system_menu/view.rs`) draws −/+ buttons and a 4 px passive bar, and `impl Render for SystemMenu` shows "Scroll over a control to adjust it".

## 6. Motion and reduced motion

### 6.1 Use the motion tokens, scaled for an app

**Rule.** §6.2.

Durations are micro 90, small 160, medium 260, large 420, and hero 600 ms. The motion sheet runs about three times slower than an app, so scale its study times by about one third and keep the curves.

- **Why.** Shared tokens give every surface one tempo.
- **Do.** Take durations and easing from the token source.
- **Don't.** Copy a duration from the motion sheet unscaled.

### 6.2 Close faster than you open

**Proposal.** A popover opens in medium time (about 260 ms, ease out with overshoot k 0.8) and closes in small time (about 160 to 200 ms, cubic in-out), as desktops usually do.

- **Today.** `OPEN_MS` is 370 and `CLOSE_MS` is 360 in `src/ui/emerge/view.rs`.

### 6.3 Move only to explain a relationship

**Rule.** §6.1, §6.4.

If you cannot say what a movement tells the person, remove it. Paper never animates on its own.

- **Why.** Motion that explains nothing competes with the work.
- **Do.** Let a selection flow from the old row to the new one (study 5).
- **Don't.** Animate paper for decoration.

### 6.4 Scroll the media title only on hover

**Proposal.** The bar's media title ends in an ellipsis and scrolls only while hovered. This extends "quiet by default" (§6.1) from paper to the bar.

- **Today.** `render_media_label` (`src/ui/bar/view.rs`) scrolls the title on a repeating animation.

### 6.5 Replace motion with a 120 ms crossfade under reduced motion

**Rule.** §6.5.

With reduced motion on, every animation becomes a 120 ms crossfade between its end states, with no squash, stretch, ripple, or neck. A pending state shows a static arc.

- **Why.** Movement on screen makes some people ill.
- **Do.** Follow `REDUCED_MS` in `src/ui/emerge/view.rs` and `render_media_label`, which already do this.
- **Don't.** Ship an animation with no reduced-motion path.

## 7. Feedback and status

### 7.1 Keep feedback out of the bar

**Rule.** D3, D5.

The OSD, a single-line frost pill under the bar, shows the result of a person's action or a hardware key. Notification cards show messages from apps. Nothing appears as text inside the bar, so the bar never changes width because something happened.

- **Why.** Text in the bar pushes the layout around, and the bar has no room for a readable error.
- **Do.** Show a brightness change in the OSD pill.
- **Don't.** Write an OSD message or a command error into the bar.

### 7.2 Time the OSD by its kind

**Proposal.** A level OSD shows an icon, a 6 px track, and the value, stays 1.5 s after the last change, and updates in place without a queue. An error OSD shows the danger icon, one sentence, and a "Details" link to Information, stays 6 s, and pauses while hovered. The pill slides out from behind the bar's glass (§6.1).

- **Today.** Every notice stays `OSD_DURATION`, 2 s (`src/ui/osd/view.rs`). A level is one line of text, such as "Volume 45%", and an error has no "Details" link. The pill already updates in place and slides out from behind the bar.

### 7.3 Show a failure on the control that failed

**Proposal.** A control that fails shows it in place, such as "Couldn't turn on Wi-Fi" with Retry.

### 7.4 Write errors in plain words, in the danger tone

**Rule.** §5.1, §8; D3, D5.

An error is a plain sentence in danger ink with an icon. Never show raw error text, such as a socket path or `os error 2`. Never show failure in accent.

- **Why.** Accent means "act on this" or "selected" (§5.1), and the icon carries the error for people who cannot see the colour.
- **Do.** "Wi-Fi and Bluetooth controls aren't available." in danger ink with an icon.
- **Don't.** "Failed to connect to address unix:path=…".
- **Today.** `quick_controls` (`src/ui/system_menu/view.rs`) shows the raw D-Bus error.

### 7.5 Say what failed, why, and what to do

**Proposal.** An error says what failed in the person's words, why if known, and what to do. Raw detail lives in Information, behind "Details".

### 7.6 Don't confirm what people can see happen

**Proposal.** Give feedback only when nothing visible changes: "Copied", not "Launched Firefox".

- **Today.** The `LauncherResult::Started` arm in `ShellApp::new` shows "Launched {name}".

## 8. Notifications

### 8.1 Show a notification as a frost card that never cuts text mid-word

**Rule.** D3, D5.

A notification is a frost card, not a pill. A body that does not fit ends in an ellipsis.

- **Why.** A body cut mid-word, such as "feels heav", reads as a rendering bug.
- **Do.** Two lines and an ellipsis.
- **Don't.** Clip the body at the edge of a fixed window.
- **Today.** `open_notification_toast` (`src/ui/toast/view.rs`) opens a fixed 352×132 card. `ToastView` clamps the body to two lines and ends a longer one in an ellipsis. The app name and the summary keep to one line each, with an ellipsis.

### 8.2 Let urgency decide what a notification does

**Proposal.** Low urgency goes to history only. Normal urgency shows for 5 s plus 1 s per 40 body characters, at most 10 s, and hover pauses it. Critical urgency stays until acted on, carries the danger icon, and is never displaced.

- **Today.** `sync_notification_toast` always replaces the shown toast, critical included, and `TOAST_DURATION` is a fixed 5 s.

### 8.3 Show who sent it, when, and the whole thought

**Proposal.** The card shows the app icon, the app name, a relative time, the summary, a two-line body, and the actions. Its height follows its content, and up to three cards stack. Proposed addition 2 has the sizes.

- **Today.** `ToastView` draws `IconName::Bell` for every app.

### 8.4 Group history by app

**Proposal.** History is grouped by app, newest first, with times, "Clear all", and a Do Not Disturb toggle. The empty state says it once.

- **Today.** `SystemMenu::notifications` shows "0 unread" above "No notifications".

## 9. Empty, loading and error states

### 9.1 Fill the canvas with an empty state

**Proposal.** An empty state is a centred 24 px icon, one 13 px line, and at most one action. The surface shrinks to its content where it can.

- **Today.** `LauncherView` shows "No matching application" as a 12 px grey line at the top of an empty card.

### 9.2 Show loading only after 300 ms

**Proposal.** Loading shows only after 300 ms, as a skeleton or the pending droplet, never as a status line that stays.

- **Today.** `impl Render for SettingsPanel` always shows "Ready" or "Applying...", and `ClipboardHistoryView` shows "{n} entries • Ready".

### 9.3 Hide what is unavailable

**Proposal.** Hide an unavailable control unless the person can fix it. If they can, say how.

- **Today.** `SystemMenu::row` shows a Volume row reading "Unavailable", `system_status` shows an "Unavailable" keyboard layout, and `night_light_row` always renders.

## 10. Settings structure and wording

### 10.1 Pick the control by what it does

**Rule.** §3, §7; D3, D5.

A toggle flips a state. A segmented control picks one of a few. A slider sets a level. A rounded rectangle is a tool or a secondary action. In Settings and other long-lived panels with fields, these are ghost controls on frost.

- **Why.** In Meniscus, shape carries meaning (§3).
- **Do.** A toggle for "Night light".
- **Don't.** "On" and "Off" as text.
- **Today.** Settings follows this. `quick_controls` (`src/ui/system_menu/view.rs`) lists the power profiles as rows, and its Wi-Fi, Bluetooth, and Keep Awake toggles are utility glass on frost that carry a pill track.

### 10.2 Choose the control by the number of options

**Proposal.** Use a segmented control for two to four choices, a select for five or more, a stepper or slider for a number, and a picker with a preview for files and wallpapers.

- **Today.** `shell_page` asks for the bar output as free text beside duplicate chips.

### 10.3 Apply instantly, with an Undo pill

**Proposal.** Each change applies at once, and a frost pill such as "Clock set to 12-hour · Undo" confirms it. An explicit apply is only for a real multi-field transaction, such as the wallpaper slideshow, and then it is one droplet.

### 10.4 Group settings by what the person is thinking about

**Proposal.** Group pages as Appearance, Bar, Dock, Wallpaper, and System, not by module. A setting never lives in diagnostics.

- **Today.** `impl Render for DiagnosticsView` hosts "Window shrink elasticity", and Settings has one long "Shell" page.

### 10.5 Use short words that explain consequences

**Proposal.** Labels are nouns and short verbs. Captions explain consequences, such as "Follows the display you last used". Labels carry no mechanics, such as "wttr.in" or "Software · WAYLAND-1", and nothing is hard-coded to one place.

- **Today.** `shell_page` shows "Weather for Lima (wttr.in)", and `fetch` in `src/services/weather.rs` requests Lima.

### 10.6 Write no instructions into the UI

**Proposal.** If a control needs a manual, change the control.

- **Today.** The footers of `LauncherView` and `ClipboardHistoryView`, "Right-click to pin" in the dock, "Fit and shuffle apply with the wallpaper action." in `wallpaper_page`, and the scroll hint in `SystemMenu`.

## 11. Accessibility and contrast

### 11.1 Make text reach 4.5:1 against the worst backdrop

**Rule.** §8; D1, D4.

Text on glass or frost reaches 4.5:1 against the worst backdrop under it, not the average. Entry 1.2 says how.

- **Why.** People read the shell over any wallpaper.
- **Do.** Test over a black, a white, and a busy wallpaper.
- **Don't.** Measure over the default wallpaper only.

### 11.2 Keep the lightest ink for disabled text

**Proposal.** Ink 3, #939799, measures 2.9:1 on paper, so it is only for disabled text and placeholders.

### 11.3 Make non-text state reach 3:1

**Proposal.** Focus rings, toggle tracks, and slider tracks reach 3:1. An off track of black 10% on frost is about 1.3:1, so the knob's position and edge carry the state, and the on track's accent fill adds a second signal.

### 11.4 Expose role, name, and state on every control

**Rule.** §8, §9.5.

Every control exposes a role, a name, and its state. A toggle or a segmented control also exposes whether it is checked or selected.

- **Why.** Assistive technology reads these, not the pixels.
- **Do.** Build a toggle that reports "checked".
- **Don't.** Build an on/off row from a div that cannot report its state.
- **Today.** `interactive_control` (`src/theme/materials.rs`) exposes the button role, and a caller that makes the control a switch or a tab sets that role. The rows of `LauncherView` and `ClipboardHistoryView` are list box options with a label and their selected state. A `materials::control` that shows only an icon needs its caller's `aria_label`.

### 11.5 Map secondary inks to the primary ink in high contrast

**Proposal.** High contrast maps every secondary ink to the primary ink and draws separators as 1 px #2E3436. Today it goes solid with the right edges but keeps grey titles and captions.

## 12. Multi-monitor

### 12.1 Keep the bar on one chosen output

**Proposal.** The bar lives on one chosen output, and "Automatic" follows the last-used output. This is how rshell works today.

### 12.2 Open transient surfaces where the person acted

**Proposal.** A bar popover opens on its trigger's output, as `OverlayAnchor` does today. The launcher, overview, clipboard, toasts, and OSD open on the focused output.

- **Today.** `open_notification_toast` sends toasts to the bar's output, while `sync_dock` puts the dock on the focused output.

### 12.3 Group workspaces by output

**Proposal.** The bar groups workspaces by output, with a hairline pair between groups. When an output is unplugged, its popovers close and the bar moves without losing state.

### 12.4 Check every scale Meniscus names

**Rule.** §9.5.

Check each surface at scales 1, 4/3, and 5/3.

- **Why.** Fractional scales blur hairlines and shift layouts.
- **Do.** Screenshot each changed surface at all three scales in `verify-rshell`.
- **Don't.** Ship a layout checked at scale 1 only.

## Proposal mockups

The design review drew these from Meniscus values. They show proposals, not the current shell.

![Before and after boards for the system menu over a bright wallpaper](hig/board-m2-system-menu.png)

*Proposal mockup M2, the system menu as a control centre. The left panel is rshell 0.3.5. The right panel adds frost depth and the nub (D5) and the proposed sliders, toggle rows, segmented power mode, and footer.*

![Before and after boards for Settings inside the system menu](hig/board-m3-settings.png)

*Proposal mockup M3, Settings with a glass sidebar, toggles, segmented controls, and an Undo pill. Its paper page predates D3, which puts long-lived panels with fields on frost with ghost controls.*

![Three bar layouts over a dark wallpaper](hig/m1-bar-variants.png)

*Proposal mockup M1, three bar layouts. From the top: a full-width glass strip (the review's choice), floating islands, and a centred clock.*

## Proposed additions to Meniscus

The review proposes these additions to `meniscus-design-language.md`. None binds until the owner writes it into Meniscus.

1. **Shell surfaces (a §7a).** A table like §7 for the bar, dock, launcher, system menu, notification card, OSD pill, tooltip, overview, drag pane, greeter, and lock screen, with each one's material, size, position, nub rule, and motion.
2. **Notification card**, which closes the notification centre in §11.5: a 32 px app tile, 12, 13, and 13 px type, actions at r 9, width 368, urgency behaviour, hover-pause timing, stacking and its motion, and history grouping.
3. **OSD pill.** A 40 px frost pill, top centre under the bar, that emerges from behind the bar's glass, with a 1.5 s level variant and a 6 s error variant, never queued.
4. **Reconcile "toast".** §7 calls a toast a frost pill, and the owner made notifications cards. Use *pill* for short confirmations (the OSD, "Saved · Undo") and *card* for messages from apps.
5. **Focus-ring contrast (amend §4.2 and §8).** An accent #3584E4 ring at 60 to 65% fails the 3:1 of WCAG 1.4.11 on light glass, and at full opacity it is 3.0:1. Draw focus rings on glass and frost in accent ink #1A5FB4 (5.0:1), with the same gap.
6. **Ink table with minimum tints.** Which ink goes on which material, and the tint each ink needs over black: #4B5052 needs glass at 85% or more, #656769 needs glass at 92% and frost at 94%, and #2E3436 needs frost at 64%. Ink 3 is for disabled and placeholder text only. This turns "raise the tint until it holds" (§8) into numbers.
7. **Interim opacity rule.** Name the tokens branch's near-solid values as a mode for an unmeasured backdrop, such as glass 88% and frost 92%, next to the reduced-transparency row in §2.4.
8. **Depth on layer-shell.** A shadow needs margin. Frost at σ 16 and y +12 needs about 28 px on the sides and 44 px at the bottom, with the input region equal to the card. Frost, paper, and the floating dock cast shadows, and the bar never does.
9. **Controls the doc names but does not size:** the slider (6 px track, 18 px droplet thumb, a value label), the stepper, the count badge (10 px bold accent ink on #D4E3F6), the select or menu button, and segmented sizes (28 and 30 px tall, a 3 px inner gap, a mini droplet of r 9 inside r 12).
10. **Display type** for the greeter and lock screen only, such as a 48 px light tabular time, and 32 px for the overview heading. The doc stops at 15.
11. **Empty, loading, and error patterns.** A 24 px icon (an exception to icons at 10 to 16 px), one line, and one action; loading after 300 ms; and an error template of what failed, why, and what to do.
12. **Writing.** Sentence case, no instructions in the UI, no implementation words, and captions that explain consequences.
13. **Settings pattern.** Instant apply with an Undo pill, and a droplet in Settings only for a real transaction.
14. **Motion for shells.** Close faster than open (small against medium), morph the frost size and crossfade the content for a page change inside one surface, and emerge from behind glass for anything attached to the bar.
15. **Multi-output rules:** entries 12.1 to 12.4.
16. **Dark wallpapers and dark theme (§11.2).** Decide now that the shell keeps light materials over dark wallpapers, with legibility from the tint numbers in addition 6, and design the dark theme later.
17. **Font fallback order:** Cantarell, then `system-ui`, then `sans-serif`. An Arial-metric fallback changes the character a lot, so bundle Cantarell.

## Planned work

The review ranks these lanes, and each assumes the tokens branch. Status on 30 November 2026:

| # | Lane | Status |
|---|---|---|
| 1 | Feedback out of the bar: the OSD pill with readable errors | Built: `src/ui/osd/view.rs` and `src/ui/osd/mishap.rs` |
| 2 | Frost depth: shadow margins, shadow, rims, and the nub, in `ui/emerge/view.rs` | Done for panels, the notification card, and the OSD pill. Tooltips and the dock draw their rims and no shadow |
| 3 | Control vocabulary in `theme::controls`, with `selected` apart from `focused` | Landed for Settings and for the state at every call site. The system menu's own controls wait for lane 5 |
| 4 | Type pass: Cantarell, the type scale, sentence case, no instruction text | Waiting for the owner |
| 5 | System menu as a control centre (mockup M2) | Waiting for the owner |
| 6 | Notifications: cards, urgency, stacking, grouped history | The toast body ends in an ellipsis. The rest waits for the owner |
| 7 | Settings in one surface (mockup M3) | Waiting for the owner |
| 8 | A calm bar (mockup M1, layout A) | Waiting for the owner |
| 9 | Tooltips and dock | Built: dark frost tooltips on their own surfaces that close when a surface opens (`src/ui/tooltip/view.rs`), and the persistent dock as utility glass (`src/ui/dock/view.rs`). Ghost tiles, the dock's pin menu, the stretching focus dot, and the dock's lift shadow wait for the owner |
| 10 | Launcher polish: hug, ranking, recents, empty state | Waiting for the owner |
| 11 | Keyboard entries: socket commands and a focus-return check | Waiting for the owner |
| 12 | Multi-monitor: toasts and OSD on the focused output | Waiting for the owner |
| 13 | Overview and drag pane as paper miniatures | Waiting for the owner |
| 14 | Greeter paper card with an L droplet "Unlock" | Waiting for the owner |
| 15 | Land the proposed additions in Meniscus | Waiting for the owner |

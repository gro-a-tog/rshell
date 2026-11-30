# Clipboard history

Clipboard history lists the text a user copied, newest first, in memory only. A user opens it as a page of the system menu or as a panel of its own under the bar, picks an entry to copy it again, and clears the list. It is off until the Shell settings turn it on.

## Sub-features

- `clipboard-enable` turns the history on in Settings and shows the clipboard icon in the bar's status area.
- `clipboard-page` shows the entries as a page of the system menu.
- `clipboard-panel` shows the entries in a panel of its own under the bar.
- `clipboard-keyboard` moves the keyboard with Tab and Shift+Tab through every entry and the `Clear history` button, shows the focus ring on the one that has it, copies an entry with Enter or Space, and clears the list with Enter on the button.
- `clipboard-clear` empties the list. The panel keeps the keyboard when the entry that had it is cleared, so Tab and Escape still work.

## How to get to it (user POV)

- Turn on `Clipboard history (in memory only)` on the Shell page of Settings, then click `Apply Shell`.
- Open the system menu from the bar's status area and click the clipboard button, the last one in the row that starts with `Keep Awake`.
- Right-click the clipboard icon in the bar's status area to open the panel of its own.
- Press Up and Down to move the selection, Enter to copy the selected entry, and Delete to clear the list.
- Press Tab to move the keyboard to the entries and then to `Clear history`. Enter or Space activates the one with the ring.
- Press Escape to close the page or the panel.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- `wl-copy` and `wl-paste` are installed on the host.

- **Turn it on.** Run `V run -- rshell settings`, `V wait-layer rshell-system-menu`, and `V pointer click 1115 120` for the `Shell` tab. Scroll to the toggles with `V pointer scroll 1076 300 20` and then `V pointer scroll 1076 300 -3`, and click `Clipboard history (in memory only)` with `V pointer click 1218 277`. Scroll back to the end with `V pointer scroll 1076 300 20` and click `Apply Shell` with `V pointer click 948 372`. The status line reads `Applied`, and a clipboard icon appears in the bar's status area at 1108,17. `V run -- sh -c 'jq -c .shell.clipboard_history "$XDG_CONFIG_HOME/rshell/shell.json"'` prints `true`.
- **Copy three entries.** Run `V run -- sh -c 'wl-copy "first entry"; sleep 0.5; wl-copy "second entry"; sleep 0.5; wl-copy "third entry"; sleep 0.5'`.
- **Open the page.** Go back to the menu with `V pointer click 1193 75`, then click the clipboard button with `V pointer click 1181 390`. Park the cursor and take `V shot menu-clipboard --settle rshell-system-menu`. The page is titled `Clipboard history`, reads `3 entries`, and lists `third entry`, `second entry`, and `first entry`, with the first row selected.
- **Tab to an entry.** Run `V key Tab` three times, then `V shot menu-clipboard-tab --settle rshell-system-menu`. The first two stops are the buttons in the title bar. The third is `third entry`, which has a blue ring with a gap around it, whole on all four sides. `V contrast menu-clipboard-tab 908 168 976 185 --min 4.5` measures its label at 6.07:1.
- **Copy with Space.** Run `V key Tab` and `V key space`. The pill under the bar reads `Clipboard entry copied`, and `V run -- wl-paste -n` prints `second entry`. The copied entry moves to the top of the list.
- **Clear with Enter.** Run `V key Tab` twice, then `V shot menu-clipboard-button --settle rshell-system-menu`: `Clear history`, at 1207,413, has the ring. Run `V key Return` and take a shot. The page reads `0 entries` and `No clipboard entries`, and the pill reads `Clipboard history cleared`.
- **The panel of its own.** Close the menu with `V key Escape` and `V wait-layer rshell-system-menu --absent`. Copy two more entries, then right-click the bar's clipboard icon with `V pointer click 1108 17 right` and run `V wait-layer rshell-clipboard`. Run `V key Tab` and take `V shot clipboard-window-tab --settle rshell-clipboard`: the first entry has the ring. Run `V key Down`: the selection and the ring move to the second entry together. Run `V key Tab`: `Clear history` has the ring. `V key Escape` closes the panel, and `V wait-layer rshell-clipboard --absent` reports 0 layer surfaces.
- **Clear under the keyboard.** Copy three entries and open the panel of its own. Run `V key Down`, so the second entry has the keyboard, then `V key Delete`. The panel reads `0 entries`. Run `V key Tab` and take `V shot clipboard-cleared-tab --settle rshell-clipboard`: `Clear history` has the ring. `V key Escape` closes the panel, and `V wait-layer rshell-clipboard --absent --timeout 4` reports 0 layer surfaces. Repeat with `V key Tab` in place of `V key Down`.
- **Proof.** Keep `clipboard-cleared-tab.png`, `menu-clipboard-tab.png`, `menu-clipboard-button.png`, the shot after `Return`, `clipboard-window-tab.png`, and the `key`, `contrast`, and `wl-paste` `.run.txt` files. After the run, `V doctor` still reports no panic in `rshell.log`.

## Gotchas

- A left click on the bar's clipboard icon opens the system menu, because the icon sits inside the status area. Only a right click opens the panel.
- The history holds what was copied while it was on. Entries copied before `Apply Shell` are not listed.
- Copying an entry moves it to the top of the list. The ring stays on the same row, which then holds another entry.
- The focus ring shows only after a key press. A click on an entry copies it and draws no ring.
- When the entry that has the keyboard goes away, the last entry that is left takes the keyboard, and the page takes it when the list is empty. The panel never ends up with the keyboard on nothing.
- Up and Down give the selected entry the keyboard, so the ring moves with the selection. A list longer than its panel scrolls to the entry that takes the keyboard.
- Opened from the bar, the system menu sits 4 pixels lower than when `rshell settings` opened it, so add 4 to each y.
- `wl-copy` keeps a process alive to serve the selection. Cleanup stops it, because it inherits the run marker.

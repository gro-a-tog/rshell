# Colour emoji

rshell draws the emoji in its text in colour, with Noto Color Emoji: in the focused window's title on the bar, in a notification's summary and body, and in every other text it shows. The weight of the text makes no difference. The title and the summary are semibold, and the body is regular.

## Sub-features

- `emoji-title` draws the emoji of the focused window's title in colour on the bar.
- `emoji-toast` draws the emoji of a notification's semibold summary and of its regular body in colour.
- `emoji-absent` draws emoji from another installed font when Noto Color Emoji is missing. No recipe: a run uses the host's fonts.
- `emoji-bad-font` starts the shell and logs one warning when the file that `RSHELL_EMOJI_FONT` names is not a font the shell can copy.

## How to get to it (user POV)

- Focus a window whose title holds an emoji.
- Receive a notification whose summary or body holds an emoji.
- Start the shell with `RSHELL_EMOJI_FONT` naming a file that is not a regular file, is larger than 64 MiB, or holds a malformed font.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- The host has Noto Color Emoji: `V run -- fc-list -f '%{file}\n' ':family=Noto Color Emoji'` prints a file.
- The host also has the fonts that drew these emoji in monochrome before, DejaVu Sans and the monochrome Noto Emoji: `V run -- sh -c 'fc-list : family | grep -c -i -e "dejavu sans" -e "noto emoji"'` prints a number above `0`. Without them the run still passes, but it proves less.
- The UI font has no emoji of its own: `V run -- fc-match system-ui` names a font such as Liberation Sans, not DejaVu Sans.
- `foot` and `magick` are installed on the host.

- **Window title.** Run `V run -- sh -c 'foot --title "Launch 🚀 grin 😀 heart ❤️ thumbs 👍🏽" sleep 600 >"$RSV_EVIDENCE/foot.log" 2>&1 &'`. A second later, `V run -- hyprctl -j clients` lists a window with that title.
- **Notification.** Run `V run -- notify-send -p -a verify-rshell "Deploy done 😀 🚀 👍🏽" "Regular body 😀 🚀 ❤️ 👨‍👩‍👧 with emoji"`, then `V wait-layer rshell-notification-toast`, `V pointer move 640 600`, and `V shot emoji --settle rshell-notification-toast`.
- **Colour.** `emoji.png` shows the bar's title, the toast's summary, and its body, each with a yellow face and a red rocket, the title and the body with a red heart, and the title and the summary with a brown thumb. Sample five pixels with `V run -- sh -c 'for at in +182+13 +237+16 +1054+88 +1040+114 +1080+117; do magick "$RSV_EVIDENCE/emoji.png" -crop 1x1$at txt: | tail -1; done'`. With Liberation Sans as the UI font it prints `#FAD82D` for the face in the title, `#F44236` for the heart in the title, `#FBDC2E` for the face in the summary, `#FAD82D` for the face in the body, and `#F44236` for the heart in the body. A monochrome emoji has the text's grey there, such as `#2E3436`, with red, green, and blue within 15 of each other.
- **Proof.** Keep `emoji.png`, its `layers.json` and `clients.json`, and the `.run.txt` files of the `notify-send` and `magick` steps.
- **Bad font.** Build the font files in a scratch directory outside the repository, never among the host's fonts. Three that the shell refuses, each made with one command: a directory with `mkdir`, a file of 64 MiB and one byte with `truncate -s 67108865`, and a pipe with `mkfifo`. Start a second shell beside the first with `B`, which stands for `V run -- sh -c 'RSHELL_EMOJI_FONT="$1" rshell >"$RSV_EVIDENCE/second-$2.log" 2>&1 & pid=$!; sleep 6; hyprctl -j layers | jq "[.. | objects | select(.namespace? == \"rshell-bar\")] | length"; kill $pid; wait $pid; echo "exit $?"; grep -c "could not load the emoji font" "$RSV_EVIDENCE/second-$2.log"' bad <file> <name>`. It prints `2`, because the second shell mapped a bar of its own, then `exit 143`, because the shell ran until the `kill`, and `1`, the number of warnings. The log names the reason after `could not load the emoji font:`, which is `<file> is not a regular file` or `<file> is larger than 64 MiB`, and it holds no `panicked` and no `memory allocation`. A malformed font prints the same three lines, and its reason is what the copy found, such as `the emoji font has tables that overlap`. With the host's own `NotoColorEmoji.ttf` as `<file>`, the last number is `0`.

## Gotchas

- The toast expires after five seconds, so take the shot right after `wait-layer`.
- `V type` types only ASCII. Pass an emoji in the arguments of a command, as the steps above do.
- The positions of the five pixels depend on the UI font and on the application's name before the title. When the shot shows an emoji elsewhere, sample where it shows it.
- An emoji that the UI font has itself is drawn by the UI font. With DejaVu Sans as the UI font, the face and the heart stay monochrome, and the rocket and the thumb are in colour.
- The shell reads the emoji font once, when it starts. A font installed later shows after a restart.
- A second shell opens surfaces of its own beside the first, so the `Bad font` step stops each one it starts. `features/command-socket.md` has the rules for a second shell.
- Remove the pipe and the large file from the scratch directory afterwards. The large file is sparse, so it takes no room on disk.

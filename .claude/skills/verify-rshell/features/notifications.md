# Notifications

rshell is the session's notification server. When an application posts a notification, a toast with the app name, summary, body, and a close button appears under the right end of the bar for five seconds, and the notification joins the history. When the application closes the notification, the toast goes away.

## Sub-features

- `notify-server` owns `org.freedesktop.Notifications` and identifies itself as `rshell`.
- `notify-second-shell` keeps the name with the running shell when a second rshell starts beside it.
- `notify-restart` hands the name to a shell that started while the old one still ran, once the old one exits.
- `notify-wait` waits for the name while another program owns it, says so on the Information page, and takes the name when that program exits.
- `notify-toast` shows a toast for a new notification.
- `notify-ellipsis` ends a body longer than two lines in an ellipsis.
- `notify-app-close` removes the toast when the application calls `CloseNotification`.
- `notify-expire` removes the toast after five seconds.
- `notify-history` lists past notifications with unread state in the history panel. No recipe yet.
- `notify-dismiss` dismisses a toast or history entry with its close button. No recipe yet.

## How to get to it (user POV)

- Any application posts a notification over D-Bus. `notify-send` is the simplest such application.
- Open notification history from the bar's notification button.
- Click the toast's close button.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`. Doctor already checks that rshell owns `org.freedesktop.Notifications`.
- No toast is showing: `V run -- hyprctl -j layers` lists no `rshell-notification-toast`.

- **Server identity.** Run `V run -- gdbus call --session --dest org.freedesktop.Notifications --object-path /org/freedesktop/Notifications --method org.freedesktop.Notifications.GetServerInformation`. Exit code `0` and stdout `('rshell', 'rshell', '0.1', '1.2')`.
- **Second shell.** Run `V run -- rshell --smoke-test --smoke-test-seconds 2`, which starts a whole second shell and stops it. It waits behind the first shell for both names, so its stderr carries `another program owns org.freedesktop.Notifications and shows notifications; rshell takes over when it exits`, the same line for `org.kde.StatusNotifierWatcher`, and no `notification server failed`. Afterwards `V doctor` still prints `ok    rshell owns org.freedesktop.Notifications on the private session bus`, and `O` prints the PID of the first shell for both names. `O` stands for `V run -- sh -c 'for n in org.freedesktop.Notifications org.kde.StatusNotifierWatcher; do gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.GetConnectionUnixProcessID $n; done'`. The tray's watcher name follows the same rule.
- **Post.** Run `V run -- notify-send -p -a verify-rshell "Build finished" "rshell verification toast"`. Exit code `0`, and stdout is the new notification ID, such as `1`.
- **Toast shown.** Run `V wait-layer rshell-notification-toast`, then `V shot notify-toast --settle rshell-notification-toast`. The layer is 396x196 at 884,24: the 352x132 card at 916,44 and the room for its shadow. An `rshell-popup-blur` layer of the same size lies behind it. The screenshot shows `verify-rshell`, `Build finished`, `rshell verification toast`, and a close button.
- **Long body.** Wait for the toast to expire, then run `V run -- notify-send -p -a Messages "Ana" "Did you see the new dock? The icons look much calmer now, but the toast still feels heavy and the body runs on for far longer than two lines can hold."`, `V wait-layer rshell-notification-toast`, and `V shot notify-ellipsis --settle rshell-notification-toast`. The card keeps its 352x132, and the body shows two lines, the second ending `still feels h…`. `V contrast notify-ellipsis 952 110 1196 127 --ink 2E3436 --min 4.5` measures the body's first line and `V contrast notify-ellipsis 952 60 1008 75 --ink 656769 --min 4.5` the app name. Both exit 0, and over a pale `#F4F2EA` wallpaper they report 11.72:1 and 5.26:1.
- **App closes it.** Post a second notification with `V run -- notify-send -p -a verify-rshell "Second notice" "closed by the app"` and note the printed ID. Run `V wait-layer rshell-notification-toast`, then right away run `V run -- gdbus call --session --dest org.freedesktop.Notifications --object-path /org/freedesktop/Notifications --method org.freedesktop.Notifications.CloseNotification <ID>`. Exit code `0` and stdout `()`. Then `V wait-layer rshell-notification-toast --absent --timeout 2` reports 0 layer surfaces, well inside the five-second expiry.
- **Expiry.** Post a third notification and leave it alone. `V wait-layer rshell-notification-toast --absent --timeout 8` reports 0 layer surfaces about five seconds after the toast mapped.
- **Proof.** Keep `notify-toast.png`, its `layers.json`, and the `.run.txt` files for each step. The `notify-send` files carry the IDs, and the `gdbus` files carry the replies.
- **Restart.** Do this and the next step last, because they stop the shell that `launch` started. Read that shell's PID from `RSV_RSHELL_PID` in the run's `run.env`. Start a second shell beside it with `V run -- sh -c 'rshell >"$RSV_EVIDENCE/second-rshell.log" 2>&1 & echo $! >"$RSV_EVIDENCE/second.pid"'` and wait three seconds. `second-rshell.log` carries both `another program owns ...` lines, and `O` prints the first shell's PID twice. Stop the first shell with `V run -- kill <PID>` and run `O` right away: it prints the PID in `second.pid` for both names, and the log carries `rshell now owns org.freedesktop.Notifications and shows notifications` and `rshell now owns org.kde.StatusNotifierWatcher and hosts the tray`. Post a notification, then `V wait-layer rshell-notification-toast` and `V shot restart-toast --settle rshell-notification-toast` show the toast in the second shell.
- **Waits for another program.** Stop the second shell with `V run -- sh -c 'kill $(cat "$RSV_EVIDENCE/second.pid")'`. Start a program that owns both names and does not allow its replacement: `V run -- sh -c 'python3 -I -c "from gi.repository import Gio, GLib; [Gio.bus_own_name(Gio.BusType.SESSION, n, Gio.BusNameOwnerFlags.NONE, None, None, None) for n in (\"org.freedesktop.Notifications\", \"org.kde.StatusNotifierWatcher\")]; GLib.MainLoop().run()" & echo $! >"$RSV_EVIDENCE/holder.pid"'`. A second later, start a third shell the way the second was started, with `third-rshell.log` and `third.pid`, and wait four seconds. `O` prints the PID in `holder.pid` twice, and `V run -- rshell ping` prints `pong`, because no other shell runs and the third one has the command socket. Open its system menu with `V pointer click 1180 18` and `V wait-layer rshell-system-menu`, wait a second, click the Information button with `V pointer click 1107 385`, scroll one click with `V pointer scroll 1076 300 1`, park the pointer with `V pointer move 500 500`, and run `V shot info-waiting`. The `Notifications` row reads `Pending` and `Another program shows notifications; waiting for it to exit`, and the `System tray` row reads `Pending` and `Another program hosts the tray; waiting for it to exit`. Stop the program with `V run -- sh -c 'kill $(cat "$RSV_EVIDENCE/holder.pid")'`, wait a second, and run `V shot info-ready`: both rows read `Ready` without reopening the page, `O` prints the PID in `third.pid` twice, and a posted notification shows its toast.
- **History and dismiss.** No recipe yet. Drive them with `V pointer click X Y` on the bar's notification button or the toast's close button, at the position `notify-toast.png` shows, prove the result with `V wait-layer`, and add the steps here.

## Gotchas

- The toast also expires on its own after five seconds. Close-path proof only counts when the toast disappears within about two seconds of `CloseNotification`.
- Opening Settings, the system menu, or notification history closes the toast.
- A toast appears only while rshell has a live compositor session. If doctor fails its Hyprland checks, no toast appears even though `Notify` still returns an ID.
- `notify-send` without `-p` prints nothing, so pass `-p` when a later step needs the ID.
- The private bus has no other notification daemon, and a second rshell waits behind the shell under test for the name, so nothing takes it from that shell while it runs. Never run these commands outside `V run`, because the host bus has its own notification server.
- After the restart step, `V doctor` fails its rshell checks, because the shell that `launch` recorded is gone. `rshell ping` answers from the second shell, which took the command socket when the first one exited: `features/command-socket.md` has that step. `V cleanup` still stops every shell the run started.
- A shell waits only behind an owner that keeps the name. It replaces an owner that allows replacement at once, as it always did.

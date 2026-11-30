# Notifications

rshell is the session's notification server. When an application posts a notification, a toast with the app name, summary, body, and a close button appears under the right end of the bar for five seconds, and the notification joins the history. When the application closes the notification, the toast goes away.

## Sub-features

- `notify-server` owns `org.freedesktop.Notifications` and identifies itself as `rshell`.
- `notify-second-shell` keeps the name with the running shell when a second rshell starts beside it.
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
- **Second shell.** Run `V run -- rshell --smoke-test --smoke-test-seconds 2`, which starts a whole second shell and stops it. Its stderr carries `notification server failed: name already taken on the bus`. Afterwards `V doctor` still prints `ok    rshell owns org.freedesktop.Notifications on the private session bus`, and `V run -- gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.GetConnectionUnixProcessID org.kde.StatusNotifierWatcher` prints the PID of the first shell. The tray's watcher name follows the same rule.
- **Post.** Run `V run -- notify-send -p -a verify-rshell "Build finished" "rshell verification toast"`. Exit code `0`, and stdout is the new notification ID, such as `1`.
- **Toast shown.** Run `V wait-layer rshell-notification-toast`, then `V shot notify-toast --settle rshell-notification-toast`. The layer is 396x196 at 884,24: the 352x132 card at 916,44 and the room for its shadow. An `rshell-popup-blur` layer of the same size lies behind it. The screenshot shows `verify-rshell`, `Build finished`, `rshell verification toast`, and a close button.
- **Long body.** Wait for the toast to expire, then run `V run -- notify-send -p -a Messages "Ana" "Did you see the new dock? The icons look much calmer now, but the toast still feels heavy and the body runs on for far longer than two lines can hold."`, `V wait-layer rshell-notification-toast`, and `V shot notify-ellipsis --settle rshell-notification-toast`. The card keeps its 352x132, and the body shows two lines, the second ending `still feels h…`. `V contrast notify-ellipsis 952 110 1196 127 --ink 2E3436 --min 4.5` measures the body's first line and `V contrast notify-ellipsis 952 60 1008 75 --ink 656769 --min 4.5` the app name. Both exit 0, and over a pale `#F4F2EA` wallpaper they report 11.72:1 and 5.26:1.
- **App closes it.** Post a second notification with `V run -- notify-send -p -a verify-rshell "Second notice" "closed by the app"` and note the printed ID. Run `V wait-layer rshell-notification-toast`, then right away run `V run -- gdbus call --session --dest org.freedesktop.Notifications --object-path /org/freedesktop/Notifications --method org.freedesktop.Notifications.CloseNotification <ID>`. Exit code `0` and stdout `()`. Then `V wait-layer rshell-notification-toast --absent --timeout 2` reports 0 layer surfaces, well inside the five-second expiry.
- **Expiry.** Post a third notification and leave it alone. `V wait-layer rshell-notification-toast --absent --timeout 8` reports 0 layer surfaces about five seconds after the toast mapped.
- **Proof.** Keep `notify-toast.png`, its `layers.json`, and the `.run.txt` files for each step. The `notify-send` files carry the IDs, and the `gdbus` files carry the replies.
- **History and dismiss.** No recipe yet. Drive them with `V pointer click X Y` on the bar's notification button or the toast's close button, at the position `notify-toast.png` shows, prove the result with `V wait-layer`, and add the steps here.

## Gotchas

- The toast also expires on its own after five seconds. Close-path proof only counts when the toast disappears within about two seconds of `CloseNotification`.
- Opening Settings, the system menu, or notification history closes the toast.
- A toast appears only while rshell has a live compositor session. If doctor fails its Hyprland checks, no toast appears even though `Notify` still returns an ID.
- `notify-send` without `-p` prints nothing, so pass `-p` when a later step needs the ID.
- The private bus has no other notification daemon, and a second rshell is refused the name, so nothing takes it from the shell under test. Never run these commands outside `V run`, because the host bus has its own notification server.

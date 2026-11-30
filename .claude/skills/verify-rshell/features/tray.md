# Tray

The bar shows an icon for every application that registers a StatusNotifierItem. rshell is the StatusNotifierWatcher: an application registers with it, the bar reads the item's icon, and the icon goes away when the application leaves the bus. A slow or hung application must not make the others disappear.

## Sub-features

- `tray-register` lists an application that registers by object path, and draws its icon on the bar.
- `tray-remove` drops the application and its icon when it leaves the bus.
- `tray-stalled` keeps every registered application listed while one of them is slow to answer.
- `tray-wait` waits for the watcher name while another program owns it, and acts as the watcher from the moment that program exits.

## How to get to it (user POV)

- Start an application that has a tray icon. Electron and libayatana applications register an object path such as `/StatusNotifierItem`; others register their bus name.
- Quit the application.
- Keep using the tray while one application has hung.

## Driving it with verify-rshell

Preconditions:

- A fresh run from the baseline, and `V doctor` prints no `FAIL`.
- The watcher is up and empty. `W`, below, stands for `V run -- gdbus call --session --dest org.kde.StatusNotifierWatcher --object-path /StatusNotifierWatcher --method org.freedesktop.DBus.Properties.Get org.kde.StatusNotifierWatcher RegisteredStatusNotifierItems`, and it prints `(<@as []>,)`.
- `sni-fixture` is the tray application. `launch` puts it on `PATH` inside the run. `sni-fixture ID RRGGBB` registers by object path with a solid icon of that colour.

- **Register.** Run `V run -- sh -c 'sni-fixture one ff3030 >"$RSV_EVIDENCE/fixture-one.log" 2>&1 &'` and poll `fixture-one.log` in the evidence directory until it holds a `registered` line. The log reads `connected one :1.N pid P`, then `registered one :1.N`.
- **Listed.** Run `W`. It prints a one-entry list holding the fixture's unique name, such as `(<[':1.489']>,)`.
- **Icon on the bar.** Wait two seconds for the next tray scan, then run `V shot tray-one` and `V contrast tray-one 0 0 1280 36 --ink ff3030`. The `ink #FF3030` line reports `289 px exact`, which is the 17x17 icon. Before the fixture started it reports 0.
- **Remove.** Run `V run -- kill P` with the PID from the log, and poll `W` until it prints `(<@as []>,)`. Then `V shot tray-gone` and the same `contrast` report `0 px exact`.
- **Stalled application.** Run `V run -- sh -c 'sni-fixture slow ff3030 --stall 2 >"$RSV_EVIDENCE/fixture-slow.log" 2>&1 &'` and wait for its `registered` line. It now holds every read of its properties for two seconds, so each tray scan has to wait it out.
- **Late registrations.** Run `V run -- sh -c 'for i in 1 2 3 4 5; do sni-fixture late$i 30d050 >"$RSV_EVIDENCE/fixture-late$i.log" 2>&1 & sleep 0.37; done'` and wait for all five `registered` lines. The five applications register while scans are in flight.
- **Everything still listed.** Wait six seconds, which spans about three scans, and run `W`. It lists six unique names: the one in `fixture-slow.log` and the five in the `fixture-late` logs.
- **Proof.** Run `V shot tray-six` and `V contrast tray-six 0 0 1280 36 --ink ff3030 --ink 30d050`. It reports `289 px exact` for `#FF3030` and `1445 px exact` for `#30D050`, which is one red icon and five green ones. Keep `tray-six.png`, the `contrast` and `gdbus` `.run.txt` files, and the fixture logs.

- **Waits for the name.** `features/notifications.md` has the steps: its `Restart` step hands both bus names to a second shell, and its `Waits for another program` step shows the `System tray` row of the Information page as `Pending`, then `Ready`. After either handover, run the `Register`, `Listed`, and `Icon on the bar` steps above against the shell that now owns the name. `W` lists the fixture and `contrast` reports `289 px exact`, so the shell that waited acts as the watcher.

## Gotchas

- The bar picks up a change at its next tray scan, not at once. Poll `W` for the watcher's state, and take the shot about two seconds later.
- The bar's sensor figures and clock keep changing, so `--settle rshell-bar` never settles. Take the shot without it.
- Count icons by colour, not by position. The icons' x positions move with the width of the status area.
- Pick fixture colours that the bar does not use. `ff3030` and `30d050` are safe at the baseline, where both count 0 px.
- A fixture started in the background outlives its `V run`. Stop it with `V run -- kill P`, or leave it to cleanup, which stops every process of the run.
- `sni-fixture` needs PyGObject for the system `python3`, and says so when it is missing.
- For changes to the registration and scan logic itself, the `verify-tray-registry` skill model-checks it. This recipe proves the behaviour in the running shell.

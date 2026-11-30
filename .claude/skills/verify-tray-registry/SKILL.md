---
name: verify-tray-registry
description: "Model-check the tray's StatusNotifierWatcher registry with TLA+: register_status_notifier_item and scan_items in src/services/status_notifier.rs, the scan loop in src/services/tray_worker.rs, and the watcher's claim on its bus name in src/services/bus_name.rs. Use when a change touches tray registration, the tray scan, the tray Registry, or how the watcher takes its bus name, or when a tray icon goes missing or will not go away."
---

# Verify the tray registry

rshell is the session's StatusNotifierWatcher. Two threads change the shared `Registry` in `src/services/status_notifier.rs`, the map from `TrayItemIdentity` to `NotifierItem` behind every tray icon:

- The zbus executor runs `WatcherInterface::register_status_notifier_item` when an app calls `RegisterStatusNotifierItem`.
- The `rshell-tray` thread runs `StatusNotifier::scan_items` once in `StatusNotifier::register`, then each time `recv_timeout(SCAN_INTERVAL)` (500 ms) times out in `TrayWorker::spawn_with` in `src/services/tray_worker.rs`. The shell starts it through `TrayWorker::spawn`, which passes `WATCHER_BUS_NAME`.

The watcher can start while another program owns its bus name, such as the old shell during a restart. `bus_name::claim` then leaves the watcher in the bus's queue for the name, and the bus gives it the name when that program exits. Until then the bus routes every `RegisterStatusNotifierItem` call to the other program, and the `rshell-tray` thread scans all the same.

`TrayRegistry.tla` models both threads, the apps on the bus, and the owner of the watcher's bus name. TLC, the TLA+ model checker, checks every order in which their steps can interleave, over any number of scans. Tests rarely reach these orders, because each one depends on when an app connects relative to a scan.

## Run the check

Run this from anywhere in the repository:

```sh
.claude/skills/verify-tray-registry/run
```

With Nix, run it in the `model-check` dev shell, which provides `java` and the pinned TLA+ tools:

```sh
nix develop .#model-check --command .claude/skills/verify-tray-registry/run
```

The run takes about 35 seconds on a 32-core machine. Without Nix, it needs `java` 8 or newer and `curl`. The first run downloads TLA+ tools 1.7.4 and checks its SHA-256. To run some models only, name them: `run departed stays`.

| Exit | Meaning |
|---|---|
| 0 | Every result matches the property table, and the covered code matches the sync commit. |
| 1 | A result differs from the property table. Read [Judge a result](#judge-a-result). |
| 2 | The tool could not run. The message says why. |
| 3 | The results match, but the covered code changed since the sync commit, or an anchor's code is gone. Read [Update the model after a code change](#update-the-model-after-a-code-change). |

## Properties

Each property is one TLC run with its own `.cfg` file. `run` reads the expected result of each run from the Status column, so a status is either `holds` or `violated by F<n>`, where `F<n>` is a known finding below.

| Model | Property | Promise | Harm when broken | Status |
|---|---|---|---|---|
| `departed` | `DepartedItemLeaves` | Once an app leaves the bus for good, its item leaves the registry for good. | The tray keeps a dead icon, and clicking it fails. | holds |
| `wellknown-shows` | `WellKnownItemShows` | An app that registers under an `org.kde.StatusNotifierItem-*` name and stays on the bus ends up in the registry for good. | A running app has no tray icon. | holds |
| `pathonly-shows` | `PathOnlyItemShows` | An app that registers by object path and stays on the bus ends up in the registry for good. | A running app has no tray icon until rshell or the app restarts. | holds |
| `named-shows` | `NamedItemShows` | An app that registers under a well-known name without the `org.kde.StatusNotifierItem-` prefix and stays on the bus ends up in the registry for good. | A running app has no tray icon until rshell or the app restarts. | holds |
| `stays` | `RegisteredItemStays` | The registry never drops the item of an app that registered and is still on the bus. | A running app's icon disappears or never shows. | holds |

In every property, an app registers when its `RegisterStatusNotifierItem` call reaches the shell's watcher, which is a call sent while the watcher owns its bus name. Until the watcher could wait for the name, the three `ItemShows` promises counted every call an app sent, because the model gave the watcher the name for its whole run. A call sent while another program owns the name goes to that program, so rshell cannot show its item, and the promise no longer covers it. The evidence is commit `3540b78`, the doc comment on `StatusNotifier::register`, and `test_services_status_notifier_register_waiting_watcher_takes_the_name_when_the_owner_exits`, which registers its app only after the name has arrived. The formulas did not change: `Register(a)` gained the guard.

`DepartedItemLeaves` read "Once an app leaves the bus, its item leaves the registry for good" until the F2 fix. The model now lets an app start again under its well-known name and register again, so the promise covers an app that leaves the bus for good. For the same reason, the three `ItemShows` properties count only the registration of the process that stays. The evidence is the F2 fix, the doc comment on `Entries::finish_scan`, and its regression test.

## Known findings

None are open. The next finding is F3.

## Fixed findings

### F1: a registration that landed during a scan was dropped

Fixed in `dd11a82`. The bug came in with `0187f18`. `scan_items` called `ListNames`, then copied the registry keys, then ran `registry.retain(|id, _| active.contains(&id.bus_name))`. An app that connected after `ListNames` and registered before the `retain` lost its item while it was still running. A scan never finds an app that registered by object path under its unique name, such as `:1.99`, so that app's icon stayed missing until rshell or the app restarted. The window was as long as the scan's item reads, up to 1.5 seconds for each item that did not answer.

`scan_items` now copies the registry keys into `known` before `ListNames`, and the commit removes only `departed`, the keys in `known` whose bus name is missing from the reply. A key registered after the copy is not in `known`, so it stays. A key in `known` was registered before `ListNames`, so a missing bus name means its app left. Each half of the fix is needed: reverting either one alone breaks `PathOnlyItemShows` and `RegisteredItemStays` (see [Proof that the check can fail](#proof-that-the-check-can-fail)).

`test_services_status_notifier_scan_items_keeps_path_registration_during_scan` holds a scan between `ListNames` and its commit, registers an app by object path, and checks that the tray shows the app's item through three more scans. It fails without the fix.

### F2: a scan dropped an item whose well-known name was re-owned during the scan

Fixed in `8c8bbaa`. The F1 fix in `dd11a82` left the gap. `scan_items` copied the registry keys, called `ListNames`, and removed every copied key whose bus name the reply missed. An app that registers under a well-known name keeps its `TrayItemIdentity` when it starts again. The lost item went like this:

1. The app registers under its well-known name, and its item is in the registry.
2. A scan copies the registry keys.
3. The app leaves the bus.
4. The scan's `ListNames` misses the name, so the key lands in `departed`.
5. The app starts again, owns the name again, and registers. `register_status_notifier_item` files its item under the same key.
6. The scan's commit removes the keys in `departed`, and the running app's item with them.

No scan finds a name without the `org.kde.StatusNotifierItem-` prefix by itself, so that app's icon stayed missing until the app registered again. The item of an app with a prefixed name came back with the next scan.

`Entries` now notes in `registered` each identity that `register_status_notifier_item` files. `Entries::begin_scan` clears `registered` under the lock that copies the keys, and `Entries::finish_scan` keeps a key in `departed` that is also in `registered`. Such a key registered after the copy, so its registration is newer than the `ListNames` reply that missed its name. The stale item of an app that left for good still goes, because the next scan clears `registered` first.

`test_services_status_notifier_scan_items_keeps_name_reowned_during_scan` holds two scans in a row. The app leaves during the first, and starts again and registers during the second, between that scan's `ListNames` and its commit. The test then checks that the tray shows the second run through three more scans. It fails without the fix. `test_services_status_notifier_finish_scan_keeps_key_registered_since_begin_scan` checks the same order on `Entries` without a bus.

The model had no app of this kind before the fix, and listed it as not covered. With the `Named` apps and `Restart(a)` added and the old commit mirrored (`registry' = (registry \ departed) \cup items`), `RegisteredItemStays` fails in 12 steps.

## Changes to the model

### The watcher can wait for its bus name

Synced on 2026-11-30 from `932ea16` to `3540b78`. `932ea16` is not in the history of `main`: its pull request was rebased before it merged, and `eed0691` and `90f8762` on `main` hold the same covered code. Commits `79834f4` and `3540b78` changed that code. Each change, and what it means for the model:

| Change in the code | Model |
|---|---|
| `StatusNotifier::register` asks for the name through `bus_name::claim`. The request waits in the bus's queue behind an owner that keeps the name, and the watcher gets the name when that owner exits. Before, the watcher asked once and ran without the name when another program owned it. | Changed. The new variable `name` says who owns `WATCHER_BUS_NAME`. The watcher starts as the owner or behind another one, and the new action `NameArrives` hands it the name. `NameArrives` has no fairness, because the other program may never exit. |
| The bus routes `RegisterStatusNotifierItem` to the owner of the name, so no call reaches the watcher while it waits. | Changed. `Register(a)` gained the guard `name = "watcher"`. The model assumed until now that the watcher owned the name for its whole run. |
| `register` serves `WATCHER_PATH` before it asks for the name, as before. With a name that can arrive at any time, the order now decides whether a call that follows the arrival finds its handler. | The model stays: `HandlerRead(a)` handles every call the bus routed. The `Register` anchor now holds the order, and the scratch break of 2026-11-30 shows what the properties catch without it. |
| `register` fails when the bus does not answer the request for the name. Before, it went on without the name. | The model stays. A watcher that did not start has no registry. |
| The worker's loop asks `notifier.claim()` after each turn while it waits, logs the arrival, and sends `TrayResult::Watcher`. | The model stays. The check reads zbus's record of the name, touches no registry state, and does not delay the scan. `Fairness` now says that the worker scans whether it owns the name or waits. |
| `owns_service` became `claim`, and `TrayResult::Registered` became `TrayResult::Watcher`. | The model stays. Neither is a step in the map. |
| Session-bus tests for a second watcher, a waiting watcher, and an owner that allows its replacement. | The model stays. |

`src/services/bus_name.rs` joined the covered files, because the flags in `claim` are what make `NameArrives` the only way the owner of the name changes.

The five properties hold on the changed model, over 686,255 distinct states, 1,004 more than before. The states in which the watcher waits are few, because no call reaches it then. Every order of calls and scans after the name arrives was already in the model, which let an app register at any time after the watcher started.

## Judge a result

`run` prints each counterexample as numbered steps in the code's words, taken from the model's `last` variable.

- **`holds`**: nothing to do.
- **`finding`**: a known finding still reproduces. Confirm that its steps match the pattern in the finding's entry. A different pattern is a new failure that the known finding hides. Treat it as `VIOLATED`.
- **`VIOLATED`**: a new failure. If the steps match a fixed finding, its fix regressed. Replay each step against the code with the [map from the model to the code](#map-from-the-model-to-the-code). If a step cannot happen in the code, the model is wrong. Fix the model and say what was wrong. If every step can happen, the code breaks the promise. Report the steps in the code's words and the harm in one sentence. Do not weaken the property or the model to make it pass.
- **`HOLDS` for a known finding**: the code or the model changed. Confirm in the code that the bug is fixed. Then change its status in the property table to `holds`, and move the finding to a short "Fixed" note with the commit. Revert the fix in a scratch change, mirror it in the model, and confirm that the property fails again.

## Update the model after a code change

1. List the changes: `git diff <sync commit> -- src/services/bus_name.rs src/services/status_notifier.rs src/services/tray_worker.rs`.
2. For each change, find the model action in the map below, and decide which case it is:
   - The change does not alter any step in the map, such as menu code, icon loading, or formatting. The model stays.
   - A step in the map changed shape: a lock was split or merged, a step moved, a new path writes the registry, or a filter changed. Change the model.
   - The promise changed on purpose, and the commit, a doc comment, or a test says so. Change the property, and write down the old wording, the new wording, and the evidence.
3. Change `TrayRegistry.tla` from the code, not from the result. Keep one indivisible step in the code as one action. Update `anchors`, which holds the code each action stands for, and the line numbers in the map.
4. Run the check. If a property passes after a model change, break the new code the way the property guards against in a scratch change, mirror the break in the model, confirm that the check fails, and drop both scratch changes.
5. After you confirm that the model describes the code, set the sync commit below to the commit that holds that code. If the change is not committed yet, commit it first and update the sync commit in a later commit of the same pull request. The repository merges pull request commits unchanged.

For drift built up across many commits that skipped this skill, run `/pstack:maintain-formal-verification-skill`.

## Coverage

Sync commit: `3540b789ada6e7d63682074f907ca963f2f999f5`

Move the sync commit forward only after you confirm that the model describes the code at the new commit. `run` reads the sync commit and the files below from this file, and reports any change to those files since that commit.

| File | Covered code | Model |
|---|---|---|
| `src/services/status_notifier.rs` | `WatcherInterface::register_status_notifier_item`, `Entries::register`, `Entries::begin_scan`, `Entries::finish_scan`, `StatusNotifier::register` (it serves `WATCHER_PATH`, then asks for the name, then runs the first scan), `StatusNotifier::scan_items`, and the `TrayItemIdentity` that `read_item_with`, `parse_service_and_path`, and `NotifierItem::identity` give an item | every watcher action |
| `src/services/tray_worker.rs` | the scan loop in `TrayWorker::spawn_with`, which scans whether the watcher owns its bus name or waits for it, and `TrayWorker::spawn`, which passes `WATCHER_BUS_NAME` | `Fairness` |
| `src/services/bus_name.rs` | `claim`: the flags of the request for the name, and what each reply means | `NameArrives`, and the `name = "watcher"` guard of `Register(a)` |

## Map from the model to the code

Line numbers are at the sync commit.

| Action | Code | One step because |
|---|---|---|
| `Connect(a)`, `Exit(a)`, `Restart(a)` | The app and the bus daemon. | A process gets its names when it connects and loses all of them when it exits. Unique names are never reused. A well-known name is free once its owner exits, and the app's next process owns it again. |
| `NameArrives` | The program that owns `WATCHER_BUS_NAME` and the bus daemon. `bus_name.rs:36-43`: `claim` asks with `ReplaceExisting` and without `DoNotQueue` or `AllowReplacement`, so the watcher waits in the name's queue and keeps the name once it has it. | The bus daemon changes the owner of a name in one step. |
| `Register(a)` | The app's `RegisterStatusNotifierItem` call, which the bus daemon routes to the owner of `WATCHER_BUS_NAME`. `status_notifier.rs:281-282`: the watcher serves `WATCHER_PATH` before it asks for the name, so a call that reaches it finds its handler. | One message, routed once. |
| `HandlerRead(a)` | `status_notifier.rs:131-137`: the service from the sender and the path, then `read_item(&service)`, which calls `read_item_with` (`status_notifier.rs:165-238`). | Up to two `GetAll` round trips that touch no shared state. Only the outcome matters, and it succeeds only while the app is on the bus. |
| `HandlerInsert(a)` | `status_notifier.rs:138-141`: `self.registry.lock()...register(item)`, which runs `Entries::register` (`status_notifier.rs:69-73`): note the identity in `registered` and insert the item. | One registry lock. |
| `ScanCopy` | `status_notifier.rs:308-312`: `Entries::begin_scan` (`status_notifier.rs:76-79`) clears `registered` and copies the registry keys into `known`. | The lock covers only these two. |
| `ScanList` | `status_notifier.rs:313-326`: `ListNames`, then split `known` by `active` into the `identities` to read and `departed`, and add each `org.kde.StatusNotifierItem-*` and `org.freedesktop.StatusNotifierItem-*` name at `ITEM_PATH`. | The bus daemon answers with one snapshot. The rest is local. |
| `ScanRead(a)` | `status_notifier.rs:327-332`: `read_item_with` for one identity. | Up to two `GetAll` round trips outside the lock. |
| `ScanCommit` | `status_notifier.rs:333-336`: `Entries::finish_scan` (`status_notifier.rs:86-95`) removes each key in `departed` that is not in `registered`, then inserts each read item. | One registry lock held for both. |
| `Fairness` | `tray_worker.rs:116` and `tray_worker.rs:135-136`, plus `status_notifier.rs:288`. | The worker scans whenever `recv_timeout(SCAN_INTERVAL)` times out, whatever its claim on the name is. Its check for the name's arrival, `tray_worker.rs:148-154`, reads zbus's record of the name and changes nothing in the registry. |

`anchors` holds the code of each row, and `run` reports a row whose code is gone.

## Bounds and assumptions

The configurations check one app of each kind: `p` registers by object path, `w` registers under an `org.kde.StatusNotifierItem-*` name, and `n` registers under a well-known name without that prefix. `p` connects once and exits at most once, because its next run has another unique name and so another identity. `w` and `n` can exit and start again under the same name any number of times. Each process registers at most once. An app can already be on the bus when the watcher starts. The watcher starts with its bus name, or waits for it behind another program that leaves at any time or never. TLC explores every interleaving of these app lifetimes and the name's arrival with any number of scans, 686,255 distinct states per run. The scan reads its identities in any order, which covers the `BTreeSet` order the code uses.

Until the F2 fix the configurations held `p` and two prefixed apps, `w1` and `w2`, and no app started again. With `p`, `w1`, `w2`, and `n` together, `RegisteredItemStays` held on 2026-11-30 over 90,007,097 distinct states in 192 seconds on a 32-core machine. That is too slow for every run, and the other four properties were not checked at that size.

The model assumes the following:

- An app answers `GetAll` while it is on the bus, inside the method timeout. A live app that does not answer is not modeled.
- An app takes its unique name and its well-known name in one step, before it registers.
- Once the shell's watcher owns `WATCHER_BUS_NAME`, `org.kde.StatusNotifierWatcher`, it owns the name for the rest of its run. `bus_name::claim` never allows its replacement, and a session bus that goes away is not modeled. The session-bus tests register the watcher under names of their own, and the model leaves them out.
- A call sent while another program owns the name reaches that program, never the shell. The model leaves those calls out, because they change nothing in the shell. After the name arrives, rshell shows such an app when a scan finds its prefixed name, or when the app registers again, as an app that follows the owner of the watcher's name does.
- No process registers with the shell's watcher twice.
- An app's next process registers only after the watcher finished the call of its earlier process. Two calls for one identity that are in flight together are not modeled.
- A prefixed name usually carries the process id, so an app's next process owns another name. The model lets `w` start again under the same name, which is the harder case.
- The tray worker keeps scanning, and zbus finishes every call it accepted. An endless stream of tray commands would delay scans, and the model leaves that out.
- `scan_items` returning early because the `org.freedesktop.DBus` proxy or `ListNames` failed changes nothing, so the model leaves it out.

The model does not cover the following:

- the item data, such as the title, the icon, and the status, and whether a scan writes older data over a fresher registration
- menus, activation, and the `RegisteredStatusNotifierItems` property
- an app that gives up its well-known name and stays on the bus, and a name that another app takes over
- one app that appears under two identities, such as its unique name and a well-known name at the same path
- the UI that shows `TrayResult::Items`; the registry stands for what the tray shows after each scan
- `TrayResult::Watcher` and the `System tray` row of Diagnostics, which say whether the watcher owns the name or waits for it
- a watcher that fails to start: `StatusNotifier::register` now fails when the bus does not answer the request for the name, and the worker then reports `TrayResult::RegistrationFailed` and never scans

## Proof that the check can fail

On 2026-11-29, at sync commit `dd11a82`, each scratch break below went into the real code first. `run` exited 3 and named the anchors whose code was gone. The break was then mirrored in the model, as [Update the model after a code change](#update-the-model-after-a-code-change) says, and the properties it guards failed. Both changes were then dropped, and `run` exited 0 again.

| Scratch break in `status_notifier.rs` | Anchors `run` named | Result after mirroring it in the model |
|---|---|---|
| Revert the F1 fix: call `ListNames` before the copy, and run `registry.retain(\|id, _\| active.contains(&id.bus_name));` in place of the loop that removes `departed` | `ScanCopy`, `ScanCommit` | `PathOnlyItemShows` and `RegisteredItemStays` violated in F1's pattern. |
| Keep the copy before `ListNames`, but retain by `active` in place of the loop that removes `departed` | `ScanCommit` | `PathOnlyItemShows` and `RegisteredItemStays` violated: an app connects after `ListNames` and registers before the commit. |
| Keep the loop that removes `departed`, but call `ListNames` before the copy | `ScanCopy` | `PathOnlyItemShows` and `RegisteredItemStays` violated: an app connects after `ListNames` and registers before the copy, so its key lands in `departed`. |
| Delete the loop that removes `departed` | `ScanCommit` | `DepartedItemLeaves` violated: an app registers, leaves the bus, and its item stays forever. |
| Delete the loop that adds `org.kde.StatusNotifierItem-*` names from `ListNames`, and retain by `active` in place of the loop that removes `departed` | `ScanList`, `ScanCommit` | `WellKnownItemShows` violated: a drop like F1's is never repaired. |

Deleting the loop that adds `org.kde.StatusNotifierItem-*` names breaks no property on its own. `register_status_notifier_item` inserts the item of a well-known app that registers, and no scan removes it while the app is on the bus, so the loop is a second way to show that item. `run` still names the `ScanList` anchor for that break.

The regression test fails under the first two breaks. The third break needs a registration between `ListNames` and the copy, and only the model reaches that order.

On 2026-11-30, at sync commit `932ea16`, each scratch break of the F2 fix below went the same way. With the break in the code, `run` exited 3 and named the anchor. With the break mirrored in the model, `run` exited 1 and reported the properties below as violated. Both changes were then dropped, and `run` exited 0 again.

| Scratch break in `Entries` | Anchor `run` named | Result after mirroring it in the model |
|---|---|---|
| `finish_scan` removes every key in `departed`, without the `registered` check | `ScanCommit` | `NamedItemShows` and `RegisteredItemStays` violated in F2's pattern. |
| `register` inserts the item without noting its identity in `registered` | `HandlerInsert` | `NamedItemShows` and `RegisteredItemStays` violated in F2's pattern. |
| `begin_scan` copies the keys without clearing `registered` | `ScanCopy` | `DepartedItemLeaves` violated: an app registers and leaves the bus for good, its key stays in `registered`, and no scan removes its item. |

The first break is the code before the fix, and the session-bus regression test for F2 fails on it. `test_services_status_notifier_finish_scan_keeps_key_registered_since_begin_scan` fails under the second and the third break, and `test_services_status_notifier_finish_scan_removes_departed_key` fails under the third.

On 2026-11-30, at sync commit `3540b78`, the scratch break below tested the model of a watcher that waits for its bus name. With the break in the code, which still compiled, `run` exited 3 and named the anchor. With the break mirrored in the model, `run` exited 1 and reported the properties below as violated. Both changes were then dropped, and `run` exited 0 again.

| Scratch break in `StatusNotifier` | Anchor `run` named | Result after mirroring it in the model |
|---|---|---|
| `register` asks for the name without serving `WATCHER_PATH`, and `claim` serves it once it sees `Claim::Owned`. The tray worker calls `claim` after `register` and after each turn of its loop. | `Register` | `PathOnlyItemShows` and `NamedItemShows` violated: the watcher waits, the bus gives it the name, an app registers before the worker's next `claim`, and the call fails because nothing serves the path. The app stays on the bus and never shows. The same happens when the watcher starts with the name and an app registers during the first scan. |

The mirror added a variable for whether the watcher serves `WATCHER_PATH`, an action for the worker's `claim` that sets it, with weak fairness, and a `HandlerRead(a)` that fails the call while the path is not served. `WellKnownItemShows` held under the break, because a scan finds a prefixed name without any call, and so did `RegisteredItemStays` and `DepartedItemLeaves`, because a call that fails files nothing. With the mirrored model limited to a watcher that starts behind another owner, both properties failed the same way, so the check reaches the wait and not only the start.

The session-bus test of the waiting watcher, `test_services_status_notifier_register_waiting_watcher_takes_the_name_when_the_owner_exits`, does not reach that order. It registers its app after the worker has reported `TrayResult::Watcher(Claim::Owned)`, which the worker sends after the `claim` that serves the path. The session-bus tests were not run under this break.

## Files

- `TrayRegistry.tla`: the model and the properties.
- `departed.cfg`, `wellknown-shows.cfg`, `pathonly-shows.cfg`, `named-shows.cfg`, `stays.cfg`: one TLC run each, with the apps and the property.
- `anchors`: the code each model action stands for.
- `run`: the entry point. It pins the tool, runs TLC, prints the results against the property table, and checks the coverage.

## Tool

The check uses TLA+ tools 1.7.4 (`tla2tools.jar`, SHA-256 `936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88`). `run` caches it in `${XDG_CACHE_HOME:-$HOME/.cache}/rshell-verify/` and refuses a jar with another checksum. To use another copy of the same jar, set `TLA2TOOLS_JAR`. The `model-check` dev shell in `flake.nix` sets `TLA2TOOLS_JAR` to the jar of the nixpkgs `tlaplus` package that `flake.lock` pins, version 1.7.4 with the same checksum. `scripts/check` does not run this check.

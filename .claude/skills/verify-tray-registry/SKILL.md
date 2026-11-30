---
name: verify-tray-registry
description: "Model-check the tray's StatusNotifierWatcher registry with TLA+: register_status_notifier_item and scan_items in src/services/status_notifier.rs, and the scan loop in src/services/tray_worker.rs. Use when a change touches tray registration, the tray scan, or the tray Registry, or when a tray icon goes missing or will not go away."
---

# Verify the tray registry

rshell is the session's StatusNotifierWatcher. Two threads change the shared `Registry` in `src/services/status_notifier.rs`, the map from `TrayItemIdentity` to `NotifierItem` behind every tray icon:

- The zbus executor runs `WatcherInterface::register_status_notifier_item` when an app calls `RegisterStatusNotifierItem`.
- The `rshell-tray` thread runs `StatusNotifier::scan_items` once in `StatusNotifier::register`, then each time `recv_timeout(SCAN_INTERVAL)` (500 ms) times out in `TrayWorker::spawn_with` in `src/services/tray_worker.rs`. The shell starts it through `TrayWorker::spawn`, which passes `WATCHER_BUS_NAME`.

`TrayRegistry.tla` models both threads and the apps on the bus. TLC, the TLA+ model checker, checks every order in which their steps can interleave, over any number of scans. Tests rarely reach these orders, because each one depends on when an app connects relative to a scan.

## Run the check

Run this from anywhere in the repository:

```sh
.claude/skills/verify-tray-registry/run
```

With Nix, run it in the `model-check` dev shell, which provides `java` and the pinned TLA+ tools:

```sh
nix develop .#model-check --command .claude/skills/verify-tray-registry/run
```

The run takes about 25 seconds on a 32-core machine. Without Nix, it needs `java` 8 or newer and `curl`. The first run downloads TLA+ tools 1.7.4 and checks its SHA-256. To run some models only, name them: `run departed stays`.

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
| `departed` | `DepartedItemLeaves` | Once an app leaves the bus, its item leaves the registry for good. | The tray keeps a dead icon, and clicking it fails. | holds |
| `wellknown-shows` | `WellKnownItemShows` | An app that registers under an `org.kde.StatusNotifierItem-*` name and stays on the bus ends up in the registry for good. | A running app has no tray icon. | holds |
| `pathonly-shows` | `PathOnlyItemShows` | An app that registers by object path and stays on the bus ends up in the registry for good. | A running app has no tray icon until rshell or the app restarts. | holds |
| `stays` | `RegisteredItemStays` | The registry never drops the item of an app that registered and is still on the bus. | A running app's icon disappears or never shows. | holds |

## Known findings

None are open. The next finding is F2.

## Fixed findings

### F1: a registration that landed during a scan was dropped

Fixed in `dd11a82`. The bug came in with `0187f18`. `scan_items` called `ListNames`, then copied the registry keys, then ran `registry.retain(|id, _| active.contains(&id.bus_name))`. An app that connected after `ListNames` and registered before the `retain` lost its item while it was still running. A scan never finds an app that registered by object path under its unique name, such as `:1.99`, so that app's icon stayed missing until rshell or the app restarted. The window was as long as the scan's item reads, up to 1.5 seconds for each item that did not answer.

`scan_items` now copies the registry keys into `known` before `ListNames`, and the commit removes only `departed`, the keys in `known` whose bus name is missing from the reply. A key registered after the copy is not in `known`, so it stays. A key in `known` was registered before `ListNames`, so a missing bus name means its app left. Each half of the fix is needed: reverting either one alone breaks `PathOnlyItemShows` and `RegisteredItemStays` (see [Proof that the check can fail](#proof-that-the-check-can-fail)).

`test_services_status_notifier_scan_items_keeps_path_registration_during_scan` holds a scan between `ListNames` and its commit, registers an app by object path, and checks that the tray shows the app's item through three more scans. It fails without the fix.

## Judge a result

`run` prints each counterexample as numbered steps in the code's words, taken from the model's `last` variable.

- **`holds`**: nothing to do.
- **`finding`**: a known finding still reproduces. Confirm that its steps match the pattern in the finding's entry. A different pattern is a new failure that the known finding hides. Treat it as `VIOLATED`.
- **`VIOLATED`**: a new failure. If the steps match a fixed finding, its fix regressed. Replay each step against the code with the [map from the model to the code](#map-from-the-model-to-the-code). If a step cannot happen in the code, the model is wrong. Fix the model and say what was wrong. If every step can happen, the code breaks the promise. Report the steps in the code's words and the harm in one sentence. Do not weaken the property or the model to make it pass.
- **`HOLDS` for a known finding**: the code or the model changed. Confirm in the code that the bug is fixed. Then change its status in the property table to `holds`, and move the finding to a short "Fixed" note with the commit. Revert the fix in a scratch change, mirror it in the model, and confirm that the property fails again.

## Update the model after a code change

1. List the changes: `git diff <sync commit> -- src/services/status_notifier.rs src/services/tray_worker.rs`.
2. For each change, find the model action in the map below, and decide which case it is:
   - The change does not alter any step in the map, such as menu code, icon loading, or formatting. The model stays.
   - A step in the map changed shape: a lock was split or merged, a step moved, a new path writes the registry, or a filter changed. Change the model.
   - The promise changed on purpose, and the commit, a doc comment, or a test says so. Change the property, and write down the old wording, the new wording, and the evidence.
3. Change `TrayRegistry.tla` from the code, not from the result. Keep one indivisible step in the code as one action. Update `anchors`, which holds the code each action stands for, and the line numbers in the map.
4. Run the check. If a property passes after a model change, break the new code the way the property guards against in a scratch change, mirror the break in the model, confirm that the check fails, and drop both scratch changes.
5. After you confirm that the model describes the code, set the sync commit below to the commit that holds that code. If the change is not committed yet, commit it first and update the sync commit in a later commit of the same pull request. The repository merges pull request commits unchanged.

For drift built up across many commits that skipped this skill, run `/pstack:maintain-formal-verification-skill`.

## Coverage

Sync commit: `dd11a82231d58cf1ab11d048fccfc21d037591e6`

Move the sync commit forward only after you confirm that the model describes the code at the new commit. `run` reads the sync commit and the files below from this file, and reports any change to those files since that commit.

| File | Covered code | Model |
|---|---|---|
| `src/services/status_notifier.rs` | `WatcherInterface::register_status_notifier_item`, `StatusNotifier::register` (the first scan), `StatusNotifier::scan_items`, and the `TrayItemIdentity` that `read_item_with`, `parse_service_and_path`, and `NotifierItem::identity` give an item | every watcher action |
| `src/services/tray_worker.rs` | the scan loop in `TrayWorker::spawn_with`, and `TrayWorker::spawn`, which passes `WATCHER_BUS_NAME` | `Fairness` |

## Map from the model to the code

Line numbers are at the sync commit.

| Action | Code | One step because |
|---|---|---|
| `Connect(a)`, `Exit(a)` | The app and the bus daemon. | A process gets its names when it connects and loses all of them when it exits. Unique names are never reused. |
| `Register(a)` | The app's `RegisterStatusNotifierItem` call. | One message. |
| `HandlerRead(a)` | `status_notifier.rs:88-94`: the service from the sender and the path, then `read_item(&service)`, which calls `read_item_with` (`status_notifier.rs:123-196`). | Up to two `GetAll` round trips that touch no shared state. Only the outcome matters, and it succeeds only while the app is on the bus. |
| `HandlerInsert(a)` | `status_notifier.rs:95-99`: `self.registry.lock()...insert(identity, item)`. | One registry lock. |
| `ScanCopy` | `status_notifier.rs:259-265`: copy the registry keys into `known`. | The lock covers only the copy. |
| `ScanList` | `status_notifier.rs:266-279`: `ListNames`, then split `known` by `active` into the `identities` to read and `departed`, and add each `org.kde.StatusNotifierItem-*` and `org.freedesktop.StatusNotifierItem-*` name at `ITEM_PATH`. | The bus daemon answers with one snapshot. The rest is local. |
| `ScanRead(a)` | `status_notifier.rs:280-285`: `read_item_with` for one identity. | Up to two `GetAll` round trips outside the lock. |
| `ScanCommit` | `status_notifier.rs:286-292`: remove each key in `departed`, then insert each read item. | One registry lock held for both. |
| `Fairness` | `tray_worker.rs:107` and `tray_worker.rs:126-127`, plus `status_notifier.rs:240`. | The worker scans whenever `recv_timeout(SCAN_INTERVAL)` times out. |

`anchors` holds the code of each row, and `run` reports a row whose code is gone.

## Bounds and assumptions

The configurations check one app that registers by object path (`p`) and two apps that register under `org.kde.StatusNotifierItem-*` names (`w1`, `w2`). Each app connects at most once, registers at most once, and exits at most once. An app can already be on the bus when the watcher starts. TLC explores every interleaving of these app lifetimes with any number of scans, about 170,000 distinct states per run. The scan reads its identities in any order, which covers the `BTreeSet` order the code uses.

The model assumes the following:

- An app answers `GetAll` while it is on the bus, inside the method timeout. A live app that does not answer is not modeled.
- An app takes its unique name and its well-known name in one step, before it registers.
- The shell's watcher owns `WATCHER_BUS_NAME`, `org.kde.StatusNotifierWatcher`, for its whole run, and no app registers twice. The session-bus tests register the watcher under names of their own, and the model leaves them out.
- The tray worker keeps scanning, and zbus finishes every call it accepted. An endless stream of tray commands would delay scans, and the model leaves that out.
- `scan_items` returning early because the `org.freedesktop.DBus` proxy or `ListNames` failed changes nothing, so the model leaves it out.

The model does not cover the following:

- the item data, such as the title, the icon, and the status, and whether a scan writes older data over a fresher registration
- menus, activation, and the `RegisteredStatusNotifierItems` property
- an app that registers under a bus name without the `org.kde.StatusNotifierItem-` prefix, which the scan treats like an object-path registration
- one app that appears under two identities, such as its unique name and a well-known name at the same path
- the UI that shows `TrayResult::Items`; the registry stands for what the tray shows after each scan

## Proof that the check can fail

On 2026-11-29, at the sync commit, each scratch break below went into the real code first. `run` exited 3 and named the anchors whose code was gone. The break was then mirrored in the model, as [Update the model after a code change](#update-the-model-after-a-code-change) says, and the properties it guards failed. Both changes were then dropped, and `run` exited 0 again.

| Scratch break in `status_notifier.rs` | Anchors `run` named | Result after mirroring it in the model |
|---|---|---|
| Revert the F1 fix: call `ListNames` before the copy, and run `registry.retain(\|id, _\| active.contains(&id.bus_name));` in place of the loop that removes `departed` | `ScanCopy`, `ScanCommit` | `PathOnlyItemShows` and `RegisteredItemStays` violated in F1's pattern. |
| Keep the copy before `ListNames`, but retain by `active` in place of the loop that removes `departed` | `ScanCommit` | `PathOnlyItemShows` and `RegisteredItemStays` violated: an app connects after `ListNames` and registers before the commit. |
| Keep the loop that removes `departed`, but call `ListNames` before the copy | `ScanCopy` | `PathOnlyItemShows` and `RegisteredItemStays` violated: an app connects after `ListNames` and registers before the copy, so its key lands in `departed`. |
| Delete the loop that removes `departed` | `ScanCommit` | `DepartedItemLeaves` violated: an app registers, leaves the bus, and its item stays forever. |
| Delete the loop that adds `org.kde.StatusNotifierItem-*` names from `ListNames`, and retain by `active` in place of the loop that removes `departed` | `ScanList`, `ScanCommit` | `WellKnownItemShows` violated: a drop like F1's is never repaired. |

Deleting the loop that adds `org.kde.StatusNotifierItem-*` names breaks no property on its own. `register_status_notifier_item` inserts the item of a well-known app that registers, and no scan removes it while the app is on the bus, so the loop is a second way to show that item. `run` still names the `ScanList` anchor for that break.

The regression test fails under the first two breaks. The third break needs a registration between `ListNames` and the copy, and only the model reaches that order.

## Files

- `TrayRegistry.tla`: the model and the properties.
- `departed.cfg`, `wellknown-shows.cfg`, `pathonly-shows.cfg`, `stays.cfg`: one TLC run each, with the apps and the property.
- `anchors`: the code each model action stands for.
- `run`: the entry point. It pins the tool, runs TLC, prints the results against the property table, and checks the coverage.

## Tool

The check uses TLA+ tools 1.7.4 (`tla2tools.jar`, SHA-256 `936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88`). `run` caches it in `${XDG_CACHE_HOME:-$HOME/.cache}/rshell-verify/` and refuses a jar with another checksum. To use another copy of the same jar, set `TLA2TOOLS_JAR`. The `model-check` dev shell in `flake.nix` sets `TLA2TOOLS_JAR` to the jar of the nixpkgs `tlaplus` package that `flake.lock` pins, version 1.7.4 with the same checksum. `scripts/check` does not run this check.

---------------------------- MODULE TrayRegistry ----------------------------
(***************************************************************************)
(* The tray's StatusNotifierWatcher registry, as rshell implements it.     *)
(*                                                                         *)
(* Two threads change the shared Registry (status_notifier.rs, a Mutex     *)
(* around Entries, whose items are keyed by TrayItemIdentity):             *)
(*   - the zbus executor runs WatcherInterface::register_status_notifier_  *)
(*     item when an app calls RegisterStatusNotifierItem;                  *)
(*   - the rshell-tray thread runs StatusNotifier::scan_items once in      *)
(*     StatusNotifier::register, then each time recv_timeout(SCAN_INTERVAL)*)
(*     times out in TrayWorker::spawn_with (tray_worker.rs).               *)
(*                                                                         *)
(* The watcher may start while another program owns its bus name. It then  *)
(* waits in the bus's queue for the name (bus_name::claim) and scans all   *)
(* the same. The bus routes RegisterStatusNotifierItem to the name's       *)
(* owner, so apps reach the watcher only once the name has arrived.        *)
(*                                                                         *)
(* Each action below is one indivisible step in that code. SKILL.md maps   *)
(* every action to its lines.                                              *)
(***************************************************************************)

CONSTANTS
    PathOnly,   \* apps that call RegisterStatusNotifierItem with an object
                \* path; the watcher files them under the caller's unique
                \* bus name, which scan_items never discovers by itself
    WellKnown,  \* apps that own an org.kde.StatusNotifierItem-* name, serve
                \* /StatusNotifierItem, and register with that name
    Named       \* apps that own a well-known name without that prefix, serve
                \* /StatusNotifierItem, and register with that name, which
                \* scan_items never discovers by itself

ASSUME /\ PathOnly \cap WellKnown = {}
       /\ PathOnly \cap Named = {}
       /\ WellKnown \cap Named = {}

Apps == PathOnly \cup WellKnown \cup Named

\* Apps the watcher files under a well-known name. When such an app starts
\* again it owns the same name, so the same TrayItemIdentity returns. A
\* path-only app is filed under its unique name, which the bus never reuses,
\* so its next run is another identity.
Reowned == WellKnown \cup Named

VARIABLES
    name,       \* who owns WATCHER_BUS_NAME: "watcher", or "other" while
                \* another program owns it and the watcher waits in the
                \* bus's queue for it (Claim::Waiting)
    life,       \* life[a]: "offline", "online" (its bus name is on the bus), "gone"
    call,       \* call[a]: the latest RegisterStatusNotifierItem call for a:
                \*   "none", "sent", "read" (read_item succeeded), "done"
    current,    \* current[a]: the process of a that is on the bus now sent
                \* that call
    accepted,   \* accepted[a]: register_status_notifier_item inserted the
                \* item of the process of a that is on the bus now
    registry,   \* apps whose TrayItemIdentity is a key of Entries::items
    registered, \* Entries::registered: the identities that registered since
                \* the running scan copied the keys
    scan,       \* where scan_items is: "idle", "copied", "reading"
    known,      \* scan_items' `known`: the registry keys it copied before
                \* ListNames
    departed,   \* scan_items' `departed`: the keys in `known` whose bus name
                \* ListNames did not return
    toRead,     \* identities scan_items has still to read_item_with
    items,      \* scan_items' `items`: identities it read successfully
    last        \* the step just taken, in the code's words; only for traces

vars == <<name, life, call, current, accepted, registry, registered, scan, known,
          departed, toRead, items, last>>

Online == {a \in Apps : life[a] = "online"}

TypeOK ==
    /\ name \in {"other", "watcher"}
    /\ life \in [Apps -> {"offline", "online", "gone"}]
    /\ call \in [Apps -> {"none", "sent", "read", "done"}]
    /\ current \in [Apps -> BOOLEAN]
    /\ accepted \in [Apps -> BOOLEAN]
    /\ registry \subseteq Apps
    /\ registered \subseteq Apps
    /\ scan \in {"idle", "copied", "reading"}
    /\ known \subseteq Apps
    /\ departed \subseteq Apps
    /\ toRead \subseteq Apps
    /\ items \subseteq Apps

(* An app may already be on the bus when the watcher starts, and so may    *)
(* another program that owns the watcher's bus name.                      *)
Init ==
    /\ name \in {"other", "watcher"}
    /\ life \in [Apps -> {"offline", "online"}]
    /\ call = [a \in Apps |-> "none"]
    /\ current = [a \in Apps |-> FALSE]
    /\ accepted = [a \in Apps |-> FALSE]
    /\ registry = {}
    /\ registered = {}
    /\ scan = "idle"
    /\ known = {}
    /\ departed = {}
    /\ toRead = {}
    /\ items = {}
    /\ last = <<IF name = "watcher"
                   THEN "watcher starts and owns its bus name"
                   ELSE "watcher starts and waits for its bus name", "-">>

-----------------------------------------------------------------------------
(* The apps. A process takes its bus names when it connects and loses all *)
(* of them at once when it exits. Unique names are never reused. A        *)
(* well-known name is: the app's next process owns it again.              *)

Connect(a) ==
    /\ life[a] = "offline"
    /\ life' = [life EXCEPT ![a] = "online"]
    /\ last' = <<"app connects to the session bus", a>>
    /\ UNCHANGED <<name, call, current, accepted, registry, registered, scan, known,
                   departed, toRead, items>>

\* The registration belonged to the process that leaves.
Exit(a) ==
    /\ life[a] = "online"
    /\ life' = [life EXCEPT ![a] = "gone"]
    /\ current' = [current EXCEPT ![a] = FALSE]
    /\ accepted' = [accepted EXCEPT ![a] = FALSE]
    /\ last' = <<"app leaves the bus", a>>
    /\ UNCHANGED <<name, call, registry, registered, scan, known, departed, toRead, items>>

Restart(a) ==
    /\ a \in Reowned
    /\ life[a] = "gone"
    /\ life' = [life EXCEPT ![a] = "online"]
    /\ last' = <<"app starts again and owns its bus name again", a>>
    /\ UNCHANGED <<name, call, current, accepted, registry, registered, scan, known,
                   departed, toRead, items>>

\* The bus daemon routes the call to the owner of WATCHER_BUS_NAME, so it
\* reaches the watcher only while the watcher owns the name. The watcher
\* serves WATCHER_PATH before it asks for the name (StatusNotifier::register),
\* so every call that reaches it has its handler. A call sent while another
\* program owns the name goes to that program and changes nothing here.
\*
\* Each process registers with the watcher at most once, and only after the
\* watcher finished the call of the app's earlier process.
Register(a) ==
    /\ name = "watcher"
    /\ life[a] = "online"
    /\ ~current[a]
    /\ call[a] \in {"none", "done"}
    /\ call' = [call EXCEPT ![a] = "sent"]
    /\ current' = [current EXCEPT ![a] = TRUE]
    /\ last' = <<"app calls RegisterStatusNotifierItem", a>>
    /\ UNCHANGED <<name, life, accepted, registry, registered, scan, known, departed,
                   toRead, items>>

-----------------------------------------------------------------------------
(* The watcher's bus name. bus_name::claim asks for it with                *)
(* ReplaceExisting and without DoNotQueue or AllowReplacement: the request *)
(* waits in the name's queue behind an owner that keeps the name, and no   *)
(* program can take the name from the watcher afterwards.                  *)

\* The owner of WATCHER_BUS_NAME, and every program ahead of the watcher in
\* the name's queue, has left the bus, and the bus daemon gives the name to
\* the watcher. They may also stay for good.
NameArrives ==
    /\ name = "other"
    /\ name' = "watcher"
    /\ last' = <<"the other owner leaves, and the bus gives the watcher its bus name", "-">>
    /\ UNCHANGED <<life, call, current, accepted, registry, registered, scan, known,
                   departed, toRead, items>>

-----------------------------------------------------------------------------
(* WatcherInterface::register_status_notifier_item, on the zbus executor. *)

\* read_item(&service): up to two GetAll round trips, one per item interface,
\* that touch no shared state. They answer only while the app is on the bus,
\* and whichever process owns the name answers.
HandlerRead(a) ==
    /\ call[a] = "sent"
    /\ call' = [call EXCEPT ![a] = IF life[a] = "online" THEN "read" ELSE "done"]
    /\ last' = <<IF life[a] = "online"
                    THEN "register_status_notifier_item: read_item succeeds"
                    ELSE "register_status_notifier_item: read_item fails", a>>
    /\ UNCHANGED <<name, life, current, accepted, registry, registered, scan, known,
                   departed, toRead, items>>

\* self.registry.lock().unwrap_or_else(PoisonError::into_inner).register(item):
\* Entries::register inserts the item and notes its identity in `registered`,
\* under one lock.
HandlerInsert(a) ==
    /\ call[a] = "read"
    /\ call' = [call EXCEPT ![a] = "done"]
    /\ registry' = registry \cup {a}
    /\ registered' = registered \cup {a}
    /\ accepted' = [accepted EXCEPT ![a] = current[a]]
    /\ last' = <<"register_status_notifier_item: registry insert", a>>
    /\ UNCHANGED <<name, life, current, scan, known, departed, toRead, items>>

-----------------------------------------------------------------------------
(* StatusNotifier::scan_items, on the rshell-tray thread.                 *)

\* Entries::begin_scan, before ListNames: clear `registered` and copy the
\* registry keys into `known`. The lock covers only these two.
ScanCopy ==
    /\ scan = "idle"
    /\ scan' = "copied"
    /\ known' = registry
    /\ registered' = {}
    /\ last' = <<"scan_items: copy registry keys", "-">>
    /\ UNCHANGED <<name, life, call, current, accepted, registry, departed, toRead, items>>

\* proxy.call("ListNames"): the bus daemon answers with one snapshot. The rest
\* is local: split `known` by `active` into the identities to read and
\* `departed`, then add every prefixed well-known name at ITEM_PATH.
ScanList ==
    /\ scan = "copied"
    /\ scan' = "reading"
    /\ toRead' = (known \cap Online) \cup (Online \cap WellKnown)
    /\ departed' = known \ Online
    /\ known' = {}
    /\ last' = <<"scan_items: ListNames, split known by active, add well-known names", "-">>
    /\ UNCHANGED <<name, life, call, current, accepted, registry, registered, items>>

\* read_item_with(&self.conn, ...) for one identity, outside the lock.
ScanRead(a) ==
    /\ scan = "reading"
    /\ a \in toRead
    /\ toRead' = toRead \ {a}
    /\ items' = IF life[a] = "online" THEN items \cup {a} ELSE items
    /\ last' = <<IF life[a] = "online"
                    THEN "scan_items: read_item_with succeeds"
                    ELSE "scan_items: read_item_with fails", a>>
    /\ UNCHANGED <<name, life, call, current, accepted, registry, registered, scan,
                   known, departed>>

\* Entries::finish_scan, under one lock: remove every key in `departed` that
\* is not in `registered`, then insert every read item. A key that first
\* registered after the copy is not in `departed`, and a key in `departed`
\* that registered again after the copy is in `registered`, so both stay.
ScanCommit ==
    /\ scan = "reading"
    /\ toRead = {}
    /\ scan' = "idle"
    /\ registry' = (registry \ (departed \ registered)) \cup items
    /\ departed' = {}
    /\ items' = {}
    /\ last' = <<"scan_items: remove departed, insert read items", "-">>
    /\ UNCHANGED <<name, life, call, current, accepted, registered, known, toRead>>

-----------------------------------------------------------------------------
Next ==
    \/ NameArrives
    \/ ScanCopy \/ ScanList \/ ScanCommit
    \/ \E a \in Apps :
        \/ Connect(a) \/ Exit(a) \/ Restart(a) \/ Register(a)
        \/ HandlerRead(a) \/ HandlerInsert(a)
        \/ ScanRead(a)

(* The tray worker keeps scanning, whether the watcher owns its bus name   *)
(* or waits for it, and zbus finishes every call it took. The apps and the *)
(* other owner of the name owe nothing: an app may never register, exit,   *)
(* or start again, and the name may never arrive.                          *)
Fairness ==
    /\ WF_vars(ScanCopy)
    /\ WF_vars(ScanList)
    /\ WF_vars(ScanCommit)
    /\ \A a \in Apps :
        /\ WF_vars(ScanRead(a))
        /\ WF_vars(HandlerRead(a))
        /\ WF_vars(HandlerInsert(a))

Spec == Init /\ [][Next]_vars /\ Fairness

-----------------------------------------------------------------------------
(* Properties. Each one is a promise the tray makes to the user.          *)

\* The tray never drops the item of an app that registered and is still on
\* the bus.
RegisteredItemStays ==
    \A a \in Apps : (accepted[a] /\ life[a] = "online") => a \in registry

\* An app that registers with the watcher and stays on the bus ends up in the
\* tray for good. Only the registration of the process that stays counts, and
\* only a call that reached the watcher is a registration.
ItemShows(a) ==
    <>[](life[a] = "online" /\ current[a]) => <>[](a \in registry)

WellKnownItemShows == \A a \in WellKnown : ItemShows(a)

PathOnlyItemShows == \A a \in PathOnly : ItemShows(a)

NamedItemShows == \A a \in Named : ItemShows(a)

\* Once an app leaves the bus for good, its item leaves the tray for good.
DepartedItemLeaves ==
    \A a \in Apps : <>[](life[a] = "gone") => <>[](a \notin registry)

=============================================================================

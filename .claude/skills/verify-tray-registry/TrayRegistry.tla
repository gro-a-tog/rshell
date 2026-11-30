---------------------------- MODULE TrayRegistry ----------------------------
(***************************************************************************)
(* The tray's StatusNotifierWatcher registry, as rshell implements it.     *)
(*                                                                         *)
(* Two threads change the shared Registry (status_notifier.rs, a Mutex     *)
(* around a BTreeMap keyed by TrayItemIdentity):                           *)
(*   - the zbus executor runs WatcherInterface::register_status_notifier_  *)
(*     item when an app calls RegisterStatusNotifierItem;                  *)
(*   - the rshell-tray thread runs StatusNotifier::scan_items once in      *)
(*     StatusNotifier::register, then each time recv_timeout(SCAN_INTERVAL)*)
(*     times out in TrayWorker::spawn_with (tray_worker.rs).               *)
(*                                                                         *)
(* Each action below is one indivisible step in that code. SKILL.md maps   *)
(* every action to its lines.                                              *)
(***************************************************************************)

CONSTANTS
    PathOnly,   \* apps that call RegisterStatusNotifierItem with an object
                \* path; the watcher files them under the caller's unique
                \* bus name, which scan_items never discovers by itself
    WellKnown   \* apps that own an org.kde.StatusNotifierItem-* name, serve
                \* /StatusNotifierItem, and register with that name

ASSUME PathOnly \cap WellKnown = {}

Apps == PathOnly \cup WellKnown

VARIABLES
    life,       \* life[a]: "offline", "online" (its bus name is on the bus), "gone"
    call,       \* call[a]: a's RegisterStatusNotifierItem call:
                \*   "none", "sent", "read" (read_item succeeded), "done"
    accepted,   \* accepted[a]: register_status_notifier_item inserted a's item
    registry,   \* apps whose TrayItemIdentity is a key of the Registry
    scan,       \* where scan_items is: "idle", "copied", "reading"
    known,      \* scan_items' `known`: the registry keys it copied before
                \* ListNames
    departed,   \* scan_items' `departed`: the keys in `known` whose bus name
                \* ListNames did not return
    toRead,     \* identities scan_items has still to read_item_with
    items,      \* scan_items' `items`: identities it read successfully
    last        \* the step just taken, in the code's words; only for traces

vars == <<life, call, accepted, registry, scan, known, departed, toRead, items, last>>

Online == {a \in Apps : life[a] = "online"}

TypeOK ==
    /\ life \in [Apps -> {"offline", "online", "gone"}]
    /\ call \in [Apps -> {"none", "sent", "read", "done"}]
    /\ accepted \in [Apps -> BOOLEAN]
    /\ registry \subseteq Apps
    /\ scan \in {"idle", "copied", "reading"}
    /\ known \subseteq Apps
    /\ departed \subseteq Apps
    /\ toRead \subseteq Apps
    /\ items \subseteq Apps

(* An app may already be on the bus when the watcher starts. *)
Init ==
    /\ life \in [Apps -> {"offline", "online"}]
    /\ call = [a \in Apps |-> "none"]
    /\ accepted = [a \in Apps |-> FALSE]
    /\ registry = {}
    /\ scan = "idle"
    /\ known = {}
    /\ departed = {}
    /\ toRead = {}
    /\ items = {}
    /\ last = <<"watcher starts", "-">>

-----------------------------------------------------------------------------
(* The apps. A process takes its bus names when it connects and loses all *)
(* of them at once when it exits. Unique names are never reused.          *)

Connect(a) ==
    /\ life[a] = "offline"
    /\ life' = [life EXCEPT ![a] = "online"]
    /\ last' = <<"app connects to the session bus", a>>
    /\ UNCHANGED <<call, accepted, registry, scan, known, departed, toRead, items>>

Exit(a) ==
    /\ life[a] = "online"
    /\ life' = [life EXCEPT ![a] = "gone"]
    /\ last' = <<"app leaves the bus", a>>
    /\ UNCHANGED <<call, accepted, registry, scan, known, departed, toRead, items>>

Register(a) ==
    /\ life[a] = "online"
    /\ call[a] = "none"
    /\ call' = [call EXCEPT ![a] = "sent"]
    /\ last' = <<"app calls RegisterStatusNotifierItem", a>>
    /\ UNCHANGED <<life, accepted, registry, scan, known, departed, toRead, items>>

-----------------------------------------------------------------------------
(* WatcherInterface::register_status_notifier_item, on the zbus executor. *)

\* read_item(&service): up to two GetAll round trips, one per item interface,
\* that touch no shared state. They answer only while the app is on the bus.
HandlerRead(a) ==
    /\ call[a] = "sent"
    /\ call' = [call EXCEPT ![a] = IF life[a] = "online" THEN "read" ELSE "done"]
    /\ last' = <<IF life[a] = "online"
                    THEN "register_status_notifier_item: read_item succeeds"
                    ELSE "register_status_notifier_item: read_item fails", a>>
    /\ UNCHANGED <<life, accepted, registry, scan, known, departed, toRead, items>>

\* self.registry.lock().unwrap_or_else(PoisonError::into_inner)
\*     .insert(identity, item)
HandlerInsert(a) ==
    /\ call[a] = "read"
    /\ call' = [call EXCEPT ![a] = "done"]
    /\ registry' = registry \cup {a}
    /\ accepted' = [accepted EXCEPT ![a] = TRUE]
    /\ last' = <<"register_status_notifier_item: registry insert", a>>
    /\ UNCHANGED <<life, scan, known, departed, toRead, items>>

-----------------------------------------------------------------------------
(* StatusNotifier::scan_items, on the rshell-tray thread.                 *)

\* Copy the registry keys into `known` under the lock, before ListNames. The
\* lock covers only the copy.
ScanCopy ==
    /\ scan = "idle"
    /\ scan' = "copied"
    /\ known' = registry
    /\ last' = <<"scan_items: copy registry keys", "-">>
    /\ UNCHANGED <<life, call, accepted, registry, departed, toRead, items>>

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
    /\ UNCHANGED <<life, call, accepted, registry, items>>

\* read_item_with(&self.conn, ...) for one identity, outside the lock.
ScanRead(a) ==
    /\ scan = "reading"
    /\ a \in toRead
    /\ toRead' = toRead \ {a}
    /\ items' = IF life[a] = "online" THEN items \cup {a} ELSE items
    /\ last' = <<IF life[a] = "online"
                    THEN "scan_items: read_item_with succeeds"
                    ELSE "scan_items: read_item_with fails", a>>
    /\ UNCHANGED <<life, call, accepted, registry, scan, known, departed>>

\* Under one lock: registry.remove for every key in `departed`, then
\* registry.insert for every read item. A key registered after the copy is
\* not in `departed`, so it stays.
ScanCommit ==
    /\ scan = "reading"
    /\ toRead = {}
    /\ scan' = "idle"
    /\ registry' = (registry \ departed) \cup items
    /\ departed' = {}
    /\ items' = {}
    /\ last' = <<"scan_items: remove departed, insert read items", "-">>
    /\ UNCHANGED <<life, call, accepted, known, toRead>>

-----------------------------------------------------------------------------
Next ==
    \/ ScanCopy \/ ScanList \/ ScanCommit
    \/ \E a \in Apps :
        \/ Connect(a) \/ Exit(a) \/ Register(a)
        \/ HandlerRead(a) \/ HandlerInsert(a)
        \/ ScanRead(a)

(* The tray worker keeps scanning, and zbus finishes every call it took.  *)
(* The apps owe nothing: they may never register or never exit.           *)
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

\* An app that registers and stays on the bus ends up in the tray for good.
ItemShows(a) ==
    (<>[](life[a] = "online") /\ <>(call[a] /= "none")) => <>[](a \in registry)

WellKnownItemShows == \A a \in WellKnown : ItemShows(a)

PathOnlyItemShows == \A a \in PathOnly : ItemShows(a)

\* Once an app leaves the bus, its item leaves the tray for good.
DepartedItemLeaves ==
    \A a \in Apps : [](life[a] = "gone" => <>[](a \notin registry))

=============================================================================

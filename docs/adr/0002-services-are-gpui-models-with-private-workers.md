# Services are GPUI models that own private workers

`ShellApp` holds 95 fields, owns every subsystem, and is also the bar's root view. A 50 ms loop drains seven worker handles through `pub cmd_tx` and `pub result_rx`, and that loop hides missing notifies. rshell replaces this with a layered tree. Each service becomes its own GPUI model, such as `Model<VolumeState>`, under `src/services/<name>/`. The model owns a private worker thread built on one runtime in `src/services/worker/`, and applies its reports on the GPUI thread. Views live under `src/ui/` and read the models they need in render, so GPUI's read tracking redraws exactly the windows that read a changed model. `ShellApp` shrinks to `ui::shell::ShellState`, which holds windows, outputs and popups. `docs/design/architecture-sketch.md` holds the types and the lanes.

## Considered options

- **One root store with GPUI-free actor services** (an `Intent`/`Msg`/`Effect` funnel). Rejected:
  - Every dispatch dirties every window that reads the store, so read tracking is lost.
  - The single reducer grows back into `handle_update`.
  - One action crosses five to seven files.
- **Feature slices** (`features/<name>/` holding worker, state and views). Rejected:
  - Compositor, config, appearance and clock feed many features and belong to none.
  - A `forbid` on a slice would also bind its worker, so the blocking backstop falls to path regexes.
- **Keep `ShellApp` and add rules.** Rejected. The rules exist today as judgment, and they keep failing.

## Consequences

- **The tree is layered:** `cli` → `ui` → `services` → `model`, `domain`, `theme`. `services` never imports `ui`.
- **Every module with children is a directory** whose `mod.rs` holds only wiring.
- **`Services` holds a handle to every model.** `Services::start` and the test-only `Services::fake` build them, and the compiler checks that both name every field.
- **Each worker is a named thread,** so the shell runs about 22 of them. In exchange, GPUI's background pool runs only CPU work and timers.
- **The pollers go:** the 50 ms, 1 s, 250 ms and 500 ms loops are deleted. Each service lane adds a scenario test for every user action whose poll branch it deletes.

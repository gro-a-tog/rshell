# Architecture sketch: modules, services, and entity state

This is the target shape for rshell's module tree, its service API, and its entity state. It is a sketch: the Rust below has `todo!()` bodies, and `src/` implements only lanes 1 to 3 of it so far. The lanes at the end build it one pull request at a time. The decisions behind it are recorded in ADRs [0002](../adr/0002-services-are-gpui-models-with-private-workers.md), [0003](../adr/0003-blocking-work-needs-a-blocking-token.md) and [0004](../adr/0004-every-entity-is-a-model.md).

GPUI citations are under `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/gpui-pre-0.3.11/src/`, the crate behind `gpui-kit = "=0.9.0"`. Current code is cited at `main` `1777ac0`.

## Problem

rshell keeps three rules by judgment, and each has already failed:

- **Blocking work stays off the GPUI thread.** Blocking adapters are `pub`, and four pieces of work still run on the GPUI thread:
  - launcher `try_exec_exists` in render;
  - slideshow `exists`/`is_dir` in a click handler;
  - the notification `Mutex`, locked in render;
  - `PopupBlur::start`, in render.

  Weather, PAM and quick controls also block GPUI's background pool, which runs GPUI's timers too (`executor.rs:200`).
- **A state change calls `cx.notify()`.** `a28c170` and `08f4c47` were missing notifies. Today a dozen user actions and several background paths still change state with no notify. A 50 ms loop and a 1 s tick hide the misses.
- **The module layout.** `ShellApp` has 95 fields and lives in `src/app.rs` (5,184 lines). Every `src/app/*` file can write every field, and the bar is the shell's own root view. `src/capture/mod.rs` holds code and inline tests, `main.rs` holds the whole CLI, and `src/layer_shell.rs` opens with a file-level `#![expect]`.

The shape has to honour these constraints:

- **The lint regime.** `dead_code` and `unused_imports` are `forbid`, so an unconsumed `pub use` fails the build. Crate-root items stay private. Suppressions are item-level `#[expect]`. `std::thread::spawn` is banned (#18). Since #16, `scripts/check` runs its source checks through one Perl `scan`.
- **Clippy facts.** `disallowed-methods` is crate-wide. A module's `#![forbid(clippy::disallowed_methods)]` makes any nested `#[expect]` a hard error, E0453 (probes 10 and 12 in the grounding).
- **GPUI mechanics:**
  - a notify reaches only the windows that read the entity in their last draw (`app.rs:3173`);
  - a notify during a draw is dropped (`window.rs:171-196`);
  - test mode draws dirty windows synchronously;
  - a wake from a real thread breaks the deterministic test scheduler.
- **Written-down choices** that must survive:
  - one owner of confirmed compositor state, where a click is a typed intent and only compositor evidence moves the selection (`acd2015`);
  - a bounded `try_send` command queue (`2c04916`);
  - service lifetimes tied to their owner;
  - device work kept in order;
  - fixture backends;
  - an offline constructor (`8c62702`);
  - stale-result rejection;
  - the public API, byte for byte.

## Usage (caller's view)

### The rules an agent reads

The module docs of `src/model.rs` and `src/services/mod.rs` hold these rules, and the final lane mirrors them in `AGENTS.md`.

```text
Entities   Every entity is a Model<S>, built with Model::new. S is plain Rust with private fields.
  Read     services.volume.read(cx).state()  in render. GPUI redraws each window that read it.
  Change   entity.change(cx, |state, cx| state.verb(.., cx))  from a listener, task or test.
           change always notifies. Nothing else can reach &mut S.
  Views    impl View for BarState { fn render(&self, ..) }. Render cannot change state.
  Time     cx.background_executor().now() and Timed, so tests drive deadlines with advance_clock.
  Never    cx.new, cx.notify(), window.refresh(), Instant::now() on the GPUI thread: clippy rejects them.
Services   A service is a Model<S> in src/services/<name>/ that owns its worker thread.
  Block    only in a fn that takes &Blocking. Only the worker runtime makes a Blocking, on a thread
           it started, and the compiler refuses to export a fn that takes one past services.
  New      copy src/services/volume/ (mod.rs, state.rs, worker.rs, *_tests.rs), then add a field to
           Services. The compiler lists every place that must name it.
Tests      One scenario test per user action in src/ui/scenario_tests/, with Probed and Rerender.
```

### Call site 1: a view reads a service and sends a request (`src/ui/system_menu/controls.rs`)

```rust
pub(super) fn volume_row(services: &Services, cx: &mut App) -> impl IntoElement {
    let tokens = services.appearance.read(cx).state().tokens().clone();
    let label = services.volume.read(cx).state().label(); // tracked read: "Muted" | "55%" | "Unavailable"
    let volume = services.volume.clone();
    row("Volume", label, &tokens).child(
        materials::control("volume-increase", &tokens, ControlState::Resting)
            .debug_selector(|| "volume-increase".into()) // a no-op outside test builds (div.rs:908-923)
            .on_click(move |_, _, cx| volume.change(cx, |volume, cx| volume.adjust(5, cx))),
    )
}
```

The view never calls `cx.notify()` or `shell.update`, and holds no worker handle. Today the same action runs `Control::adjust` → `ShellApp::adjust_volume(&mut self, i8)`, which takes no `cx` (`app.rs:1862`) → `cmd_tx.send` → the 50 ms loop.

### Call site 2: the scenario test for that action (`src/ui/scenario_tests/system_menu.rs`)

```rust
#[gpui_kit::test]
fn test_ui_system_menu_volume_increase_click_rerenders(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        let (services, fakes) = cx.update(Services::fake); // every model, no threads, no bus
        fakes.volume.post(VolumeReport::Reading(VolumeReading { volume: 0.5, muted: false }));
        cx.run_until_parked();
        fakes.volume.take_commands(); // the startup Read
        let menu_services = services.clone();
        let mut menu = Probed::open(cx, move |window, cx| {
            Model::new(cx, |cx| SystemMenuState::new(menu_services, window, cx))
        });

        // -- Exec
        menu.click("volume-increase")?;
        let reply = menu.watch(cx, &services.volume);
        fakes.volume.post(VolumeReport::Adjusted(VolumeReading { volume: 0.55, muted: false }));

        // -- Check
        assert_eq!(fakes.volume.take_commands(), [VolumeCommand::Adjust(5)]);
        reply.check(cx)?; // Volume notified once, and the menu window drew again
        assert_eq!(cx.read(|cx| services.volume.read(cx).state().percentage()), Some(55));
        Ok(())
    });
}
```

The test thread plays the worker. Nothing sleeps, and no real thread wakes the scheduler. The click is a real `simulate_click` at the element's `debug_bounds`, so the test also proves the listener is wired.

## Shape

### Module tree

The tree has two layers, plus a crate-level entity module. Dependencies run one way: `main` → `cli` → `ui` → `services` → `model`, `domain`, `theme`. `services` never imports `ui`.

- **Module roots.** Every module with children is a directory, and its `mod.rs` holds only docs and a `Modules` region. `main.rs` holds only its `Modules` region, the `use` lines `main` needs, and a one-line `main`. `scripts/check` enforces both.
- **Tests.** Tests that would sit in a `mod.rs` go to a sibling `mod_tests.rs`. Large test modules move to sibling `*_tests.rs` files.

```text
src/
  main.rs            Modules; `use error::{Error, Failure, Result};` (private, consumed); `use std::process::ExitCode;`
                     fn main() -> ExitCode { cli::run(std::env::args().skip(1)) }
  error.rs logging.rs domain.rs
  model.rs           Model<S>, View, Change, Timed, Measured, input_state       + model_tests.rs
  cli/               mod.rs · args.rs (RunMode, Args::parse; pure, quirks kept) + args_tests.rs
                     client.rs (the socket client; blocks on main before GPUI starts)
                     print.rs (one fn per print site, each with its own scoped expect)
                     run.rs (run -> ExitCode: exit codes 0/1/2) · launch.rs (gpui_kit::application().run, fonts)
  theme/             mod.rs · tokens.rs (was theme.rs) + tokens_tests.rs · materials.rs
  services/
    mod.rs           a private `mod` per service; `pub use` of each model and its state type;
                     `pub use registry::{Services, Startup};` and, under cfg(test), Fakes, FakeWorker
                     and each service's protocol enums
    registry.rs      Services, Startup, Fakes (cfg(test))
    worker/          the runtime and the blocking helpers several services share
      mod.rs · runtime.rs (Blocking, Worker, Spawned, Mailbox, Input, Sink, once, Latest, Ticket,
      FakeWorker) + runtime_tests.rs · process.rs (run_bounded) · hyprland_ipc.rs (Ipc) ·
      desktop_files.rs (discovery, icons, TryExec) · dbus.rs
    hyprland.rs      pure protocol: Event, parse_event, Snapshot, Monitor, SocketPaths, IpcError
    desktop_entry.rs pure: DesktopEntry, parsing, split_exec, launch argv
    notices/         Notices: failure history and the OSD flash (no worker)
    appearance/ backlight/ battery/ capture/ clipboard/ clock/ command_socket/ compositor/ config/
    greetd/ keep_awake/ launcher/ lock_keys/ media/ network/ night_light/ notifications/
    popup_surfaces/ quick_controls/ sensors/ tray/ volume/ wallpaper/ weather/ workspace_drag/
                     each: mod.rs · state.rs (the Model's S) · worker.rs or worker/ · optional pure
                     files (session.rs, history.rs, catalog.rs, settings.rs, protocol.rs) · *_tests.rs
  ui/
    mod.rs           #![forbid(clippy::disallowed_methods)] + Modules;
                     pub use shell::open, greeter::open, harness::{open_smoke, open_layer_shell_test, open_capture_test}
    shell/           mod.rs · root.rs (ShellState: windows, outputs, popups) · open.rs · windows.rs (deferred opens)
    bar/             mod.rs · view.rs (BarState) · workspaces.rs · status.rs · controls.rs · clock.rs
    system_menu/ settings/ launcher/ clipboard/ overview/ dock/ toast/ tooltip/ diagnostics/
    background/ workspace_drag/ emerge/ greeter/          each: mod.rs · view.rs · parts
    harness/         smoke.rs · layer_shell.rs (was src/layer_shell.rs) · capture_test.rs
    scenario_tests/  mod.rs · support.rs (run_scenario, Probed, Rerender) · bar.rs · system_menu.rs · …
```

These files go away:

- `app.rs` and `app/` become `ui/`, `top_bar.rs` becomes `ui/bar/`, and `greeter.rs` becomes `ui/greeter/`.
- `application.rs` becomes `services/compositor/coordinator.rs`.
- `capture/` becomes `services/capture/`, with its harness in `ui/harness/`.
- `theme.rs` becomes `theme/tokens.rs`, and `layer_shell.rs` becomes `ui/harness/layer_shell.rs`.

Two cycles disappear with them: `app` ↔ `top_bar`, and greeter → `top_bar` → `app`, because the clock formatting moves to `ui/bar/clock.rs`.

### Building block 1: `Model<S>` (`src/model.rs`)

```rust
//! Every entity rshell owns is a Model<S>. Its state changes only through `change`, which
//! notifies. clippy.toml bans every other way to build an entity or to notify.

/// An entity whose state is `S`. The field is private to this module, so `&mut S` exists only
/// inside `change`. Every GPUI path that hands out `&mut Model<S>` (Entity::update, cx.listener,
/// observe, subscribe) reaches only `state` and `change`.
pub struct Model<S> { state: S }

impl<S: 'static> Model<S> {
    /// The one way to build an entity (AppContext::new, gpui.rs:178, is banned elsewhere).
    #[expect(clippy::disallowed_methods, reason = "Model::new is the one entity constructor")]
    pub fn new<C: AppContext>(cx: &mut C, build: impl FnOnce(&mut Context<Self>) -> S) -> Entity<Self> {
        cx.new(|cx| Self { state: build(cx) })
    }
    pub fn state(&self) -> &S { &self.state }
    /// Change the state, then notify (context.rs:216). Do not call it from render: GPUI drops a
    /// notify made while a window draws.
    #[expect(clippy::disallowed_methods, reason = "Model::change is the one place that notifies")]
    pub fn change<R>(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut S, &mut Context<Self>) -> R) -> R {
        let result = f(&mut self.state, cx);
        cx.notify();
        result
    }
}

/// A view renders from `&self`, so render cannot change state.
pub trait View: Sized + 'static {
    fn render(&self, window: &mut Window, cx: &mut Context<Model<Self>>) -> impl IntoElement;
}

impl<S: View> Render for Model<S> { // element.rs:166
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.state.render(window, cx)
    }
}

/// Change a model through its handle, from any AppContext: App in a listener, AsyncApp in a
/// task, TestAppContext in a test.
pub trait Change<S: 'static> {
    type Output<R>;
    fn change<C: AppContext, R>(&self, cx: &mut C, f: impl FnOnce(&mut S, &mut Context<Model<S>>) -> R) -> Self::Output<R>;
}
impl<S: 'static> Change<S> for Entity<Model<S>> { type Output<R> = R; /* update (entity_map.rs:497) + change */ }
impl<S: 'static> Change<S> for WeakEntity<Model<S>> { type Output<R> = Option<R>; /* None once released (:803) */ }

/// A flag that is on until a deadline on GPUI's clock. At the deadline it re-renders its model.
/// It replaces every `*_until: Option<Instant>` field and the 50 ms expiry checks.
#[derive(Default)]
pub struct Timed { until: Option<Instant>, _timer: Option<Task<()>> }
impl Timed {
    pub fn is_on(&self, now: Instant) -> bool { self.until.is_some_and(|until| now < until) }
    pub fn start<S: 'static>(&mut self, duration: Duration, cx: &mut Context<Model<S>>) {
        todo!("until = background_executor().now() + duration (executor.rs:192); \
               _timer = cx.spawn(timer(duration).await; this.change(cx, |_, _| ()))")
    }
}

/// Bounds an element measured in prepaint and a later handler reads, such as a popup anchor.
/// Geometry only. It is the one sanctioned Cell in entity state.
#[derive(Clone, Default)]
pub struct Measured { bounds: Rc<Cell<Option<Bounds<Pixels>>>> }

/// gpui_component's InputState notifies inside its own methods. It is the one entity that is
/// not a Model.
#[expect(clippy::disallowed_methods, reason = "InputState is gpui_component's entity")]
pub fn input_state<C: AppContext>(cx: &mut C, build: impl FnOnce(&mut Context<InputState>) -> InputState) -> Entity<InputState> {
    cx.new(build)
}
```

Why this closes the notify problem:

- **One constructor.** `AppContext::new`, `AppContext::insert_entity`, `Window::use_state` and `Window::use_keyed_state` are banned everywhere except here. Each of them creates an entity (`gpui.rs:178`, `:187`; `window.rs:4565`, `:4591`). So every entity rshell owns is a `Model<S>`.
- **One path to `&mut S`.** It is `change`, and `change` always notifies.
- **One redraw.** `Context::notify`, `App::notify`, `App::refresh_windows` and `Window::refresh` are banned outside this file, so a redraw comes only from a `change`.
- **Read-only render.** `View::render(&self)` cannot change state.
- **What remains:**
  - Interior mutability (`Cell`, `RefCell`) inside `S`, which a `scripts/check` scan rejects outside `Measured`.
  - A `change` on another model made from render, which GPUI drops. Tests cover it.

### Building block 2: the worker runtime and `Blocking` (`src/services/worker/runtime.rs`)

```rust
//! The worker runtime: the only code that starts threads, waits on channels, or makes a Blocking.

/// Proof that the code runs on a thread this runtime started, where blocking is allowed. The
/// runtime makes one on each worker, helper and one-shot thread and lends it to the body.
/// It is !Send and !Sync, so it never leaves that thread. It deliberately has no Default and
/// no public constructor: a constructor anyone in `services` could call would let a model block
/// the GPUI thread. `private_interfaces = "forbid"` stops any fn that takes one from being
/// exported past `services`.
pub(in crate::services) struct Blocking { _thread_bound: PhantomData<*const ()> }

/// A model's end of its worker thread. Dropping it closes the queue, and the thread ends at its
/// next wait. The listener task ends with the model.
pub(in crate::services) struct Worker<C, R> {
    commands: Option<mpsc::SyncSender<C>>, // None: the thread never started
    failure: Option<Failure>,               // why it never started
    done: async_channel::Receiver<()>,      // closes when the thread returns
    _listener: Task<()>,
    _reports: PhantomData<fn(R)>,
}

/// A started worker whose reports nobody applies yet. Only `listen` turns it into a Worker,
/// so no model can hold a worker whose reports are dropped.
#[must_use = "apply the reports with Spawned::listen"]
pub(in crate::services) struct Spawned<C, R> { /* commands, reports, done, failure */ }

/// The worker thread's end of its channels. Only the body passed to `spawn` holds one.
pub(in crate::services) struct Mailbox<C, R> { commands: mpsc::Receiver<C>, sink: Sink<R>, _done: async_channel::Sender<()> }
/// Posts reports from helper threads and zbus handlers. Clone + Send. Never blocks.
#[derive(Clone)]
pub(in crate::services) struct Sink<R> { reports: async_channel::Sender<R> }
pub(in crate::services) enum Input<C> { Command(C), Tick }

/// Correlates requests whose older results must be dropped: config saves, wallpaper applies,
/// tray menus, picker launches. It replaces the hand-rolled generation and request-id fields.
#[derive(Default)]
pub(in crate::services) struct Latest { issued: u64 }
/// `pub` with a private field, because cfg(test) re-exported protocol enums carry it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ticket(u64);

/// The test thread's end of a worker that has no thread.
#[cfg(test)]
pub struct FakeWorker<C, R> { commands: mpsc::Receiver<C>, sink: Sink<R> }

const QUEUE_CAPACITY: usize = 16; // the session's bound today: saturation fails visibly (2c04916)

impl<C: Send + 'static, R: Send + 'static> Worker<C, R> {
    /// Start `body` on a thread named `name` ("rshell-volume") with a Blocking for that thread.
    /// If the OS refuses the thread, log it with error! and return a stopped worker whose
    /// `send` fails and whose `failure` says why: the feature runs without its worker, as
    /// AGENTS.md asks. An essential service checks `failure` at startup and exits.
    #[expect(clippy::disallowed_methods, reason = "the runtime is the one place that starts threads")]
    pub fn spawn(name: &'static str, body: impl FnOnce(&Blocking, Mailbox<C, R>) + Send + 'static) -> Spawned<C, R> {
        todo!("sync_channel(QUEUE_CAPACITY), async_channel::unbounded(), Builder::new().name(..).spawn")
    }
    /// Like `spawn`, but an unread report is replaced by the next one (capture frames).
    pub fn spawn_latest(name: &'static str, body: impl FnOnce(&Blocking, Mailbox<C, R>) + Send + 'static) -> Spawned<C, R> {
        todo!("async_channel::bounded(1) + Sender::force_send")
    }
    #[cfg(test)]
    pub fn fake() -> (Spawned<C, R>, FakeWorker<C, R>) { todo!("the same channels, no thread") }
    /// Queue a command. Never blocks: a full queue or a stopped worker is an Err.
    pub fn send(&self, command: C) -> crate::Result<()> { todo!("SyncSender::try_send") }
    pub fn failure(&self) -> Option<&Failure> { self.failure.as_ref() }
    /// Close the queue and resolve once the thread has returned. Nothing joins: the thread's
    /// `done` sender drops when its body returns. Await it in on_app_quit (context.rs:195).
    pub fn close(&mut self) -> impl Future<Output = ()> + 'static { todo!() }
}

impl<C, R: Send + 'static> Spawned<C, R> {
    /// Apply each report, in order, on the GPUI thread through Model::change, so every report
    /// notifies. The task holds a WeakEntity, so it ends with the model.
    pub fn listen<S: 'static>(self, cx: &mut Context<Model<S>>, apply: fn(&mut S, R, &mut Context<Model<S>>)) -> Worker<C, R> {
        todo!("cx.spawn (context.rs:225): while let Ok(r) = reports.recv().await { if this.change(cx, |s, cx| apply(s, r, cx)).is_none() { break } }")
    }
}

impl<C, R: Send + 'static> Mailbox<C, R> {
    /// The next command, or Tick once `cadence` passes with none. None once the model is gone.
    #[expect(clippy::disallowed_methods, reason = "the worker thread waits here for commands")]
    pub fn next(&self, cadence: Option<Duration>) -> Option<Input<C>> { todo!("recv / recv_timeout") }
    /// Returns false once the model is gone; the body should then return.
    pub fn post(&self, report: R) -> bool { todo!("try_send") }
    pub fn sink(&self) -> Sink<R> { self.sink.clone() }
    /// A second named thread of the same worker, such as the Hyprland event reader.
    pub fn spawn_helper(&self, name: &'static str, body: impl FnOnce(&Blocking, Sink<R>) + Send + 'static) -> crate::Result<()> { todo!() }
}

/// One blocking job on its own named thread, such as the startup config load or fc-match.
/// It never touches GPUI's pool, which also runs GPUI's timers.
pub(in crate::services) fn once<T: Send + 'static>(name: &'static str, job: impl FnOnce(&Blocking) -> crate::Result<T> + Send + 'static) -> impl Future<Output = crate::Result<T>> {
    todo!()
}

impl Latest {
    pub fn issue(&mut self) -> Ticket { todo!() }
    pub fn is_current(&self, ticket: Ticket) -> bool { todo!() }
}

#[cfg(test)]
impl Blocking {
    /// For worker unit tests, which call a worker's step function directly with no thread.
    pub(in crate::services) fn for_test() -> Self { todo!() }
}

#[cfg(test)]
impl<C, R> FakeWorker<C, R> {
    /// The commands the model sent since the last call, oldest first.
    pub fn take_commands(&self) -> Vec<C> { todo!("try_iter") }
    /// Deliver a report as the worker would. cx.run_until_parked() applies it.
    pub fn post(&self, report: R) { todo!() }
}
```

Each channel role is written down once:

- **Commands:** a bounded std `sync_channel`. The model sends with `try_send`, which never blocks. The worker waits in `Mailbox::next`, which also gives it a cadence.
- **Reports:** an unbounded `async_channel`, sent with `try_send`, which never blocks. The model awaits `recv` in the listener task.

The runtime lands item by item with its first consumer, because `forbid(dead_code)` rejects the rest. `spawn_helper` lands with `compositor`, `Latest` with `config`, `once` with `startup`, `close` with `notifications`, and `spawn_latest` with `capture`.

### Building block 3: `Services` and `Notices`

```rust
/// Handles to every model the shell runs. Cloning copies handles, not state. A field nobody
/// reads fails forbid(dead_code), so no model is speculative.
#[derive(Clone)]
pub struct Services {
    pub notices: Entity<Notices>, pub appearance: Entity<Appearance>, pub backlight: Entity<Backlight>,
    pub battery: Entity<Battery>, pub clipboard: Entity<Clipboard>, pub clock: Entity<Clock>,
    pub command_socket: Entity<CommandSocket>, pub compositor: Entity<Compositor>, pub config: Entity<Config>,
    pub keep_awake: Entity<KeepAwake>, pub launcher: Entity<Launcher>, pub lock_keys: Entity<LockKeys>,
    pub media: Entity<Media>, pub network: Entity<Network>, pub notifications: Entity<Notifications>,
    pub quick_controls: Entity<QuickControls>, pub sensors: Entity<Sensors>, pub tray: Entity<Tray>,
    pub volume: Entity<Volume>, pub wallpaper: Entity<Wallpaper>, pub weather: Entity<Weather>,
    pub workspace_drag: Entity<WorkspaceDrag>,
}

impl Services {
    /// Build every model in dependency order. Each model starts its own worker.
    pub fn start(startup: Startup, cx: &mut App) -> Self { todo!() }
    /// The offline path (8c62702): every model on a FakeWorker, with no thread, bus or socket.
    /// It calls the same per-model `from_worker` constructors as `start`.
    #[cfg(test)]
    pub fn fake(cx: &mut App) -> (Self, Fakes) { todo!() }
}

impl Startup {
    /// Read the config and the wallpaper settings on a named one-shot thread.
    pub fn load() -> impl Future<Output = crate::Result<Self>> { todo!("worker::once") }
}

/// The failure history Diagnostics shows, and the bar's OSD flash. Every model that can fail
/// receives Entity<Notices> in its constructor, so the wiring is compiler-checked and no
/// subscription list has to be kept in sync.
pub type Notices = Model<NoticesState>;
pub struct NoticesState { history: FailureHistory, osd: Option<String>, osd_shown: Timed }
impl NoticesState {
    pub fn history(&self) -> &FailureHistory { &self.history }
    pub fn osd(&self, now: Instant) -> Option<&str> { todo!() }
    /// Record a failure under its Diagnostics label, such as "Adjust volume".
    pub fn fail(&mut self, action: &'static str, failure: impl Into<Failure>) { todo!() }
    pub fn flash(&mut self, message: impl Into<String>, cx: &mut Context<Notices>) { todo!("osd_shown.start") }
}
```

`Notices` owns the failure history, and the other models ask it to record. That replaces `ShellApp.failure_history`, `ShellApp.osd`, the `Arc<Mutex<RuntimeStatus>>` writes, and `DiagnosticsView`'s 500 ms self-notify.

Edge-triggered compositor facts stay GPUI events: `impl EventEmitter<CompositorEvent> for Compositor {}` with `cx.subscribe` (`context.rs:93`, `:739`). Examples are a drag starting or ending, and outputs changing.

### Data flow

```text
listener ── entity.change(cx, |s, cx| s.verb(.., cx)) ──► S::verb ── Worker::send (try_send) ──┐
                 Model::change ─► cx.notify()                                                   ▼
                                                    [worker thread] Mailbox::next(cadence)
                                                    blocking work: fns that take &Blocking
                                                             │ Mailbox::post (try_send)
                                                             ▼
           listener task (cx.spawn) ─► WeakEntity::change ─► S::apply(report, cx) ─► notify
                                                             │ notices.change(..) │ cx.emit(CompositorEvent)
  windows whose last draw read the model ◄── App::notify ────┘   (every view in them re-renders: none is cached)
```

### Invariants and what enforces each

| Invariant | Enforced by |
|---|---|
| (a) No blocking call runs on the GPUI thread | **Clippy:** the blocking list in `clippy.toml`, at `deny` in `Cargo.toml`.<br>**Views:** `#![forbid(clippy::disallowed_methods)]` in `src/ui/mod.rs`, so no view can opt out (E0453).<br>**Models:** the `blocking_expect` scan only accepts an opt-out on a fn that takes `&Blocking`, and a model cannot make a `Blocking`.<br>**The pool:** blocking one-shots run on `once` threads. |
| (b) Blocking functions are unreachable from UI modules | **The compiler:** `Blocking` is `pub(in crate::services)`, and `private_interfaces = "forbid"` rejects any fn taking one that is reachable outside `services` ("type `Blocking` is more private than the item").<br>**Inside `services`:** every blocking fn needs a `Blocking`, which only the runtime makes on its threads, so a model can name the fn but never call it. |
| (c) Every entity state change notifies | **Privacy:** `Model<S>`'s field is private, so `change` is the only path to `&mut S`.<br>**Clippy:** the bans on building an entity and on notifying, outside `model.rs`.<br>**The trait:** `View::render(&self)`.<br>**The scan:** `interior_mutability` rejects `Cell`/`RefCell` in entity state. |
| Stale results are dropped | `Latest`/`Ticket` in model state, plus the compositor's session number in `SessionAvailability` |
| One way to start a thread | `std::thread::Builder::spawn` is banned, with its only expects in `runtime.rs`. This builds on #18's `thread::spawn` ban. |
| The module layout follows rust10x | The `wiring_only` scan covers `main.rs` and `mod.rs`, and a directory check covers module roots. |
| Each user action has a re-render test | Judgment, backed by `Probed`/`Rerender` and the test-name check |

### Interface depth

- **A service model** exposes:
  - read accessors on `S`;
  - a few verbs that take `&mut Context<Model<S>>`;
  - for the compositor, `CompositorEvent`.

  It hides the worker, the protocol enums, queue saturation, failure recording, staleness and shutdown.
- **`Worker`/`Spawned`/`Mailbox`** have eleven public functions, plus `once`. Behind them sit thread naming, spawn failure and logging, the bounded queue, the report channel, the GPUI listener task, cancellation through a weak entity, quit-time completion, and test injection.
- **`Model<S>`** exposes `new`, `state` and `change`, plus `Change` and `View`. It hides the whole notify discipline and makes render read-only.
- **A view** knows `Services`, the models' accessors and verbs, and `Change`. It never coordinates several calls to finish one operation.
- **A new service author** copies one directory and learns `Worker::spawn`, `Mailbox::next`/`post`, and `Spawned::listen`.

## Worked migration 1: volume (service)

Today:

- **The adapter:** `services/volume.rs`, including a `pub` `run_bounded` that starts two reader threads per call.
- **The worker:** `volume_worker.rs`, with `pub cmd_tx`/`pub result_rx` over unbounded std `mpsc`, and `VolumeResult::{Reading, Adjusted, Unavailable, AdjustFailed}` (#15).
- **`ShellApp`:** holds `volume_worker`, `volume_error` and the volume part of `device_state`.
- **The 50 ms loop:**
  - It writes `device_state`, `control_feedback`, `volume_error`, `failure_history` and `osd`.
  - `Unavailable` clears the reading and records a failure with no OSD.
  - `AdjustFailed` keeps the reading, records a failure, and flashes "Volume error" (`app.rs:1828-1857`).
- **The request:** `adjust_volume(&mut self, i8)` takes no `cx`. None of its three listeners notifies.

### `src/services/volume/mod.rs`

```rust
//! The default audio sink: level and mute, read and set with wpctl on a worker thread.

// region:    --- Modules

mod state;
mod worker;

pub use state::{Volume, VolumeState};

#[cfg(test)]
pub use worker::{Command as VolumeCommand, Reading as VolumeReading, Report as VolumeReport};

// endregion: --- Modules
```

In a non-test build the protocol enums are not re-exported, so production UI cannot name them, and an always-on re-export would fail `unused_imports`.

### `src/services/volume/worker.rs`: all of volume's blocking work

```rust
//! The volume worker thread. It runs wpctl and never touches the GPUI thread.

use crate::services::worker::{Blocking, Input, Mailbox, process};

pub(super) const NAME: &str = "rshell-volume";
const CADENCE: Duration = Duration::from_secs(1);
const WPCTL_TIMEOUT: Duration = Duration::from_secs(2);
const SINK: &str = "@DEFAULT_AUDIO_SINK@";

#[derive(Debug, PartialEq)]
pub enum Command { Read, Adjust(i8) }

#[derive(Debug)]
pub enum Report {
    Reading(Reading),
    Adjusted(Reading),
    /// Reading the default sink failed, so volume is unavailable.
    Unavailable(crate::Error),
    /// Setting the level the user asked for failed. The last reading stays.
    AdjustFailed(crate::Error),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reading { pub volume: f64, pub muted: bool }

/// The worker body. Reads and adjustments run in order on one thread (51f530c).
pub(super) fn run(io: &Blocking, mailbox: Mailbox<Command, Report>) {
    let mut sink = DefaultSink::new(Wpctl);
    while let Some(input) = mailbox.next(Some(CADENCE)) {
        if !mailbox.post(sink.step(io, input)) {
            return;
        }
    }
}

// region:    --- Support

/// The fixture seam (dca707c). Its method takes the token, so only a worker can run it.
pub(super) trait Backend: Send {
    fn run(&self, io: &Blocking, args: &[&str]) -> crate::Result<String>;
}

struct Wpctl;

impl Backend for Wpctl {
    fn run(&self, io: &Blocking, args: &[&str]) -> crate::Result<String> {
        process::run_bounded(io, "wpctl", args, WPCTL_TIMEOUT)
    }
}

pub(super) struct DefaultSink<B> { backend: B, last: Option<Reading> }

impl<B: Backend> DefaultSink<B> {
    pub(super) fn new(backend: B) -> Self { Self { backend, last: None } }
    /// One input in, one report out. worker_tests call it with Blocking::for_test and a fake backend.
    pub(super) fn step(&mut self, io: &Blocking, input: Input<Command>) -> Report {
        todo!("Tick | Read => read(); Adjust(delta) => read first if last is None, clamp, set-volume, read back; \
               a read failure clears last and is Unavailable, a set failure keeps last and is AdjustFailed")
    }
}

fn parse_reading(text: &str) -> crate::Result<Reading> { todo!("moved from volume::parse_reading") }

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
#[path = "worker_tests.rs"]
mod tests;

// endregion: --- Tests
```

This file needs no `#[expect]`, because it makes no banned call itself. The one expect for wpctl sits on `process::run_bounded(io: &Blocking, program, args, timeout)`, which polls both pipes with `rustix::event::poll` instead of starting two reader threads per call (about two thread starts a second from volume alone). DDC, night light and weather call the same helper.

### `src/services/volume/state.rs`

```rust
//! The volume model: what the bar and the system menu render, and the requests they send.

pub type Volume = Model<VolumeState>;

const FEEDBACK: Duration = Duration::from_secs(2); // the bar shows the level briefly after it changes

pub struct VolumeState {
    reading: Option<Reading>,
    unavailable: Option<Failure>,
    feedback: Timed,
    worker: Worker<Command, Report>,
    notices: Entity<Notices>,
}

impl VolumeState {
    pub fn new(notices: Entity<Notices>, cx: &mut Context<Volume>) -> Self {
        Self::from_worker(Worker::spawn(worker::NAME, worker::run), notices, cx)
    }
    #[cfg(test)]
    pub fn fake(notices: Entity<Notices>, cx: &mut App) -> (Entity<Volume>, FakeWorker<Command, Report>) {
        let (spawned, fake) = Worker::fake();
        (Model::new(cx, |cx| Self::from_worker(spawned, notices, cx)), fake)
    }

    // -- Accessors
    pub fn percentage(&self) -> Option<u8> { todo!() }
    pub fn is_muted(&self) -> bool { todo!() }
    pub fn label(&self) -> String { todo!("\"Muted\" | \"55%\" | \"Unavailable\"") }
    pub fn unavailable(&self) -> Option<&Failure> { self.unavailable.as_ref() }
    pub fn shows_feedback(&self, now: Instant) -> bool { self.feedback.is_on(now) }

    // -- Requests: callers go through Change, which notifies
    /// Raise or lower the level by `delta` points. With no reading there is nothing to adjust.
    /// Config gating such as show_volume stays in the views.
    pub fn adjust(&mut self, delta: i8, cx: &mut Context<Volume>) {
        if delta != 0 && self.reading.is_some() && let Err(error) = self.worker.send(Command::Adjust(delta)) {
            self.notices.change(cx, |notices, _| notices.fail("Adjust volume", error));
        }
    }
}

// region:    --- Support

impl VolumeState {
    fn from_worker(spawned: Spawned<Command, Report>, notices: Entity<Notices>, cx: &mut Context<Volume>) -> Self {
        let worker = spawned.listen(cx, Self::apply);
        let unavailable = worker.failure().cloned();
        if let Err(error) = worker.send(Command::Read) {
            notices.change(cx, |notices, _| notices.fail("Read volume", error));
        }
        Self { reading: None, unavailable, feedback: Timed::default(), worker, notices }
    }
    fn apply(&mut self, report: Report, cx: &mut Context<Volume>) {
        match report {
            Report::Reading(reading) => self.show(reading, false, cx),
            Report::Adjusted(reading) => self.show(reading, true, cx),
            Report::Unavailable(error) => {
                self.reading = None;
                self.unavailable = Some(Failure::from(&error));
                self.notices.change(cx, |notices, _| notices.fail("Read or adjust volume", error));
            }
            Report::AdjustFailed(error) => {
                self.notices.change(cx, |notices, cx| {
                    notices.fail("Read or adjust volume", error);
                    notices.flash("Volume error", cx);
                });
            }
        }
    }
    fn show(&mut self, reading: Reading, adjusted: bool, cx: &mut Context<Volume>) {
        let changed = self.reading.as_ref() != Some(&reading);
        self.reading = Some(reading);
        self.unavailable = None;
        if adjusted || changed {
            self.feedback.start(FEEDBACK, cx);
        }
    }
}

// endregion: --- Support
```

### The views

- **Bar indicator** (`ui/bar/controls.rs`): reads `services.volume.read(cx).state()`. Its scroll listener first accumulates steps in the bar's own state, `bar.change(cx, |bar, _| bar.scroll.volume.push(delta, now))`, then calls `volume.change(cx, |v, cx| v.adjust(5 * steps, cx))`.
- **System menu row** (call site 1): plain `volume.change(..)` in the button and scroll listeners.
- **OSD and Diagnostics:** both read `services.notices`.

### What leaves `ShellApp` in this lane

- The `volume_worker` and `volume_error` fields go, and so does the volume part of `device_state`.
- The 50 ms loop loses its volume branch.
- `adjust_volume` goes, along with `Control::adjust`'s volume arm.
- `volume.rs` and `volume_worker.rs` are deleted.
- The startup spawn becomes a `Services` field.

### Tests in this lane

- **`worker_tests.rs`:** `test_services_volume_worker_step_adjust_clamps_and_rereads`, `…_read_failure_is_unavailable_and_clears_last`, `…_set_failure_keeps_last`, `…_tick_reads`. Each uses a `RefCell` fake backend and `Blocking::for_test()`, with no thread and no `Mutex`.
- **`state_tests.rs`:** `test_services_volume_adjust_without_reading_sends_nothing`, plus a stopped worker that records "Adjust volume" in `Notices`.
- **Scenario tests:** one per user action, each with `Probed::watch` around the reply:
  - the bar scroll;
  - the menu `+` and `-` clicks (call site 2);
  - the menu row scroll;
  - `AdjustFailed` flashing the OSD.

## Worked migration 2: the top bar's workspace chip (view)

Today:

- **The chip:** `top_bar::render_chip` runs `shell.request_workspace(id); cx.notify();` (`top_bar.rs:188-197`).
- **The request:** `request_workspace(&mut self, id) -> bool` (`app.rs:3016`) mutates `coordinator`, `failure_history` and `command_feedback_until`.
- **The result:** returns through `handle_update` (`app.rs:3068`).
- **The overview:** its copies of the action never notify (unnotified mutation #4).
- **Tests:** none opens the bar.

### `src/services/compositor/`

`worker/` takes over the threads from `session.rs`:

- **`commands.rs`** is `Worker::spawn("rshell-hyprland-commands", ..)`. It handles `Command::FocusWorkspace`, `PreviewDragWindow` and `RestoreDragWindow { drag, pointer }` (`dfafeae`). Its native drag preview still undoes itself on drop (`hyprland.rs:380-430`).
- **`events.rs`** is `mailbox.spawn_helper("rshell-hyprland-events", ..)`.
- **IPC:** both use `worker::hyprland_ipc::Ipc::new(io, paths)`.
- **The stop flag** becomes "`post` returned false".
- **The queue:** the bounded(16) `try_send` now comes from `Worker::send`, the same for every service.

`session.rs` is pure. It combines `coordinator.rs` (was `application.rs`), `sync.rs` (was `state_sync.rs`) and `outputs.rs` (was `output_router.rs`):

```rust
/// Confirmed compositor state plus pending actions. Plain Rust, tested without GPUI.
pub(super) struct SessionState {
    coordinator: Coordinator,          // only compositor evidence moves the selection (acd2015)
    availability: SessionAvailability, // session numbers drop stale updates
    status: ConnectionStatus,
    outputs: OutputRouter,
    keyboard: KeyboardState,
}

impl SessionState {
    pub(super) fn shell(&self) -> &ShellState { self.coordinator.state() }
    /// Begin a typed intent and queue it for the live session with `send`. A failure is recorded
    /// as the coordinator's failed action and returned.
    pub(super) fn request(&mut self, action: Action, send: impl FnOnce(u64, ActionId) -> crate::Result<()>) -> Result<(), Failure> { todo!() }
    /// Apply one runtime update: today's handle_update body, minus cx.
    pub(super) fn apply(&mut self, update: SessionUpdate) -> Effects { todo!() }
}

/// What an update asks the model to do next.
pub(super) struct Effects {
    pub commands: Vec<Command>,              // RefreshWorkspaceFocus after WorkspaceActivated
    pub events: Vec<CompositorEvent>,        // OutputsChanged, DragStarted, DragEnded
    pub failures: Vec<(&'static str, Failure)>,
}
```

```rust
// services/compositor/state.rs
pub type Compositor = Model<CompositorState>;

const COMMAND_FEEDBACK: Duration = Duration::from_secs(3);

pub struct CompositorState {
    session: SessionState,
    command_failure: Timed, // the failed chip's border; was command_feedback_until plus the 50 ms check
    worker: Worker<Command, SessionUpdate>,
    notices: Entity<Notices>,
}

impl EventEmitter<CompositorEvent> for Compositor {} // Shell (bars), Backlight (outputs), WorkspaceDrag

impl CompositorState {
    pub fn new(config: SessionConfig, notices: Entity<Notices>, cx: &mut Context<Compositor>) -> Self { todo!() }
    /// Set when the session threads could not start. Shell::open logs it and exits 1, as today.
    pub fn failure(&self) -> Option<&Failure> { self.worker.failure() }
    pub fn chips(&self, now: Instant) -> impl Iterator<Item = Chip> + '_ { todo!("failed while command_failure.is_on(now)") }

    /// Ask the compositor to focus a workspace. The selection does not move here.
    pub fn focus_workspace(&mut self, id: WorkspaceId, cx: &mut Context<Compositor>) {
        let worker = &self.worker; // disjoint from self.session: closures capture fields
        let sent = self.session.request(Action::FocusWorkspace(id), |session, action| {
            worker.send(Command::FocusWorkspace { session, action, workspace: id })
        });
        if let Err(failure) = sent {
            self.notices.change(cx, |notices, _| notices.fail("Focus workspace", failure));
            self.command_failure.start(COMMAND_FEEDBACK, cx);
        }
    }
    // activate_window, next_keyboard_layout, preview_drag, restore_drag: the same shape.
}

// region:    --- Support

impl CompositorState {
    fn apply(&mut self, update: SessionUpdate, cx: &mut Context<Compositor>) {
        let effects = self.session.apply(update);
        for command in effects.commands {
            if let Err(error) = self.worker.send(command) {
                self.notices.change(cx, |notices, _| notices.fail("Refresh compositor state", error));
            }
        }
        for (action, failure) in effects.failures {
            self.notices.change(cx, |notices, _| notices.fail(action, failure));
        }
        effects.events.into_iter().for_each(|event| cx.emit(event));
    }
}

// endregion: --- Support
```

### The view (`src/ui/bar/workspaces.rs`)

```rust
pub(super) fn workspaces(services: &Services, tokens: &Tokens, cx: &mut App) -> impl IntoElement {
    let now = cx.background_executor().now();
    let chips: Vec<Chip> = services.compositor.read(cx).state().chips(now).collect(); // tracked read
    chips.iter().fold(strip(), |strip, chip| strip.child(chip_element(chip, services.compositor.clone(), tokens)))
}

fn chip_element(chip: &Chip, compositor: Entity<Compositor>, tokens: &Tokens) -> impl IntoElement {
    let id = chip.id;
    let on_key = compositor.clone();
    styled_chip(chip, tokens)
        .id(("workspace", id.value()))
        .debug_selector(move || format!("workspace-{}", id.value()))
        .on_click(move |_, _, cx| compositor.change(cx, |c, cx| c.focus_workspace(id, cx)))
        .on_key_down(move |event, _, cx| {
            if is_activation(event) {
                on_key.change(cx, |c, cx| c.focus_workspace(id, cx));
            }
        })
}
```

The bar is `pub type Bar = Model<BarState>` with `impl View for BarState`, opened per output by `ShellState` through the deferred open (`defer_window_open` today, constraint 12). The overview's clicks call the same `compositor.change(..)`. Their missing notify disappears without a special case.

### Scenario test (`src/ui/scenario_tests/bar.rs`)

```rust
#[gpui_kit::test]
fn test_ui_bar_workspace_click_rerenders_on_confirmation(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        // -- Setup & Fixtures
        let (services, fakes) = cx.update(Services::fake);
        fakes.compositor.post(SessionUpdate::Connected { session: 1 });
        fakes.compositor.post(SessionUpdate::Snapshot { session: 1, snapshot: two_workspaces() });
        cx.run_until_parked();
        let bar_services = services.clone();
        let mut bar = Probed::open(cx, move |window, cx| {
            Model::new(cx, |cx| BarState::new(bar_services, OutputKey::primary(), window, cx))
        });

        // -- Exec: the click is a typed intent, so the selection stays
        let pending = bar.watch(cx, &services.compositor);
        bar.click("workspace-2")?;

        // -- Check
        pending.check(cx)?;
        let sent = fakes.compositor.take_commands();
        assert!(matches!(sent.as_slice(), [Command::FocusWorkspace { session: 1, workspace, .. }] if workspace.value() == 2));
        assert_eq!(active_workspace(cx, &services), Some(WorkspaceId::new(1)));

        // -- Exec & Check: compositor evidence moves the selection and redraws the bar
        let confirmed = bar.watch(cx, &services.compositor);
        fakes.compositor.post(SessionUpdate::Event { session: 1, event: Event::WorkspaceActivated(2.into()) });
        confirmed.check(cx)?;
        assert_eq!(active_workspace(cx, &services), Some(WorkspaceId::new(2)));
        Ok(())
    });
}
```

A second test runs with no live session. It asserts that the click alone draws the failed border, and that `cx.executor().advance_clock(COMMAND_FEEDBACK)` redraws the bar without it.

## Service mapping

Every target below is a `Model<S>` with a worker unless the shape column says otherwise. A cadence means the worker ticks through `Mailbox::next(Some(cadence))`.

| Today (`src/services/`) | Target | Shape | Notes |
|---|---|---|---|
| `volume`, `volume_worker` | `volume/{state,worker}` + `worker/process.rs` | model + worker, 1 s | Migration 1 |
| `session` | `compositor/{state,worker/}` | model + worker + helper | Migration 2. Drag previews are commands. |
| `hyprland` | `hyprland.rs` (pure) + `worker/hyprland_ipc.rs` | shared | IPC takes `&Blocking`. `cursor_position` moves to the drag pointer worker. |
| `state_sync`, `output_router` | `compositor/{sync,outputs}.rs` | pure | Inside `SessionState` |
| `backlight`, `backlight_worker`, `display_brightness`, `software_brightness` | `backlight/{state,worker/{mod,sysfs,display,software}}` | model + worker, 1 s | DDC runs on a `spawn_helper` thread, so a 15 s `ddcutil` no longer stalls native brightness. The model subscribes to `OutputsChanged`. The logind fallback uses `worker/dbus.rs`. |
| `battery`, `battery_worker` | `battery/{state,worker}` | model + worker, 2 s | |
| `mpris`, `mpris_worker` | `media/{state,worker}` | model + worker, 2 s | One cached session connection instead of 1 + N every 2 s |
| `device_state` | split into volume, battery and media state | deleted | |
| `network` | `network/{state,worker}` | model + worker, 3 s | |
| `sensors` | `sensors/{state,worker}` | model + worker, 1 s | |
| `lock_keys` | `lock_keys/{state,worker}` | model + worker, 1 s | Leaves the pool and the 1 s loop |
| `weather` | `weather/{state,worker}` | model + worker, 15 min | Leaves the pool. curl runs through `run_bounded`. |
| `keep_awake` | `keep_awake/{state,worker}` | model + worker | The worker holds the inhibitor fd. Release is a command. |
| `quick_controls` | `quick_controls/{state,worker}` | model + worker | Leaves the pool. Lock and log out go through `Ipc`. |
| `night_light` | `night_light/{state,worker}` | model owned by the Settings view | Polls only while that view is open, as today |
| `shell_config` | `config/{state,settings,worker}` | model + worker | `Latest` replaces the generation. The config file format is unchanged. Views render the accepted config. |
| `wallpaper` | `wallpaper/settings.rs` (pure) | pure | The settings format is unchanged |
| `wallpaper_runtime` | `wallpaper/{state,worker}` | model + worker | The slideshow stat and schedule move into the worker, which **closes the click leak** |
| `app_launcher` | `launcher/{state,catalog,worker}` | model + worker, 10 s rescan | TryExec is resolved at discovery into `launchable`, and `search` is pure, which **closes the render leak**. Picker launches use `Latest`. |
| `desktop_entry` | `desktop_entry.rs` (pure) + `worker/desktop_files.rs` | shared | Icon lookup takes `&Blocking` |
| `dock` | `ui/dock/apps.rs` | pure, derived in render | Built from compositor windows, the catalog and the pins. `refresh_dock` and the 250 ms loop go. The float-marker check moves into the compositor worker. |
| `clipboard_history` | `clipboard/history.rs` | pure state in the model | |
| `clipboard_worker` | `clipboard/{state,worker}` | model + worker | Reports are unbounded, so the Wayland thread never blocks. The model observes `Config` and starts or drops its worker. |
| `status_notifier`, `tray_worker` | `tray/{state,worker/{mod,watcher,items}}` | model + worker, 500 ms | The watcher's `register` handler posts through a `Sink` instead of blocking zbus dispatch. Menu ids use `Latest`. `RenderImage` stays a report payload. The TLA+ registry model in `verify-tray-registry` keeps its meaning. |
| `tray_dock_state` | `tray/state.rs` | pure | |
| `dbus_notification`, `notification_state` | `notifications/{state,history,worker/{mod,server}}` | model + worker | The worker owns the protocol state. zbus handlers forward through a `Sink` and hold no `Mutex`, which **closes the render lock leak**. Quit uses `Worker::close`. |
| `diagnostics` | `notices/` (history) + `ui/diagnostics/report.rs` (pure) | model, no worker | Diagnostics reads the models, and its 500 ms timer goes |
| `overview_state` | `ui/shell/root.rs` | deleted | It was only `visible` |
| `popup_backdrop`, `popup_blur` | `popup_surfaces/{backdrop,blur,worker}` | handle + worker | Owned by `ShellState`'s popups. The blur mask goes through `spawn_latest` instead of a `Mutex`. `start` runs in the open path, which **closes the render leak**. |
| `command_server` | `command_socket/{state,protocol,worker}` + `cli/client.rs` | model + worker | Keeps #16's `serve_connections` back-off and stop on an unusable listener, but polls the listener fd with a timeout instead of the 1 ms `IDLE_POLL`. The wire is unchanged. |
| `greetd` | `greetd/{state,worker}` | model + worker | The PAM conversation leaves the pool. Used by the greeter run mode. |
| (`capture/`) | `capture/{feed,frame_image,types,worker/}` | model owned by the overview | `spawn_latest`, so the 80 ms and 32 ms pollers go |
| (`app/workspace_drag.rs` pointer poller) | `workspace_drag/{state,worker}` | model + worker | The 32 ms pointer sampling runs only during a drag, on its own worker, not on the compositor command queue |
| (`app.rs` clock loop) | `clock/state.rs` | model, timer, no worker | A minute timer on GPUI's clock |
| (`app.rs` startup and fonts) | `registry.rs` `Startup::load`, `appearance` | `once` | Config and wallpaper settings, and fc-match |

## Backstop

### `Cargo.toml`

```toml
[lints.rust]
dead_code = "forbid"
unused_imports = "forbid"
private_interfaces = "forbid"   # a fn that takes &Blocking cannot be exported past services

[lints.clippy]
# … the existing entries, plus:
disallowed_macros = "deny"
disallowed_methods = "deny"     # errors even in a plain `cargo clippy`, without -D warnings
```

### `clippy.toml` `disallowed-methods`

Keep the existing `std::io::stderr`, `std::io::stdout` and `std::thread::spawn` entries. The blocking group lands in lane 3, and the entity, thread and clock group in lane 14.

```toml
    # -- Blocking work (lane 3): only in a fn that takes &Blocking, in src/services
    { path = "std::thread::sleep", reason = "blocks: wait in Mailbox::next, or use Timed" },
    { path = "std::thread::JoinHandle::join", reason = "blocks: await Worker::close instead" },
    { path = "std::sync::Mutex::lock", reason = "a lock the GPUI thread shares with a worker can stall it: give the state to one model and post reports" },
    { path = "std::sync::RwLock::read", reason = "a lock the GPUI thread shares with a worker can stall it: give the state to one model and post reports" },
    { path = "std::sync::RwLock::write", reason = "a lock the GPUI thread shares with a worker can stall it: give the state to one model and post reports" },
    { path = "std::sync::Condvar::wait", reason = "blocks: run it on a worker" },
    { path = "std::sync::mpsc::Receiver::recv", reason = "blocks: only a worker's Mailbox waits for commands" },
    { path = "std::sync::mpsc::Receiver::recv_timeout", reason = "blocks: only a worker's Mailbox waits for commands" },
    { path = "std::sync::mpsc::Receiver::iter", reason = "blocks: only a worker's Mailbox waits for commands" },
    { path = "std::sync::mpsc::SyncSender::send", reason = "blocks when the queue is full: use try_send" },
    { path = "async_channel::Sender::send_blocking", reason = "blocks: post with Mailbox::post or Sink::post" },
    { path = "async_channel::Receiver::recv_blocking", reason = "blocks: await recv in a model's listener" },
    { path = "std::fs::read", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::fs::read_to_string", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::fs::write", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::fs::read_dir", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::fs::metadata", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::fs::symlink_metadata", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::fs::read_link", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::fs::canonicalize", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::fs::create_dir_all", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::fs::rename", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::fs::remove_file", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::fs::copy", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::fs::File::open", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::fs::File::create", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::fs::OpenOptions::open", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::path::Path::exists", reason = "stats the file system: do it in a fn that takes &Blocking" },
    { path = "std::path::Path::try_exists", reason = "stats the file system: do it in a fn that takes &Blocking" },
    { path = "std::path::Path::is_file", reason = "stats the file system: do it in a fn that takes &Blocking" },
    { path = "std::path::Path::is_dir", reason = "stats the file system: do it in a fn that takes &Blocking" },
    { path = "std::path::Path::metadata", reason = "stats the file system: do it in a fn that takes &Blocking" },
    { path = "std::path::Path::read_dir", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::path::Path::read_link", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::path::Path::canonicalize", reason = "file I/O: do it in a fn that takes &Blocking" },
    { path = "std::process::Command::output", reason = "waits for a child: use worker::process::run_bounded" },
    { path = "std::process::Command::status", reason = "waits for a child: use worker::process::run_bounded" },
    { path = "std::process::Command::spawn", reason = "process work: do it in a fn that takes &Blocking" },
    { path = "std::process::Child::wait", reason = "waits for a child: use worker::process::run_bounded" },
    { path = "std::process::Child::wait_with_output", reason = "waits for a child: use worker::process::run_bounded" },
    { path = "std::io::Read::read", reason = "stream I/O: do it in a fn that takes &Blocking" },
    { path = "std::io::Read::read_exact", reason = "stream I/O: do it in a fn that takes &Blocking" },
    { path = "std::io::Read::read_to_end", reason = "stream I/O: do it in a fn that takes &Blocking" },
    { path = "std::io::Read::read_to_string", reason = "stream I/O: do it in a fn that takes &Blocking" },
    { path = "std::io::Write::write_all", reason = "stream I/O: do it in a fn that takes &Blocking" },
    { path = "std::os::unix::net::UnixStream::connect", reason = "socket I/O: do it in a fn that takes &Blocking" },
    { path = "std::os::unix::net::UnixListener::bind", reason = "socket I/O: do it in a fn that takes &Blocking" },
    { path = "std::os::unix::net::UnixListener::accept", reason = "socket I/O: do it in a fn that takes &Blocking" },
    { path = "rustix::event::poll", reason = "waits on file descriptors: do it in a fn that takes &Blocking" },
    { path = "zbus::blocking::Connection::session", reason = "D-Bus I/O: do it in a fn that takes &Blocking" },
    { path = "zbus::blocking::Connection::system", reason = "D-Bus I/O: do it in a fn that takes &Blocking" },
    { path = "zbus::blocking::connection::Builder::build", reason = "D-Bus I/O: do it in a fn that takes &Blocking" },
    { path = "zbus::blocking::Proxy::new", reason = "D-Bus I/O: do it in a fn that takes &Blocking" },
    { path = "zbus::blocking::Proxy::call", reason = "D-Bus I/O: do it in a fn that takes &Blocking" },
    { path = "zbus::blocking::Proxy::get_property", reason = "D-Bus I/O: do it in a fn that takes &Blocking" },
    { path = "wayland_client::EventQueue::roundtrip", reason = "a blocking Wayland call: do it in a fn that takes &Blocking" },
    { path = "wayland_client::EventQueue::blocking_dispatch", reason = "a blocking Wayland call: do it in a fn that takes &Blocking" },
    { path = "image::open", reason = "reads and decodes a file: do it in a fn that takes &Blocking" },
    { path = "image::ImageReader::open", reason = "reads a file: do it in a fn that takes &Blocking" },
    { path = "gpui_kit::block_on", reason = "parks the calling thread" },
    { path = "gpui_kit::ForegroundExecutor::block_on", reason = "parks the GPUI thread" },
    { path = "gpui_kit::ForegroundExecutor::block_with_timeout", reason = "parks the GPUI thread" },
    # -- Entities, threads and time (lane 14)
    { path = "gpui_kit::AppContext::new", reason = "build entities with model::Model::new, so every state change notifies" },
    { path = "gpui_kit::AppContext::insert_entity", reason = "build entities with model::Model::new, so every state change notifies" },
    { path = "gpui_kit::Window::use_state", reason = "build entities with model::Model::new, so every state change notifies" },
    { path = "gpui_kit::Window::use_keyed_state", reason = "build entities with model::Model::new, so every state change notifies" },
    { path = "gpui_kit::Context::notify", reason = "change state with Model::change, which notifies" },
    { path = "gpui_kit::App::notify", reason = "change state with Model::change, which notifies" },
    { path = "gpui_kit::App::refresh_windows", reason = "change state with Model::change, which notifies" },
    { path = "gpui_kit::Window::refresh", reason = "change state with Model::change; animate with request_animation_frame" },
    { path = "std::thread::Builder::spawn", reason = "start threads with services::worker::Worker::spawn, Mailbox::spawn_helper or once: they name the thread, report failure and stop with the model" },
    { path = "std::time::Instant::now", reason = "read cx.background_executor().now(), so tests drive deadlines with advance_clock; worker code reads the wall clock in a fn that takes &Blocking" },
```

How these paths were checked:

- **Proved to resolve and fire** (grounding probes 5-8):
  - the std, `async_channel` and zbus entries;
  - the `gpui_kit` block-on paths, `Context::notify`, `App::notify`, `Window::refresh`, `Builder::spawn`, `Mutex::lock` and `Instant::now` (the candidates' scratch crates);
  - `AppContext::new`, `insert_entity`, `Window::use_state`, `use_keyed_state` and `App::refresh_windows` (this synthesis's scratch crate; see Evidence).
- **Checked against the pinned sources only:** the wayland-client, rustix and image entries. All of them are in rshell's dependency graph, so a typo warns (probe 9). Lane 3 found that `-D warnings` does not fail on that warning, so `scripts/check` fails on it instead.

### `#![forbid(clippy::disallowed_methods)]`

- **Where:** one inner attribute at the top of `src/ui/mod.rs`. It covers every view, the shell root, the harnesses, and `ui/scenario_tests` (probe 12).
- **Why not `deny`:** a narrower `expect` would win over `deny` (probe 10).
- **Why it waits until lane 14:** it cannot coexist with the legacy expects in `ui/`. Until then the `blocking_expect` scan already rejects every new expect in `ui/`, because `ui` cannot name `Blocking`.

### `scripts/check`: new entries in the Perl `scan`

These are `%patterns` and `%breaks_rule` entries, not `git grep`. So they see untracked files and matches that rustfmt splits across lines, as #16's scanner does. `scan` gains one change: it passes the file name to each rule as its first argument.

```perl
# Every lint level set for a whole file: a file-level allow or expect, alone or inside cfg_attr.
# (Extends file_allow; src/layer_shell.rs:1 holds a #![expect] today.)
file_level_lint => qr/#!\s*\[\s*(?:(?:allow|expect)\s*\(|cfg_attr\s*(\((?:[^()]|(?-1))*\)))/,

# An expect attribute, then the fn it sits on: its parameter list, if a fn follows. Under /x a bare
# # starts a comment, so the attribute's # is escaped.
blocking_expect => qr/\#\s*\[\s*expect\s*(\((?:[^()]|(?-1))*\))\s*\]
                      (?:\s*\#\s*\[[^\]]*\])*\s*
                      (?:pub(?:\s*\([^)]*\))?\s+)?(?:(?:const|async|unsafe)\s+)*
                      (?:fn\s+\w+\s*(?:<(?:[^<>]|<[^<>]*>)*>)?\s*(\((?:[^()]|(?-1))*\)))?/x,

# An item or an inline module in main.rs or a mod.rs, which hold only module wiring.
wiring_only => qr/^[ \t]*(?:pub(?:\s*\([^)]*\))?\s+)?(?:(?:async|const|unsafe)\s+)*
                  (fn\s+(\w+)|struct\b|enum\b|union\b|impl\b|trait\b|static\b|const\b|type\b|macro_rules!|mod\s+\w+\s*\{)/mx,

# Interior mutability in entity state or a view.
interior_mutability => qr/\b(?:Ref)?Cell\s*(?:<|::)/,
```

| Rule | Breaks when | Runs over |
|---|---|---|
| `file_level_lint` | it sets `allow` or `expect`. `#![forbid(..)]` passes. | all of `src/` |
| `blocking_expect` | the expect names `clippy::disallowed_methods`, its reason does not start with `"legacy:"`, and either no fn follows or the fn's parameters do not name `Blocking`. So an opt-out sits on a whole fn, never on a statement inside one. The final lane deletes the `legacy:` clause. | `src/` minus `src/model.rs`, `src/services/worker/runtime.rs`, `src/cli/client.rs` and `src/services/**/*_tests.rs` |
| `wiring_only` | always, except `fn main` in `src/main.rs` | `src/main.rs` and every `mod.rs` |
| `interior_mutability` | always | `src/ui/**` minus `src/ui/scenario_tests/**`, and `src/services/**/state.rs` |

Plus one shell check: a `src/**/x.rs` beside a directory `src/**/x/` fails, with "make it `x/mod.rs`".

### `AGENTS.md` (lane 14)

The rule table changes four rows:

- **"Do file, process, D-Bus, and socket work on a worker thread."** It becomes enforced. Its row names the clippy list, `Blocking` with `private_interfaces`, the `blocking_expect` scan, and the `forbid` in `src/ui/mod.rs`.
- **"After a handler changes an entity's state, call `cx.notify()`."** It becomes "Build every entity with `Model::new` and change it with `change`", enforced by the entity bans and the `interior_mutability` scan.
- **"Start a thread with `std::thread::Builder`…"** It becomes "Start threads with `Worker::spawn`, `spawn_helper` or `once`", enforced by the `Builder::spawn` ban.
- **New:** "`main.rs` and `mod.rs` hold only wiring, and a module with children is a directory", enforced by the `wiring_only` scan and the directory check.

The past-fix citations stay as history.

## Testing

- **Scenario tests** live in `src/ui/scenario_tests/`, under the `forbid`, so they cannot sleep, block or touch files. They drive real listeners through `Probed`:

  ```rust
  /// A test window whose root counts its draws around the view under test. TestAppContext::add_window
  /// (test_context.rs:284) builds the root inside GPUI, so the root itself needs no Model::new.
  /// It wraps any Render entity, so it serves legacy views during the migration and Model<S> views after it.
  pub struct Probed<V: Render> { view: Entity<V>, window: VisualTestContext, draws: Rc<Cell<usize>> }

  impl<V: Render> Probed<V> {
      /// `build` returns the view's entity, e.g. `Model::new(cx, |cx| BarState::new(services, output, window, cx))`.
      pub fn open(cx: &mut TestAppContext, build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static) -> Self { todo!() }
      /// Click the element tagged .debug_selector(|| selector.into()): debug_bounds (:1031), simulate_click (:980).
      pub fn click(&mut self, selector: &'static str) -> Result<()> { todo!() }
      pub fn scroll(&mut self, selector: &'static str, lines: f32) -> Result<()> { todo!("simulate_event") }
      /// Count this window's draws and `entity`'s notifies from now on. It registers the observer
      /// in its own cx.update, because an observer added inside the notifying update misses it (app.rs:1504-1508).
      pub fn watch<T: 'static>(&self, cx: &mut TestAppContext, entity: &Entity<T>) -> Rerender { todo!() }
  }

  pub struct Rerender { draws: Rc<Cell<usize>>, draws_before: usize, notifies: Rc<Cell<usize>> }

  impl Rerender {
      /// Run pending tasks, then require exactly one notify of the entity and at least one new draw.
      /// The notify count rules out a redraw caused only by an input-modality refresh (window.rs:5856).
      pub fn check(self, cx: &mut TestAppContext) -> Result<()> { todo!() }
  }
  ```

- **Determinism:**
  - `FakeWorker::post` runs on the test thread, and `run_until_parked` (`test_context.rs:600`) applies it.
  - `Timed` deadlines run on the fake clock through `cx.executor().advance_clock(d)`.
  - No scenario test starts a thread.
- **Worker logic** is tested in `services/<name>/worker_tests.rs` by calling `step(&Blocking::for_test(), input)` with a `RefCell` fake backend. That replaces today's real-thread tests that poll `recv_timeout`.
- **Real sockets and buses** stay in `services/**/*_tests.rs`, which may opt out. Examples are the command socket's round trip and the session-bus tests (#14). `verify-rshell` proves the rest in a nested Hyprland.
- **What a scenario test proves.** `change` always notifies, so the test proves the read side and the listener-to-verb wiring, not notify discipline. A missing test cannot hide a missing notify.

## Implementation lanes

Each lane is one pull request with one patch bump, keeps `scripts/check` green, and changes no public API: CLI, exit codes, socket bytes, config and settings formats. Runtime items land with their first consumer. Lanes 1 and 2 are the rust10x module-layout rule and only move code, as ADR 0001 asks. From lane 3 on, the `legacy:` expects are the migration ledger: `git grep 'legacy:'` shows what is left.

| # | Lane | Contents | Leaks closed, loops removed | Scenario tests added |
|---|---|---|---|---|
| 1 | `entry-layout` | `main.rs` minimal; `cli/{args,client,print,run,launch}`, with each print site a small fn with its own expect; `capture/mod.rs` split into files plus `mod_tests.rs`; `theme.rs` → `theme/tokens.rs`; `layer_shell.rs`'s file-level expect → item-level; the `file_level_lint` and `wiring_only` checks | none | none (CLI bytes unchanged) |
| 2 | `ui-layout` | `app.rs`, `app/`, `top_bar.rs`, `greeter.rs` and `layer_shell.rs` → `ui/`. `ShellApp`'s impl is split by concern into `ui/shell/*.rs` with fields `pub(in crate::ui)`; inline tests go to sibling files; `scenario_tests.rs` → `ui/scenario_tests/`. The directory check lands here, once no `app.rs` sits beside `app/`. May split into 2a/2b. | none | none (moves only) |
| 3 | `blocking-lint` | the blocking group in `clippy.toml`; the Cargo `deny`s; a fn-level `legacy: lane N` expect at every existing site; the `blocking_expect` scan with the `legacy:` clause | launcher TryExec resolved at discovery; slideshow validation in the wallpaper worker | none |
| 4 | `model-notices` | `src/model.rs` (`Model`, `Change`, `Timed`); `services/notices/` takes over `failure_history` and `osd`; the mutators that record failures gain `cx` | the failure-recording paths now notify; the 50 ms OSD expiry | Diagnostics shows a recorded failure |
| 5 | `worker-runtime-volume` | `worker/{runtime,process}`; `registry.rs` (`notices`, `volume`); `private_interfaces = "forbid"`; Migration 1; `Probed`/`Rerender` | the 50 ms volume branch | bar scroll; menu `+`/`-`; row scroll; OSD on `AdjustFailed` |
| 6 | `bar-view` | `Bar = Model<BarState>` with `View`; `ShellApp` stops being the bar root; the `clock` model | the bar's 50 ms feedback expiry; the clock loop | launcher button; system menu trigger; media play/pause |
| 7 | `compositor` | Migration 2, plus overview clicks, keyboard layout and drag preview commands | float-marker check moves into the worker | chip click and Enter; overview workspace and window; layout switch |
| 8 | `config-appearance-wallpaper` | `config` with `Latest`; `appearance` (the copied tokens go); `wallpaper`; `once` with `Startup::load` | the slideshow tick in the UI | Settings Apply; wallpaper static, slideshow and pause; dock pin |
| 9 | `devices` | `backlight` (DDC helper thread), `battery`, `media`; `device_state` is deleted | their 50 ms branches | brightness scroll and buttons; display rows |
| 10 | `notifications-diagnostics` | notifications state, history and worker; Diagnostics reads the models | the render `Mutex`; the 500 ms Diagnostics timer | dismiss; mark all read; toast close |
| 11 | `tray-launcher-dock-clipboard` | those models, plus the derived dock | the 250 ms dock loop | tray activate and menu; launcher click and Enter; clipboard toggle, clear and copy; dock hover |
| 12 | `periodic-one-shots` | network, sensors, lock keys, weather, keep-awake, quick controls, night light | the 1 s loop; all blocking work on the pool | keep-awake; quick controls; night light |
| 13 | `sockets-surfaces-capture` | `command_socket`, `popup_surfaces`, `capture` (`spawn_latest`), `workspace_drag` (pointer worker), `greetd`; emerge motion becomes derived from the executor clock, with `Measured` | `PopupBlur::start` in render; the capture pollers; the 1 ms accept poll | CLI dispatch through a fake socket worker; workspace drag end |
| 14 | `shell-root-and-bans` | `ShellApp` → `ShellState` (windows and popups); the empty 50 ms loop is deleted; the entity, thread and clock bans; the `legacy:` clause and the `forbid` in `ui/mod.rs`; the `interior_mutability` scan; the `AGENTS.md` rows | the last legacy expect | panel open and close without nested reads (kept) |

A view converts to `Model<S>` and `View` in the lane that removes its last read of `ShellApp`. That is lane 6 for the bar, lane 7 for the overview, lane 8 for settings, lane 9 for the system menu, and lane 14 for whatever remains. Until then a legacy view reads the new models through `Services`, and `Probed` wraps it as it is.

Lanes 7 to 13 can reorder, with two constraints: `compositor` comes before `devices` (backlight follows outputs) and before `sockets-surfaces-capture`. Each lane deletes its service's poll branch in the same pull request as that action's scenario tests. That way each unnotified path the pollers were hiding gets covered as soon as it is exposed (Risk 1 in the grounding).

## Synthesis decision

Three candidates competed: service models (A), GPUI-free actors with one store (B), and feature slices (C). The cross-judge scored them like this:

| Candidate | R1 enforcement | R2 depth | R3 grounding | R4 testability | R5 migration | R6 simplicity | Total |
|---|---|---|---|---|---|---|---|
| A, service models | 4 | 4 | 4 | 5 | 4 | 4 | 25 |
| B, actors + one store | 4 | 3 | 4 | 5 | 4 | 2 | 22 |
| C, feature slices | 3 | 4 | 3 | 4 | 3 | 4 | 21 |

The lead's own scoring also put A first, at 25, and B and C about even at 21.5 each. **A is the base**:

- It is the only candidate with no score below 4.
- It keeps GPUI's per-window read tracking.
- It traces an action in three files.
- Its lanes compose with the work already merged.

Grafts, each folded into A's single mental model:

- **From B:**
  - The `Blocking` token with `private_interfaces = "forbid"`, replacing A's `OnWorker`. The compiler then refuses to export any blocking fn past `services`. A's remaining hole was a `pub(super)` blocking helper in `worker.rs` that a model could call; the `blocking_expect` scan closes it by requiring every opt-out to sit on a fn that takes `&Blocking`.
  - The executor clock (`BackgroundExecutor::now`, `executor.rs:192`) for every deadline, with `Instant::now` banned.
  - `once` one-shots on named threads, replacing A's `on_pool`.
  - The `wiring_only` check.
  - The `legacy:` item-level expect ledger.
  - A separate pointer worker for drag sampling.
- **From C:**
  - `Model<S>` with `View::render(&self)`, `Change`, and the construction ban, replacing A's `Observed<S, T>`.
  - `Timed`.
  - A `Notices` model passed to constructors, replacing A's `Notice` events and the `Services::subscribe_notices` list.
  - Worker shutdown by channel closure, so nothing joins.
  - TryExec precomputed into the launcher catalog.

**Where this departs from the cross-judge.** The judge advised against grafting C's construction ban. It argued that A's notify ban already makes a field outside `Observed` unable to redraw anything, so its scenario test would catch it. This synthesis takes the ban anyway:

- **A's hole is the exact bug class.** A view field changed in a `cx.listener` without a notify is the `a28c170` bug, and A catches it only if someone wrote that action's test.
- **The objections have small answers:**
  - The `InputState` exception is one typed constructor, `model::input_state`.
  - `Window::use_state`, `use_keyed_state` and `insert_entity` get around the ban, which C missed. They are now on the list too.
  - The rewrite to `Model<S>` happens in lanes that rewrite those entities anyway.
- **It is a simpler interface.** Grafting read-only render without `Model<S>` would need a host wrapper of its own. `Model<S>` is that wrapper, with the notify discipline inside it, so one type replaces A's `Observed` plus a host.

Fixes found during synthesis and checked against `main` `1777ac0`:

- **Volume.** Volume keeps #15's `Unavailable`/`AdjustFailed` split. All three candidates had merged it into one `Failed`.
- **`scripts/check`.** Every new check is a Perl `scan` pattern, because #16 replaced `git grep`.
- **`Blocking`** deliberately has no `Default`. That departs from the AGENTS rule "Build a value that takes no arguments through `Default`", because a `Default` would let any model in `services` make one.
- **`Ticket`** is `pub` with a private field, because the cfg(test) re-exported protocol enums carry it.
- **The command server** keeps #16's back-off.
- **Drag previews** (`dfafeae`) are compositor commands.

The consensus across all three, shipped as is:

- named worker threads that own all blocking;
- bounded `try_send` commands and unbounded `async_channel` reports;
- the test thread playing the worker;
- a draw counter plus a notify count as the re-render signal;
- `debug_selector` with `simulate_click`;
- the four leaks closed in their service lanes;
- the 50 ms, 1 s, 250 ms and 500 ms pollers deleted.

### Red-flag screen

Each candidate was screened against the architect skill's design red flags. Here is what the synthesis removed, and what it kept on purpose.

| Red flag | Where it appeared | Outcome |
|---|---|---|
| Hand-synced list | A's `subscribe_notices`; B's six hub lists and `Intent::samples`; C's port names repeated as strings | **Removed.** `Notices` is a constructor parameter, B's hub is rejected, and fakes are typed. **Kept on purpose:** the `Services` fields and their builders in `start` and `fake` (with `Fakes`). They are struct literals, so the build fails when they disagree. |
| Two ways to do one task | A's `on_pool` beside `Worker`; A's `Observed` beside plain fields; C's `on()` beside `change`; B's store beside `Local` and `Measured` | **Removed:** `once` and `Model<S>` are the only ways. **Kept on purpose:** `entity.change(..)` and `entity.update(cx, \|m, cx\| m.change(..))`. Both run `Model::change`, so both notify. |
| Importable internals | `pub(super)` blocking helpers in A and C | **Closed** by `Blocking`, `private_interfaces` and the `blocking_expect` scan. Protocol enums are re-exported only under `cfg(test)`. |
| Shallow module | C's `spawn`, `split`, `attach`, then store the task; B's Intent → Msg → reducer → Effect → hub chain | **Removed:** `Spawned::listen` is one call, and B's chain is rejected. |
| Pass-through | B's `StoreHandle::send` → `dispatch_all` → `apply` | **Rejected** with B. `Change` adapts two GPUI calls into one, so it is not a forwarding layer with the same shape. |
| Split ownership | Failure state written by `ShellApp`, `Arc<Mutex<RuntimeStatus>>` and `DiagnosticsView` | **Removed:** `Notices` is the one owner from lane 4 on. |
| Temporal decomposition | B spreads volume over `state/devices.rs`, `services/volume`, `hub.rs`, `intent.rs` and `controls.rs` | **Rejected:** a service's knowledge lives in its own directory. |

## Tradeoffs accepted

- **More threads.** We accept about 22 named, mostly idle threads in exchange for an empty GPUI pool, so timers never queue behind curl, PAM or D-Bus. One service also never stalls another.
- **Spurious redraws.** We accept that `change` notifies even when nothing visible changed, in exchange for no notify rule and no diffing. GPUI de-duplicates notifies per effect cycle.
- **A ban that rewrites every entity.** We accept a construction ban in exchange for notify being structural. `InputState` is the one exception, and it lives in `model.rs`.
- **Legacy churn.** Lane 3 adds an estimated hundred or more fn-level `legacy:` expects, which lanes 4-14 delete. In exchange, no new blocking call can land anywhere from lane 3 on, while other agents keep working.
- **Views see every model.** `Services` exposes every model to every view, in exchange for uniform constructors and one compiler-checked list. Privacy sits at each model's API.
- **Protocol enums re-exported under cfg(test),** in exchange for tests that play the worker with no fake I/O layer.
- **`debug_selector` tags in production views.** They are no-ops outside test builds, and in exchange tests click real listeners.
- **A model's `Timed` feedback.** A model that has a "recently changed" presentation, such as the volume level or a failed chip, owns its `Timed`, in exchange for no event plumbing to the views.
- **Judgment that remains:**
  - A `change` made from render. GPUI drops its notify.
  - The rule of one scenario test per user action, which tests and review back.

## What was rejected, and why

- **B's shape: one root store, `Intent`/`Msg`/`Effect`, GPUI-free services.**
  - Every dispatch dirties every window that reads the store, so per-window read tracking is lost.
  - `State::apply` grows back into `handle_update`.
  - One action crosses five to seven files.
  - Its six hub lists must be kept in sync.
  - The big last lane rewrites every view at once.
- **C's shape: feature slices.**
  - Compositor, config, appearance and clock feed many features and belong to none.
  - A `forbid` cannot sit on a slice that also holds its worker, so the backstop falls to path regexes.
  - Its lane 2 uses file-level `#![expect]`, which breaks the narrowest-item rule.
- **A's `Observed<S, T>`.** It leaves the a28c170 hole open; see the synthesis decision.
- **A's `Notice` events with `subscribe_notices`.** The `Notices` model needs no list and no subscription.
- **A's `on_pool`.** It is a second way to block, and it parks the pool that runs GPUI's timers.
- **A's join on the pool.** `Worker::close` waits on a channel instead.
- **C's `cfg(test)` switch inside `spawn`, with a port registry keyed by thread name.** It hides what tests run, and a name typo fails only at run time. `Services::fake` and `FakeWorker` are typed and explicit.
- **C's split of `Requests`/`Events`/`attach`.** The caller coordinates four steps; `Spawned::listen` is one.
- **C's `on()` listener adapter and per-consumer `Sources` structs.** The first is a second way to change; the second repeats handle lists.
- **A per-file `#![forbid]` list, or a `src/workers/` tree beside `src/ui/`.** One `forbid` on `ui/mod.rs` plus the token covers the same ground.
- **Banning `Entity::update`.** GPUI hands out `&mut T` in too many places. Banning construction is the single choke point, after which every `&mut T` is a harmless `&mut Model<S>`.
- **Services as a separate library crate.** Its `pub` items would escape `forbid(dead_code)`, and the token gives the same compile-time guarantee.
- **Workers on GPUI's `DedicatedExecutor`.** Real worker loops would block the single test thread, and #18 mandates named std threads.
- **Models as GPUI `Global`s.** Reading a global records no entity access, so views would need `observe_global` to redraw.
- **A notify-on-drop guard (like `GpuiBorrow`).** Its scope is invisible and can outlive an `.await`. The closure scopes the change.

## Decisions by the owner

Recorded on 30 November 2026.

1. **The construction ban stays.** Clippy bans `cx.new`, `Window::use_state`, `Window::use_keyed_state` and `AppContext::insert_entity`. All state goes through `Model<S>`, whose only change path notifies.
2. **Lane 3 is one pull request.** Every existing blocking call gets a `legacy:` expect. `scripts/check` fails when the number of `legacy:` expects rises above the limit it records. It does not fail when the number falls, so two migrations that merge close together cannot break `main`. Each migration lowers the limit in the same pull request that removes its expects.
3. **`NotificationClosed` on a user dismiss is a patch.** The notification spec requires the signal, so emitting it fixes a bug.
4. **`main` keeps waiting for the command socket after `run()`.** Shutdown must not depend on GPUI's 200 ms `on_app_quit` budget, so the socket file never outlives the process.
5. **The volume worker reports `Unavailable` once, on the change from available.** It stops recording a failure on every 1 s poll, which today floods Diagnostics.
6. **The repository is the only source of truth.** Documents outside the repository do not constrain the tray, notification or compositor boundaries. A document that should constrain them is added to the repository first.

## Next implementation step

Lanes 1 (`entry-layout`), 2 (`ui-layout`) and 3 (`blocking-lint`) have landed. Lane 4 (`model-notices`) is next.

Lane 3 added the blocking group to `clippy.toml` as the Backstop section lists it, and set `disallowed_methods` and `disallowed_macros` to `deny` in `Cargo.toml`. Clippy then reported 633 banned calls, 241 of them in the shell as it ships. Each sits in a fn that now carries `#[expect(clippy::disallowed_methods, reason = "legacy: lane N")]`: 303 fns, 123 of them outside test code. The lane closed the two leaks of its row and changed no other function body. It differs from the sketch in these places:

- **A script wrote the expects.** It reads clippy's diagnostics as JSON for the shipped build and for the test build, finds the innermost fn that holds each call, and writes the expect above it. No expect needed `cfg_attr`: every fn holds its call in each build that compiles it. The script and its table are kept with the lane's evidence, outside the repository.
- **N comes from the file's path.** A table maps each path to the lane that migrates it, after the Service mapping and the lanes table, and the longest prefix wins. Test code takes the lane of the code it tests, so `ui/scenario_tests/settings.rs` takes 8. A path that no lane names takes 14: `ui/shell/root.rs`, `ui/harness/`, `ui/tooltip/`, `cli/`, `logging.rs`, and the services `bus_name`, `default_apps`, `display_socket`, `file_chooser` and `thread_name`, which the mapping does not list. So `ShellApp::new` carries `lane 14`, although the calls in it belong to several services. The counts by lane are 4, 9, 0, 22, 47, 36, 16, 58, 20, 55 and 37 for lanes 4 to 14.
- **The grain holds in test code.** 181 of the 304 expects are in test code, under one and a half times the rest, so every expect sits on a fn there too, and no test module carries one.
- **The limit.** `scripts/check` records `legacy_limit=304`. A second entry of the scan, `legacy_expect`, counts the expects whose reason starts with `legacy:`. Above the limit the check fails and says to move the call into a worker. Below it the check passes and says to lower the limit, as decision 2 asks.
- **The scan reads more than the sketch's pattern.** `blocking_expect` also reads an expect inside `cfg_attr`. The fn after the attribute is a look-ahead, so a second expect on the same fn is read too. `extern` counts among a fn's qualifiers. `scan` already passed the file name to each rule. It blanks string literals, so the rule reads the reason from the file's text at the same offset.
- **Nothing can pass the scan yet.** `Blocking` arrives in lane 5. Until then every new expect of `clippy::disallowed_methods` fails, so a new blocking call can only go into a fn that already carries a `legacy:` expect.
- **The one expect that was there.** `say` in the tests of `theme/emoji_font.rs` writes to stderr around the test harness, under an expect of `clippy::disallowed_methods` that had a reason of its own. It now reads `legacy: lane 8` and is the 304th. The lane that removes the `legacy:` clause has to give it another home.
- **A path that does not resolve only warns, so `scripts/check` fails on the warning.** Clippy says that such a path "does not refer to a reachable function", but the warning comes from reading `clippy.toml`, not from a lint, and `-D warnings` does not fail on it. `scripts/check` therefore keeps what clippy prints and fails when it holds that warning. All 62 paths of the blocking group resolve.
- **TryExec.** `DesktopEntry::try_exec_missing` holds the answer, where the Service mapping drew a `launchable` in the launcher's catalog. `desktop_entry::discover_in` sets it on the launcher worker, and `is_launchable_for_desktop` reads it, so `AppCatalog::search` asks the file system nothing. An entry whose program is installed or removed later changes at the worker's next rescan, which runs when a desktop file changes, where it changed at the next search before.
- **The slideshow folder.** `WallpaperRuntime::apply_slideshow_with` no longer looks at the folder. The worker's `scan_images` already did, with the same sentences. Settings therefore shows `Applying...` and then `Error: folder does not exist: …`, where it showed the error at once. Three things changed with it. The log gains the two `wallpaper apply failed` warnings that every failed apply writes. Diagnostics names the action `Apply wallpaper`, where it said `Apply wallpaper slideshow`. A saved slideshow whose folder is gone is now recorded as a failure at startup, as a missing static image always was, where it was dropped without a word. The slideshow's schedule stays in the UI until lane 8.
- **Two of the four pieces of work on the GPUI thread remain.** The notification `Mutex` locked in render carries `lane 10`, and `PopupBlur::start` in render carries `lane 13`.

Lane 4 finds that a new blocking call fails the build, and that `git grep 'legacy:'` lists what is left. It adds `src/model.rs` and `services/notices/`. A lane that removes `legacy:` expects lowers `legacy_limit` in `scripts/check` to the new count in the same pull request. The four expects of the OSD carry `lane 4`: one in `ui/osd/view.rs` and three in its scenario tests.

Lane 2 landed in two parts. Part 2a moved `app.rs`, `app/`, `top_bar.rs`, `greeter.rs`, `layer_shell.rs` and `capture/harness.rs` into `src/ui/`. Part 2b split `ShellApp`'s impl by concern into files under `ui/shell/`. The lane changed `mod` and `use` lines, visibility, paths and test names, and no function body. It differs from the sketch in these places:

- **`ui/shell/`.** `root.rs` holds `ShellApp`, its fields, how it is built and its `Render`, where the tree drew `ShellState`. Sixteen files hold the rest of its impl, one concern each: `appearance`, `clipboard`, `clock`, `commands`, `compositor`, `config`, `devices`, `diagnostics`, `dock`, `launcher`, `notifications`, `outputs`, `overview`, `popups`, `tray` and `wallpaper`. Most carry the name of the service that takes the concern over, so a later lane lifts one file. Every field of `ShellApp` is `pub(in crate::ui)`, and a method that only another file of `ui/shell/` calls is `pub(super)`.
- **One `view.rs` per surface.** Each surface's directory holds a wiring-only `mod.rs` and the file that moved, named `view.rs`. `ui/bar/view.rs` is the former `top_bar.rs` whole, so `workspaces.rs`, `status.rs`, `controls.rs` and `clock.rs` wait for lane 6, and so does the end of the cycle between the shell root and the bar.
- **Out of `app.rs`.** The overview, the wallpaper surface, Diagnostics, clipboard history and the launcher sat in `app.rs` beside `ShellApp`. Each view has its directory now. `ui/shell/open.rs` holds `open_shell` with the bar surface's open, `ui/shell/windows.rs` the deferred opens, and `ui/harness/smoke.rs` the `--smoke-test` window.
- **Homes the tree did not draw.** `ui/osd/` holds the OSD pill and `mishap.rs`, `ui/settings/default_apps_page.rs` the Default apps page, and `ui/shell/backdrop.rs` the measurement of what is behind each surface, beside `ShellApp::surface_tokens`, which is its only caller.
- **No function is renamed.** `ui/mod.rs` exports the modules `shell`, `greeter` and `harness`, and `cli/launch.rs` calls `shell::open_shell`, `greeter::open`, `harness::open_smoke_window`, `harness::layer_shell::open` and `harness::capture_test::open`. The `open`, `open_smoke`, `open_layer_shell_test` and `open_capture_test` names of the tree wait for a lane that may rename.
- **Imports.** The views reached what `app.rs` imported through `use super::*`. Each file now names its own imports.
- **Visibility.** What a view shared with `app.rs` as `pub(super)` or `pub(crate)` is `pub(in crate::ui)`, and each surface's `mod.rs` re-exports its files with `pub(in crate::ui) use view::*`. The scenario tests were a child of `app` and read its private items. They sit beside the views now, so the fields and methods of `ShellApp` and of the panels that they read are `pub(in crate::ui)` as well.
- **Inline tests stay inline.** No moved file became a `mod.rs`, so each view keeps its `tests` module. The three tests of `app.rs` moved with the launcher and clipboard history they test.
- **Scenario tests.** `ui/scenario_tests/` holds one file per surface, and `support.rs` holds `run_scenario` and what else they share. `Probed` and `Rerender` arrive with lane 5. `fonts.rs` holds the scenario of `load_emoji_fallback`, so that function stays `pub(crate)` in `cli/launch.rs`.
- **Test names.** A moved test starts with its new module path: `test_ui_<surface>_`, such as `test_ui_osd_pill_expires_and_closes_its_surface`.
- **The capture test window.** `ui/harness/capture_test.rs` took its one test from `capture/mod_tests.rs`. It reads the controller from outside `capture/`, so `CaptureController`'s fields and `FRAME_QUEUE_CAPACITY` are `pub(crate)`.
- **The directory check** is in `scripts/check`: a `src/**/x.rs` beside a directory `src/**/x/` fails, and the message names the `mod.rs` to make.
- **Log lines name the new modules.** `env_logger` prints the module that logs, so part 2a turned `[ERROR rshell::app]` into `[ERROR rshell::ui::shell::root]`, and part 2b gave each line the file of its concern, such as `[WARN rshell::ui::shell::wallpaper]`. `scripts/cli-matrix` leaves that module path out of its comparison. Stdout, every exit status, and the rest of stderr are unchanged.

Part 2b moved each method of `ShellApp` out of `ui/shell/root.rs` into the file of its concern and changed no method body. Two comparisons of every function before and after, the test list, `scripts/cli-matrix`, and one `verify-rshell` run show it.

Lane 1 differed from the sketch in these places:

- **`theme/`.** The Meniscus tokens rebuilt `src/theme/` before the lane ran, so `theme.rs` already held only wiring. The lane renamed it to `theme/mod.rs` and moved no code.
- **`capture/`.** `mod.rs` split into `controller.rs`, `frame.rs`, `status.rs` and `harness.rs`, with its tests in `mod_tests.rs`. `harness.rs` was the `--capture-test` window that lane 2 moved to `ui/harness/capture_test.rs`. The tests build `CaptureController` and `CaptureTestApp` by their fields, which are `pub(super)` for that.
- **`cli/client.rs`** calls `services::command_server::connect_and_send`. The socket client itself moves in with lane 13.
- **`cli/launch.rs`** keeps the run modes in the one closure that `main` held, so the move changes no code. `load_emoji_fallback` is `pub(crate)`, because its scenario test sits with the other scenario tests.
- **`Args::parse`** returns `crate::Result`, and the error's text is the usage line. `Args` derives neither `Debug` nor `PartialEq`, because `greeter::Config` has neither.
- **The directory check** waited for lane 2, as the lanes table says, because `app.rs` still sat beside `app/`.
- **`scripts/cli-matrix`** is new. It runs two binaries over every form of the command line and compares their stdout, stderr and exit status. A later lane runs it to show that the command line's bytes did not change.

## Evidence

This synthesis's scratch crate pins gpui-kit 0.9.0 and gpui-pre 0.3.11 (test-support), with clippy and rustc 1.98.1, offline. Its results:

- **Clean build:** `cargo clippy --all-targets -- -D warnings` and `cargo test` pass, all three tests green. The entity, thread and clock bans were already active in `clippy.toml` for this run, so a view module and its scenario tests compile without a single opt-out. In place:
  - `Model<S>` with its two expects, `View`, `Change` for `Entity` and `WeakEntity`, and `Timed`;
  - `Blocking` as `pub(in crate::services)` behind `private_interfaces = "forbid"`. A `pub(super)` trait method and an unexported `pub fn` in a nested private module both take `&Blocking`, and both are accepted;
  - `#![forbid(clippy::disallowed_methods)]` on the view module and its inline tests;
  - a draw-counting test root built by `TestAppContext::add_window`, which needs no opt-out from the `AppContext::new` ban.
- **The tests show:**
  - a real `simulate_click` changes a model through `Change`, notifies it exactly once, and redraws the reading window;
  - a `Timed` deadline has not fired at `advance_clock(1999 ms)` and fires once at +2 ms;
  - a model the window never read does not redraw it.
- **Bans:** with a feature that calls each banned method, clippy reports exactly ten errors, one per call: `AppContext::new`, `AppContext::insert_entity`, `Window::use_state`, `Window::use_keyed_state`, `Context::notify`, `App::notify`, `App::refresh_windows`, `Window::refresh`, `std::thread::Builder::spawn` and `std::time::Instant::now`.
- **Leak:** re-exporting the `&Blocking` fn out of `services` fails to compile with two errors:
  - "type `services::worker::Blocking` is more private than the item `services::volume::worker::sink_exists` … reachable at visibility `pub(crate)`" (`private_interfaces`);
  - "type `services::worker::Blocking` is private", at the line in `ui` that names the fn.

The four `scan` patterns above were run with `perl -w` against sample Rust:

- **`blocking_expect`** behaves as specified:
  - it accepts an opt-out on a `run_bounded` signature that rustfmt splits across lines and that takes `io: &Blocking`;
  - it accepts one whose fn has generics, other attributes and `&Blocking`;
  - it accepts a `legacy:` opt-out, and an expect of another lint;
  - it rejects a `pub(super)` helper with no token, and an opt-out on a `let` statement.
- **`wiring_only`** flags a struct, an inline module, an impl, a const and a `const fn` in a `mod.rs`. It passes `mod`, `pub use`, the `#[path]` test module, and `fn main` in `main.rs`.
- **`file_level_lint`** flags `#![expect(..)]`, `#![allow(..)]` and `#![cfg_attr(.., allow(..))]`, and passes `#![forbid(..)]`.
- **`interior_mutability`** flags `Rc<Cell<..>>` and `RefCell::new`, and passes `OnceCell` and `Measured`.

The candidates' own probes, from the earlier rounds:

- `Observed` plus `Worker` re-rendering through a `FakeWorker` (A);
- `private_interfaces` rejecting a crate-visible `&Blocking` fn, and deadlines on the fake clock (B);
- a generic draw-counting root view (C).

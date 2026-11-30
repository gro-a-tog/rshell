# Every entity is a `Model<S>`

`a28c170` and `08f4c47` changed entity state without `cx.notify()`, and today a dozen user actions still do. Privacy can force a mutator to take `&mut Context<Self>`, but it cannot force the body to notify.

rshell makes notifying structural:

- **One type.** Every entity rshell owns is a `crate::model::Model<S>`. Its state field is private to `src/model.rs`, and `Model::change` is the only way to get `&mut S`. `change` always notifies.
- **One constructor.** `Model::new` is the only way to build an entity. `clippy.toml` bans `AppContext::new`, `AppContext::insert_entity`, `Window::use_state` and `Window::use_keyed_state` everywhere else.
- **One redraw.** It bans `Context::notify`, `App::notify`, `App::refresh_windows` and `Window::refresh` too.
- **Read-only render.** Views implement `model::View`, whose `render` takes `&self`.
- **Time and deadlines.** Deadlines use `model::Timed` on GPUI's clock. `Instant::now` is banned on the GPUI thread, so tests drive time with `advance_clock`.

## Considered options

- **An `Observed<S, Owner>` field wrapper, with only the notify ban.** Rejected, against the cross-judge's advice. A view field kept outside the wrapper and changed in a listener is the `a28c170` bug, and only a test for that action would catch it. Read-only render would need its own host wrapper anyway, and `Model<S>` is that wrapper.
- **Views as an immutable `Shown<V>`, with all state in one store.** Rejected with the store itself (ADR 0002).
- **Banning `Entity::update`.** Rejected. GPUI hands out `&mut T` through listeners, observers, subscriptions and windows. Banning construction is the single choke point.
- **A notify-on-drop guard.** Rejected. Its scope is invisible and can outlive an `.await`.

## Consequences

- **One exception.** `gpui_component`'s `InputState` notifies inside its own methods, and it is the only entity built outside `Model::new`, through `model::input_state`.
- **Interior mutability.** `Cell` and `RefCell` would bypass `change`, so a `scripts/check` scan rejects them in views and service state. The one exception is `model::Measured`, which holds prepaint geometry.
- **Test roots.** A test window's draw-counting root is built by `TestAppContext::add_window` inside GPUI, so it needs no opt-out.
- **What stays judgment.** A `change` made from render is still possible, and GPUI drops its notify. Scenario tests and review cover it.
- **Extra redraws.** `change` notifies even when nothing visible changed. That costs redraws, but there is no notify rule left to remember.

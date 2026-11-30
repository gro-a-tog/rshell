# Blocking work needs a `Blocking` token

Blocking work kept reaching the GPUI thread: `a74ddcf` and `440bc8f` fixed earlier cases, and four more remain. Every blocking adapter is `pub`, so any view can call one. A `clippy.toml` list of blocking calls alone does not stop this. Clippy applies the list crate-wide, and any item can opt out with `#[expect]`, including a helper in a worker file that a model then calls.

rshell makes blocking a type-level capability:

- **The token.** `services::worker::Blocking` is `pub(in crate::services)`, `!Send` and `!Sync`. Only the worker runtime makes one, on a thread it started, and lends it to the worker body.
- **The compiler.** `private_interfaces = "forbid"` in `Cargo.toml` rejects any fn that takes `&Blocking` and is reachable outside `services`.
- **The clippy list.** `clippy.toml` lists the blocking calls: files, paths, processes, sockets, blocking channel waits, locks, zbus blocking, Wayland round trips, `image::open` and GPUI `block_on`. `Cargo.toml` sets `disallowed_methods` to `deny`.
- **The scan.** A `scripts/check` scan accepts an opt-out only on a fn whose parameters name `Blocking`, except in the runtime itself, the pre-GPUI CLI client and service test files.
- **The views.** `src/ui/mod.rs` carries `#![forbid(clippy::disallowed_methods)]`, so no view can opt out at all.

## Considered options

- **The clippy list with path-based opt-out zones** (worker files only). Rejected. A model can still call a blocking helper that sits in a zone file, through `pub(super)`.
- **A copyable token that is visible everywhere,** with a private constructor. Rejected. The helpers taking it would stay importable, and only `private_interfaces` makes them unexportable.
- **A blocking facade over fs, process, zbus and Wayland.** Rejected. It would be a wide, shallow pass-through layer.
- **`#![deny]` in UI modules.** Rejected. A narrower `#[expect]` overrides `deny`; `forbid` turns it into error E0453.

## Consequences

- **The signatures.** Every backend trait and blocking helper takes `io: &Blocking`. Worker unit tests use the test-only `Blocking::for_test()`.
- **A departure from AGENTS.md.** `Blocking` deliberately has no `Default`, unlike the rule "Build a value that takes no arguments through `Default`". A `Default` would let any model make one.
- **Threads and the pool.** One-shot blocking jobs run on named `once` threads, never on GPUI's pool. `std::thread::Builder::spawn` is banned outside the runtime.
- **The migration ledger.** The lane that adds the list puts an item-level `legacy:` expect on every existing site, and later lanes delete them. The final lane removes the `legacy:` exemption and adds the `forbid`.

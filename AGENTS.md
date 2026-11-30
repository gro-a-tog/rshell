# rshell repository instructions

## Versions and releases

rshell follows Semantic Versioning 2.0.0 (<https://semver.org>) to the letter.

- A **release** is each change that lands on `main`: a merged pull request or a direct commit, documentation included. Every release carries a new version, so set the version once per pull request, not once per commit.
- rshell's **public API** is:
  - the command line: its subcommands, flags, exit codes, and the output of `rshell ping`, `rshell settings`, and `rshell launcher`
  - the command socket protocol
  - the configuration file format
  - the user-facing features: panels, settings, and integrations
- Pick the increment by the release's largest change to the public API:
  - A **breaking change** removes or changes something in the public API. While the major number is 0, it increments the minor number. From `1.0.0` on, it increments the major number. Lower numbers reset to 0.
  - A **feature** adds a panel, setting, flag, config key, or integration without breaking anything, or deprecates part of the public API. It increments the minor number and resets the patch number.
  - Everything else increments the patch number: a bug fix, a refinement of an existing feature, an internal change, or documentation. For example, `0.2.9` becomes `0.2.10`.
- rshell stays on `0.y.z` until the owner-session acceptance in `STATUS.md` (S12) passes. Then `1.0.0` declares the public API stable.
- Change the version only in the `[package]` table of `Cargo.toml`. `flake.nix` reads it from there. `cargo update -p rshell --offline` updates `Cargo.lock`, and builds with `--locked` fail while it is stale.
- Each release gets the tag `vX.Y.Z` and a GitHub Release page. `scripts/release` creates both, and the `release` CI job runs it after every push to `main`.

## Rust conventions

- Write new and rewritten Rust code in the rust10x style. Before you write error types, module layout, tests, or constructors, read the matching guide in <https://github.com/rust10x/rust10x/tree/main/pack/guide/base>: `best-practices-error.md`, `best-practices-code-structure.md`, `best-practices-test.md`, or `best-practices-general.md`.
- The whole codebase is moving to rust10x, one rule per pull request (`docs/adr/0001-rust10x-for-all-code.md`). Until a rule's restyle has landed, match the style around code you only touch lightly, so each restyle stays in its own pull request.
- rshell departs from rust10x in one place. An error's `Display` prints its readable message, such as the `Custom` string, instead of `{self:?}`, because Diagnostics and other panels show error text to the user.

## Design language

- Before you change how a surface looks or moves, read `docs/design/meniscus/meniscus-design-language.md`. Section 1 decides which material an element gets, sections 2 to 5 hold the material, shape, droplet, colour, and type values, and section 6 holds the motion tokens.
- Section 7.1 holds rshell's own rules for the bar, dock, OSD, notifications, panels, workspace drag pane, and greeter. `src/theme/` turns the document's values into the `Tokens` views draw with, and `docs/tokens.md` documents `tokens.toml` and the appearance settings that override them.
- Before you change how something opens, closes, takes focus, gives feedback, or is worded, read `docs/design/rshell-hig.md`. Its Rules bind. Its Proposals do not bind until the owner adopts them.

## Verify behavior in the real shell

- `.claude/skills/verify-rshell/` drives the built shell inside a disposable, off-screen nested Hyprland, and any agent can use it. Read its `SKILL.md`, run `.claude/skills/verify-rshell/bin/verify-rshell launch`, and follow `features/README.md` for the feature you are proving. Prove changes there, never in the owner's own session.

## Rules and what enforces them

Run `scripts/check` before you commit. CI runs the same script on every pull request and push to `main`.

| Rule | Enforced by |
|---|---|
| Delete dead code, or compile test-only helpers with `#[cfg(test)]`. | `dead_code` and `unused_imports` are `forbid` in `Cargo.toml`, so the build fails and no `allow` or `expect` can override them. |
| Delete a field that is only written, or that always holds one value, with everything that feeds it. | Judgment. `dead_code` counts a write through `&mut self`, a method call on the field, and a derived `PartialEq` as reads, so it misses these. |
| Suppress any other lint only with `#[expect(lint, reason = "...")]` on the narrowest item. | `clippy::allow_attributes` and `clippy::allow_attributes_without_reason` in `Cargo.toml`, and `scripts/check` rejects a file-level `#![allow]` or `#![expect]`, on its own or inside `#![cfg_attr]`. |
| Keep every item in `src/main.rs` private. A `pub` item at the crate root hides dead code from `forbid(dead_code)`. | `scripts/check` rejects `pub` items in `src/main.rs`. |
| Keep `src/main.rs` and every `mod.rs` to module wiring: the module docs, the `mod` and `use` lines in a `Modules` region, and `fn main` in `src/main.rs`. Put code in sibling files, and the tests of a `mod.rs` in a sibling `mod_tests.rs` that the `Modules` region declares with `#[cfg(test)]` and `#[path]`. | `scripts/check` rejects an item or an inline module in `src/main.rs` or a `mod.rs`, except `fn main` in `src/main.rs`. The `Modules` region is judgment. |
| Report runtime diagnostics with `log::error!`, `warn!`, `info!`, or `debug!`. Print only command-line output and test-mode results, under a scoped `#[expect(clippy::disallowed_macros, reason = "...")]`. The command line's own lines live in `src/cli/print.rs`, one function for each print site. | `disallowed-macros` and `disallowed-methods` (`std::io::stderr`, `std::io::stdout`) in `clippy.toml`, and `clippy::dbg_macro` in `Cargo.toml`. |
| When a change must not alter the command line, build `rshell` before and after it and run `scripts/cli-matrix BEFORE AFTER`. | Judgment. `scripts/cli-matrix` runs both binaries over every argument form, the test modes, and the commands, with no display and an empty runtime directory, and fails when stdout, stderr, or an exit status differs. |
| Return `crate::Result<T>` and build errors with `crate::Error` from `src/error.rs`. A channel or state payload that must be `Clone` or `PartialEq` holds `Result<T, crate::Failure>`, built from a `crate::Error`. Never use `Result<_, String>`. | The `Result<_, String>` ban in `scripts/check`. |
| Carry a failure in a field, variant, or return value as `crate::Error`, or as `crate::Failure` where the payload must be `Clone` or `PartialEq`, never as a bare `String` or `Option<String>`. Turn it into text only where it is shown. | Judgment. Names don't mark a failure reliably: `reason` and `message` also name display text such as an OSD message, and greetd's wire field `error_type` must stay a `String`. A grep would miss payloads and flag correct code. |
| Don't call `unwrap()` or `expect()`, in tests either. Use `?`, `let ... else`, or `unwrap_or_else` instead, and recover a poisoned `Mutex` with `.lock().unwrap_or_else(PoisonError::into_inner)`. | `clippy::unwrap_used` and `clippy::expect_used` are `deny` in `Cargo.toml`. `clippy.toml` sets neither `allow-unwrap-in-tests` nor `allow-expect-in-tests`, so they cover tests too. |
| Inline simple variables in format strings: `format!("{name}")`. Keep a field access such as `person.name` as a positional argument. | `clippy::uninlined_format_args` is `deny` in `Cargo.toml`, and `allow-mixed-uninlined-format-args = false` in `clippy.toml` extends it to strings that mix both kinds. |
| Bind by reference through match ergonomics: match on `&value` and write plain bindings, without `ref` or `ref mut`. | `clippy::ref_patterns` is `deny` in `Cargo.toml`. |
| Join a nested `if let` or `if` into one let-chain: `if let Some(x) = a && x.is_ready()`. | `clippy::collapsible_if` is `deny` in `Cargo.toml`. |
| Build a value that takes no arguments through `Default`, derived when the derived values are right. Keep `new` for a constructor with arguments. | `scripts/check` rejects every no-argument `fn new`, whatever it returns, except a `const fn new()` that a `static` initializer needs and a trait method declaration. `clippy::derivable_impls` is `deny` in `Cargo.toml` and catches a hand-written `Default` that a derive could replace. `clippy::new_without_default` cannot help, because it checks only items reachable from outside the crate. |
| Name constructors `new(...)` and `from_...(...)`, consuming builders `with_...(self, ...) -> Self`, and setters `set_...(&mut self, ...)`. Take `impl Into<...>` where callers pass more than one string or path type. | `clippy::wrong_self_convention` is `deny` in `Cargo.toml` and checks the receiver of `from_`, `into_`, `to_`, `as_`, and `is_` methods. The rest is judgment. |
| Implement `Default`, `From`, `FromStr`, and other standard traits in their own `impl` blocks, not as inherent methods that reuse the trait's method name. | Judgment. `clippy::should_implement_trait` checks only items reachable from outside the crate, and every rshell module is private. |
| Pass a char or a char array as a string pattern: `trim_start_matches([' ', '\t'])`. | `clippy::manual_pattern_char_comparison` is `deny` in `Cargo.toml`. |
| Import a macro with `use` and call it unqualified: `use wayland_client::event_created_child;`, then `event_created_child!(...)`. | Judgment. No clippy lint checks macro paths. |
| Put a blank line before a field or variant that carries a comment or attribute, unless it comes first. | Judgment. Neither clippy nor stable rustfmt checks it. |
| Write tests to rust10x `best-practices-test.md`: name each `test_<module_path>_<function>_<variant>`, return `Result<()>`, use `?` and `.ok_or("Should …")?` in place of `unwrap` and `expect`, wrap an inline test module in the `Tests` region, and mark its sections. `#[gpui_kit::test]` drops the test's return value, so a scenario returns its `Result` through `run_scenario` in `src/app/scenario_tests.rs`. | The test-name check in `scripts/check`, which lists every compiled test, ignored ones included, and fails on a name without the `test_` prefix. `clippy::unwrap_used` and `clippy::expect_used` reject `unwrap` and `expect`. The return type, the `Tests` region, and the section markers are judgment. |
| Set one new version per release, in `Cargo.toml` only. | CI runs `scripts/release --check` on every pull request, which fails unless the version is higher than every released tag and than the version on `main`, and fails when it cannot read either. `scripts/release` refuses a version whose tag marks another commit, and a version that is not higher than a release that does not contain the commit, so a direct push to `main` cannot publish a version behind the latest one. `--locked` builds fail while `Cargo.lock` is stale, and `flake.nix` reads `Cargo.toml`. Picking the increment against the public API list is judgment. |
| Tag every release `vX.Y.Z` and publish its GitHub Release page. | The `release` job in `.github/workflows/check.yml` runs `scripts/release`. |
| Tests never reach the owner's display, compositor, or session bus. A test that needs a compositor goes through `verify-rshell`. A test that needs a session bus is `#[ignore]`d and runs under `dbus-run-session`. | `scripts/check` runs `cargo test` with `WAYLAND_DISPLAY`, `WAYLAND_SOCKET`, `DISPLAY`, `HYPRLAND_INSTANCE_SIGNATURE`, and `DBUS_SESSION_BUS_ADDRESS` unset, so a helper that connects fails instead of reaching the owner's session. |
| Prove a UI, CLI, or socket change in the real shell with `verify-rshell`, never in the owner's session. | Judgment. |
| Follow the Rules in `docs/design/rshell-hig.md` when a change affects how a surface opens, closes, takes focus, gives feedback, or is worded. Build a Proposal only after the owner adopts it. | Judgment. |
| Do file, process, D-Bus, and socket work on a worker thread, not in a GPUI handler or `render`. | Judgment. Past fixes: `a74ddcf`, `5273129`, `37cd133`. |
| Start a thread with `std::thread::Builder::new().name("rshell-<purpose>".into()).spawn(...)` and return its `io::Error` as `crate::Error`. If the shell cannot run without the thread, log the failure with `error!` and exit, as `open_shell` does when `Session::start` fails. Otherwise log it with `error!` and run without that feature. A worker that `ShellApp::new` starts passes its spawn result through `FailureHistory::record_start`, which logs the failure and makes Diagnostics show the feature as Unavailable. | `std::thread::spawn` panics when the OS refuses a thread, so `disallowed-methods` in `clippy.toml` bans it, in tests too. The thread name and the failure handling are judgment. |
| After a handler changes an entity's state, call `cx.notify()` so GPUI re-renders. | Judgment. Past fixes: `a28c170`, `8d37492`, `449c6d3`. |
| Draw colours, radii, spacing, shadows, and motion from `Tokens`, not literals. Add a new value to `src/theme/meniscus.rs` or `motion.rs` with its section and provenance, give it a key in `manifest.rs` so `tokens.toml` can override it, and add a rule to `manifest::validate` where the design language implies one. | Judgment. Literal colours remain in `layer_shell.rs`, `capture/harness.rs`, and a few views until their restyle. The `theme::manifest` tests reject unknown keys, so a value without a key cannot be overridden. |
| Keep every ink its designed colour. Where text misses 4.5:1, raise its surface's tint, never change the text. A new translucent material, or a new ink on one, goes into `tokens::translucents`. | `manifest::validate` rejects tokens whose inks cannot read on their tints in every state they are drawn in (`LowContrast`, `Unreadable`), and the `theme::tokens` tests check the built-in materials over a black backdrop. Not switching the text colour is judgment. |
| Take a translucent surface's tokens from `ShellApp::surface_tokens` with the surface's layer-shell namespace, so that its tint is raised for what is behind it. Only that function decides between the measured wallpaper and the assumed backdrop. | `ShellApp::tokens` compiles only under `#[cfg(test)]`, so no accessor hands a view the tokens before its backdrop is known. Not reading the `tokens` field directly inside `src/app/`, and passing the right namespace, are judgment. |
| Round a corner inside a padded container with `Radii::concentric`, or `Tokens::inset_radius` directly inside a frost panel, instead of a literal radius. | Judgment. |
| A Settings value that tunes a token reaches `Tokens` through `Preferences` as a floor or a default. `shell.json` writes it as `"auto"` or a number, and `AppearanceSettings::validate` checks its range. | `ShellConfig::validate` runs when `shell.json` loads and in `ShellConfigRuntime::apply`, `deny_unknown_fields` rejects unknown keys, and the `services::shell_config` tests round-trip each setting. |

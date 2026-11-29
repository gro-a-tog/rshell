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

## Rules and what enforces them

Run `scripts/check` before you commit. CI runs the same script on every pull request and push to `main`.

| Rule | Enforced by |
|---|---|
| Delete dead code, or compile test-only helpers with `#[cfg(test)]`. | `dead_code` and `unused_imports` are `forbid` in `Cargo.toml`, so the build fails and no `allow` or `expect` can override them. |
| Suppress any other lint only with `#[expect(lint, reason = "...")]` on the narrowest item. | `clippy::allow_attributes` and `clippy::allow_attributes_without_reason` in `Cargo.toml`, and `scripts/check` rejects a file-level `#![allow]`. |
| Keep every item in `src/main.rs` private. A `pub` item at the crate root hides dead code from `forbid(dead_code)`. | `scripts/check` rejects `pub` items in `src/main.rs`. |
| Report runtime diagnostics with `log::error!`, `warn!`, `info!`, or `debug!`. Print only command-line output and test-mode results, under a scoped `#[expect(clippy::disallowed_macros, reason = "...")]`. | `disallowed-macros` and `disallowed-methods` (`std::io::stderr`, `std::io::stdout`) in `clippy.toml`, and `clippy::dbg_macro` in `Cargo.toml`. |
| Return `crate::Result<T>` and build errors with `crate::Error` from `src/error.rs`. A channel or state payload that must be `Clone` or `PartialEq` holds `Result<T, crate::Failure>`, built from a `crate::Error`. Never use `Result<_, String>`. | The `Result<_, String>` ban in `scripts/check`. |
| Don't call `unwrap()` or `expect()` outside tests. Use `?`, `let ... else`, or `unwrap_or_else` instead, and recover a poisoned `Mutex` with `.lock().unwrap_or_else(PoisonError::into_inner)`. | `clippy::unwrap_used` and `clippy::expect_used` are `deny` in `Cargo.toml`. `allow-unwrap-in-tests` and `allow-expect-in-tests` in `clippy.toml` exempt tests until their restyle lands. |
| Set one new version per release, in `Cargo.toml` only. | CI runs `scripts/release --check` on every pull request, which fails unless the version is higher than every released tag. `scripts/release` refuses a version whose tag marks another commit. `--locked` builds fail while `Cargo.lock` is stale, and `flake.nix` reads `Cargo.toml`. Picking the increment against the public API list is judgment. |
| Tag every release `vX.Y.Z` and publish its GitHub Release page. | The `release` job in `.github/workflows/check.yml` runs `scripts/release`. |
| Do file, process, D-Bus, and socket work on a worker thread, not in a GPUI handler or `render`. | Judgment. Past fixes: `a74ddcf`, `440bc8f`. |
| After a handler changes an entity's state, call `cx.notify()` so GPUI re-renders. | Judgment. Past fixes: `a28c170`, `08f4c47`. |

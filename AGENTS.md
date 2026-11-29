# rshell repository instructions

## Version increments

- Increment the rshell version once per completed implementation commit, following Semantic Versioning (<https://semver.org>). Skip version increments for documentation-only and repository-instruction changes.
- rshell's public interface is its command line, the command socket protocol, the configuration file format, and the behavior people see. Pick the increment by what the commit does to that interface:
  - A new feature, or while the major number is 0 a breaking change, increments the minor number and resets the patch number to 0. For example, `0.1.6` becomes `0.2.0`.
  - A fix or an internal change increments the patch number, which has no upper limit. For example, `0.2.9` becomes `0.2.10`.
  - From `1.0.0` on, a breaking change increments the major number and resets the other two.
- Change the version only in the `[package]` table of `Cargo.toml`. `flake.nix` reads it from there, and running `cargo update -p rshell --offline` (or any build without `--locked`) updates `Cargo.lock`. Builds with `--locked` fail while `Cargo.lock` is stale.

## Rust conventions

- Write new and rewritten Rust code in the rust10x style. Before you write error types, module layout, tests, or constructors, read the matching guide in <https://github.com/rust10x/rust10x/tree/main/pack/guide/base>: `best-practices-error.md`, `best-practices-code-structure.md`, `best-practices-test.md`, or `best-practices-general.md`.
- When you change existing code without rewriting it, match the style around it. Restyle existing code to rust10x only in a commit dedicated to that restyle.
- rshell departs from rust10x in one place. An error's `Display` prints its readable message, such as the `Custom` string, instead of `{self:?}`, because Diagnostics and other panels show error text to the user.

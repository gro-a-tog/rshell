# rshell repository instructions

## Version increments

- Increment the rshell version once per completed implementation commit. Skip version increments for documentation-only and repository-instruction changes.
- Keep the patch number between 0 and 9. If it is less than 9, add 1 to it. If it is 9, add 1 to the minor number and reset the patch number to 0. For example, `0.1.8` becomes `0.1.9`, then `0.2.0`.
- Keep the rshell version in `Cargo.toml`, the `rshell` package entry in `Cargo.lock`, and the Nix package definition in `flake.nix` in sync.

## Rust conventions

- Write new and rewritten Rust code in the rust10x style. Before you write error types, module layout, tests, or constructors, read the matching guide in <https://github.com/rust10x/rust10x/tree/main/pack/guide/base>: `best-practices-error.md`, `best-practices-code-structure.md`, `best-practices-test.md`, or `best-practices-general.md`.
- When you change existing code without rewriting it, match the style around it. Restyle existing code to rust10x only in a commit dedicated to that restyle.
- rshell departs from rust10x in one place. An error's `Display` prints its readable message, such as the `Custom` string, instead of `{self:?}`, because Diagnostics and other panels show error text to the user.

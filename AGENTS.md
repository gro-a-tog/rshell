# rshell repository instructions

## Version increments

- Increment the rshell version once per completed implementation commit. Skip version increments for documentation-only and repository-instruction changes.
- Keep the patch number between 0 and 9. If it is less than 9, add 1 to it. If it is 9, add 1 to the minor number and reset the patch number to 0. For example, `0.1.8` becomes `0.1.9`, then `0.2.0`.
- Keep the rshell version in `Cargo.toml`, the `rshell` package entry in `Cargo.lock`, and the Nix package definition in `flake.nix` in sync.

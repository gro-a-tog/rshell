# Nix binary cache

GitHub Actions builds the rshell Nix package on pull requests and on pushes to `main`. To publish builds from `main`, create a public Cachix cache with hosted signing, set the repository Actions variable `CACHIX_CACHE_NAME` to its name, and set the Actions secret `CACHIX_AUTH_TOKEN` to a write token for that cache. The upload includes the package and its runtime dependencies.

After the first upload, use the substituter URL and public key shown on the cache page in your NixOS configuration.

```nix
nix.settings = {
  extra-substituters = [ "https://CACHE_NAME.cachix.org" ];
  extra-trusted-public-keys = [ "PUBLIC_KEY_FROM_CACHE_PAGE" ];
};
```

Use an rshell revision built by the workflow with the same flake inputs. Nix substitutes an exact store path. A different revision or an input override can require a local build.

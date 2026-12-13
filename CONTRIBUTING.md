# Contributing

Thanks for helping improve Astra. The desktop app pulls
[`astra-core`](https://github.com/astra-praxis/astra-core) as a Cargo git
dependency pinned to tag `v0.1.0`, so cloning this repository is enough.

If you also need to change the runtime, point Cargo at a local checkout with an
**uncommitted** `src-tauri/.cargo/config.toml` (or `astra/.cargo/config.toml`):

```toml
[patch."https://github.com/astra-praxis/astra-core"]
astra-agent = { path = "../astra-core" }
# …one entry per crate
```

Never commit that file or the path-source `Cargo.lock` it produces.

## Before you open a PR

```sh
cd src && pnpm typecheck && pnpm test && pnpm build
cd ../src-tauri && cargo test --lib && cargo clippy --all-targets -- -D warnings
```

All four must pass.

## Design rules

- **Core stays in `astra-core`.** Desktop code owns Tauri windows, settings and
  UI state; agent execution, permissions, events and persistence belong to the
  core crates.
- **Permissions only narrow.** A host precheck may allow or deny, never widen
  the hardcoded veto.
- **No OS keychain.** Secrets use the `~/.astra` file envelope so headless and
  desktop hosts behave identically.
- **Mobile protocol is frozen.** The daemon and the desktop bridge emit the
  same frames; do not change casing or field names without checking the mobile
  client.

## Commit style

Short, imperative subjects (`fix(bridge): …`, `feat(settings): …`). Keep
refactors out of bug-fix commits.

## License

By contributing you agree that your changes are licensed under Apache-2.0.

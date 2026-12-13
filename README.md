# Astra

**A local-first AI coding agent for the desktop — your files, your keys, your machine.**

[中文](README_zh.md) · [Core SDK](https://github.com/astra-praxis/astra-core) · [Releases](https://github.com/astra-praxis/astra/releases)

<!-- TODO(open-source): hero screenshot + a 15–30s approval demo GIF. -->

Astra is a Tauri 2 desktop app built on [`astra-core`](https://github.com/astra-praxis/astra-core):

- **Agent chat with real tools** — read/edit files, run commands, search the web, generate documents and images in a chosen workspace.
- **Multi-session tabs** — runs keep working in background tabs; history is restored from SQLite.
- **Approval that stays in your hands** — every side-effecting tool call passes a four-layer permission chain; session-scoped approvals reduce repeat prompts without ever auto-allowing shell.
- **Phone anywhere** — scan a QR to pair the Astra mobile app; approvals and questions can be answered from the lock screen while the agent keeps running on your machine.

Everything runs locally. Model traffic goes only to the provider you configure; secrets live in a file envelope under `~/.astra`, never in the OS keychain.

## Download

Grab an installer from [GitHub Releases](https://github.com/astra-praxis/astra/releases) (macOS `.dmg`, Windows `.msi`, Linux `.AppImage`/`.deb`), then open **Settings → Models** and add an OpenAI-compatible endpoint.

## Build from source

The desktop app consumes its Rust dependencies through path dependencies, so clone the two repositories side by side:

```text
workplace/
├── astra-core/     # agent runtime, memory engine and daemon
└── astra/          # this repository
```

```sh
git clone https://github.com/astra-praxis/astra-core.git
git clone https://github.com/astra-praxis/astra.git

cd astra/src
pnpm install
pnpm build

cd ../src-tauri
cargo run            # or: pnpm tauri dev from src/
```

Requirements: Rust stable, Node 20+, pnpm, and the platform tools required by Tauri 2.

## Headless server

Want the same agent on a VPS, with the phone as the only UI? Build `astra-daemon` from `astra-core` — one binary, SQLite + rustls, no desktop needed:

```sh
cargo build --release -p astra-daemon
astra-daemon pair --bind 0.0.0.0:8787 --name "vps"
astra-daemon
```

See [`astra-core/docs/SELF_HOSTING.md`](https://github.com/astra-praxis/astra-core/blob/main/docs/SELF_HOSTING.md).

## Architecture

- **Frontend:** React 19 + TypeScript + Zustand + Radix UI, bundled with Vite.
- **Host:** Tauri 2 / Rust (`src-tauri`), embedding `astra-core` for the run loop, tools, permissions and persistence.
- **Storage:** SQLite thread store plus an encrypted memory store under the app data directory.
- **Mobile:** the desktop runs an authenticated LAN bridge; an optional out-bound relay makes it reachable across networks.

The runtime design (crate layers, `SessionHub`, permission pipeline) is documented in [`astra-core/docs/ARCHITECTURE.md`](https://github.com/astra-praxis/astra-core/blob/main/docs/ARCHITECTURE.md).

## Development gates

```sh
cd src && pnpm typecheck && pnpm test && pnpm build
cd ../src-tauri && cargo test --lib && cargo clippy --all-targets -- -D warnings
```

## License

Apache-2.0. See [LICENSE](LICENSE).

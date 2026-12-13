# Astra

**本地优先的桌面 AI 编码 Agent —— 文件、密钥、机器都留在你自己手里。**

[English](README.md) · [内核 SDK](https://github.com/astra-praxis/astra-core) · [安装包](https://github.com/astra-praxis/astra/releases)

Astra 是基于 Tauri 2 的桌面应用，内核是 [`astra-core`](https://github.com/astra-praxis/astra-core)：

- **带真实工具的 Agent 对话** —— 在指定工作目录里读写文件、执行命令、搜索网页、生成文档与图片。
- **多会话标签页** —— 运行中的会话可驻留后台继续工作，历史从 SQLite 恢复。
- **审批权始终在你手里** —— 每次有副作用的工具调用都经过四层权限链；会话级放行减少重复弹窗，但永不自动放行 shell。
- **手机随时随地** —— 扫码绑定 Astra 手机 App，锁屏即可批准权限、回答问题，Agent 继续在本机跑。

所有数据与密钥都在本机；模型流量只发往你配置的服务商；密钥使用 `~/.astra` 下的文件信封加密，不使用系统钥匙串。

## 下载安装

从 [GitHub Releases](https://github.com/astra-praxis/astra/releases) 下载对应平台安装包（macOS `.dmg`、Windows `.msi`、Linux `.AppImage`/`.deb`），打开「设置 → 模型与服务商」添加一个 OpenAI 兼容端点即可。

## 从源码构建

桌面端通过 path 依赖使用内核与记忆工作区，请并排克隆两个仓库：

```text
workplace/
├── astra-core/     # Agent 运行时、记忆引擎与 daemon
└── astra/          # 本仓库
```

```sh
git clone https://github.com/astra-praxis/astra-core.git
git clone https://github.com/astra-praxis/astra.git

cd astra/src
pnpm install
pnpm build

cd ../src-tauri
cargo run            # 或在 src/ 下执行 pnpm tauri dev
```

需要：Rust stable、Node 20+、pnpm，以及 Tauri 2 的平台依赖。

## 无头服务器

想让同一套 Agent 跑在 VPS 上、只把手机当界面？从 `astra-core` 构建 `astra-daemon`（单二进制，SQLite + rustls，无需桌面环境）：

```sh
cargo build --release -p astra-daemon
astra-daemon pair --bind 0.0.0.0:8787 --name "vps"
astra-daemon
```

部署说明见 [`astra-core/docs/SELF_HOSTING.md`](https://github.com/astra-praxis/astra-core/blob/main/docs/SELF_HOSTING.md)。

## 架构

- **前端**：React 19 + TypeScript + Zustand + Radix UI，Vite 构建。
- **宿主**：Tauri 2 / Rust（`src-tauri`），嵌入 `astra-core` 的 run loop、工具、权限与持久化。
- **存储**：SQLite 会话库 + 应用数据目录下的加密记忆库。
- **手机**：桌面端运行带鉴权的局域网桥；可选的外出中继让它在跨网络时仍可达。

运行时设计（crate 分层、`SessionHub`、权限管线）见 [`astra-core/docs/ARCHITECTURE.md`](https://github.com/astra-praxis/astra-core/blob/main/docs/ARCHITECTURE.md)。

## 开发门槛

```sh
cd src && pnpm typecheck && pnpm test && pnpm build
cd ../src-tauri && cargo test --lib && cargo clippy --all-targets -- -D warnings
```

## 许可

Apache-2.0，见 [LICENSE](LICENSE)。

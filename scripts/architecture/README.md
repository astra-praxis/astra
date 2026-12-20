# Architecture Guard

 crate 分层 / 依赖方向 / 循环依赖 / 复杂度 Ratchet 的静态检查工具。
零第三方依赖（Python 3.9+），规则思路参考 [anomalyco/opencode-rune](https://github.com/anomalyco/opencode-rune) 的 arch-check。

## 检查什么

| 检查项 | 机制 | 说明 |
|---|---|---|
| 分层声明覆盖 | `[layers]` | 每个 workspace 成员必须在 rules.toml 声明分层，**新 crate 不声明即失败** |
| 依赖方向 | cargo metadata 实时依赖图 | 只能依赖更低层；同层依赖由 `allow_same_layer` 控制 |
| 循环依赖 | 迭代三色 DFS | 报告完整环路径 |
| 文件行数 | Ratchet | 存量文件「只降不升」；新文件受 `max_file_lines` 硬上限 |
| struct 字段数 | Ratchet | 同上，按 `path::StructName` 键控 |

处理 rename 依赖（如 `astra-core = { package = "astra-runtime" }`），一律按真实 package 名归一。

## 两套 profile

| 文件 | 对象 | 分层检查 |
|---|---|---|
| `rules.toml` + `baseline.json` | astra-core（20 crate + 根 astra-agent） | 8 层 |
| `rules-desktop.toml` + `baseline-desktop.json` | astra 仓库 `src-tauri`（单 crate） | 无，仅循环依赖 + ratchet |

## 用法

```sh
# astra-core（通过）
python3 scripts/architecture/check.py --workspace ~/workplace/astra-core

# src-tauri（desktop profile）
python3 scripts/architecture/check.py --workspace src-tauri \
  --rules rules-desktop.toml --baseline baseline-desktop.json

# 用当前现状重写基线（人工显式操作；基线只应下降，增长会打警告）
python3 scripts/architecture/check.py --update-baseline --workspace ~/workplace/astra-core
```

## 原则

1. 不修改现有业务代码来迎合检查——存量问题进 baseline，新增违规才拦截。
2. 基线只降不升：`--update-baseline` 时如有条目增长会明确警告。
3. 新 crate / 新文件从第一天就受硬约束，不存在缓冲期。

## CI

`.github/workflows/architecture-check.yml` 在 push(main) / PR / 手动时对 `src-tauri` 执行检查。
astra-core 仓库将本目录同步过去并按 workflow 注释加 job 即可启用。

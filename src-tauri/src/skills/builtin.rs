//! 内置通用技能（编译进二进制，首次启动落盘到应用技能库）。
//!
//! 设计原则：**内置极简、高频刚需**。这里只放跨语言、几乎每天都用的工作流，
//! 不放任何特定框架（React / Django …）的技能——那些走 `astra-find-skills`
//! 按需安装，避免拖慢技能路由、污染上下文。
//!
//! 落盘策略与 `skills::user::ensure_builtin_skills_into` 一致：技能库里没有
//! 同名技能才写入，已存在不覆盖（用户可能已自行修改）。

pub(crate) struct BuiltinSkill {
    /// 目录名 = `/调用` 名
    pub name: &'static str,
    /// SKILL.md 全文（含 frontmatter）
    pub md: &'static str,
}

pub(crate) const SKILLS: &[BuiltinSkill] = &[
    BuiltinSkill {
        name: "git-commit",
        md: GIT_COMMIT,
    },
    BuiltinSkill {
        name: "pr-review",
        md: PR_REVIEW,
    },
    BuiltinSkill {
        name: "debug-fix",
        md: DEBUG_FIX,
    },
    BuiltinSkill {
        name: "project-onboard",
        md: PROJECT_ONBOARD,
    },
    BuiltinSkill {
        name: "handoff-task",
        md: HANDOFF_TASK,
    },
];

const GIT_COMMIT: &str = r#"---
name: git-commit
description: 提交代码时使用。检查 git status 与 diff、排查误提交的密钥与大文件、按 Conventional Commits 生成提交信息并完成提交。当用户要求提交、生成 commit message、整理暂存区或拆分提交时触发。
---

# 提交代码（git-commit）

目标：一次提交只表达一件事，信息可被 `git log` 直接读懂，且绝不含敏感内容。

## 1. 先看清现状

```sh
git status --short
git diff --stat
git diff          # 未暂存
git diff --cached # 已暂存
```

- 有未暂存的改动时，判断它属于**同一件事**吗？不是就只提交相关的路径，别 `git add -A`。
- 仓库里有用户自己未提交的改动时，**不要**替用户一起提交，明确问一句或只提交本次任务涉及的文件。

## 2. 提交前必查（发现即停）

- **密钥**：`git diff --cached` 里出现 `api_key` / `token` / `secret` / `password` / `BEGIN * PRIVATE KEY` / 形如 `sk-`、`ghp_` 的长串 → 不要提交，告知用户并建议改为环境变量或 `~/.astra` 配置。
- **大文件**：单个文件 > 1MB（二进制、构建产物、`node_modules`、`.venv`、`*.zip`）→ 不入库，提醒加 `.gitignore`。
- **调试残留**：`console.log` / `dbg!` / `print("debug` / 临时注释掉的代码块 → 除非本次任务就是加日志，否则清掉。

## 3. 写提交信息（Conventional Commits）

格式：`<type>(<scope>): <一句话说明>`

- type：`feat` `fix` `refactor` `perf` `docs` `test` `chore` `build` `ci` `style`
- scope 可选，用模块/目录名（`agent`、`skills`、`ios/watch`）
- 标题 ≤ 50 字，句尾不加句号，动词开头，说明「做了什么」而不是「改了哪些文件」
- 正文（可选）说清**为什么**：约束、取舍、影响面；每行 ≤ 72 字符
- **语言跟随仓库**：`git log -20 --format=%s` 是中文就写中文，英文就写英文

示例：

```
fix(watch): 补上 sendMessage 的回执通道

iPhone 端只实现了不带 replyHandler 的 delegate，手表发送后
始终收不到回执，界面回落成「发送失败」。补上回执并复用同一
套消息处理逻辑。
```

## 4. 执行与回报

- 默认只 `git commit`，**不 push**；用户明确要求再推。
- 提交后回报：`<hash> <标题>` + 改动文件数。
- 用户要拆成多个提交时：按「逻辑单元」分，先 `git reset` 到需要的粒度，再逐个 `git add <paths>` + commit，不要用交互式 `git add -p`（终端里跑不了）。

## 边界

- 不修改 `git config`、不改写历史（`rebase -i`、`commit --amend` 仅在用户明确要求时）。
- 不删用户的分支、不打标签、不发版。
- 提交失败（hook 拒绝）时，把 hook 输出原样贴出来再修，不要 `--no-verify` 绕过。
"#;

const PR_REVIEW: &str = r#"---
name: pr-review
description: 审查代码改动时使用。对比目标分支 diff，只抓逻辑漏洞、并发安全、边界条件、未处理的错误与破坏性变更，输出分级建议；明确不看缩进、格式、命名风格这类 Formatter/Linter 该管的事。当用户要求 review、看 PR diff、找潜在 Bug 时触发。
---

# 代码审查（pr-review）

目标：只报「人看代码才会发现」的问题。风格问题交给 `fmt` / `lint`，不占篇幅。

## 1. 确定审查范围

```sh
git rev-parse --abbrev-ref HEAD
git merge-base HEAD origin/main   # 或用户指定的目标分支
git diff --stat $(git merge-base HEAD origin/main)..HEAD
```

- 范围默认是「目标分支的 merge-base 到工作区」，用户指定 PR/commit 范围就按指定来。
- 改动超过 ~800 行时，先按文件分组列出改动清单，再逐组看，别一次性糊在一起。

## 2. 只报这几类问题（按严重度分级）

**P0 会导致线上故障**
- 空指针/`unwrap`/未处理的 `Err`、数组越界、除零
- 并发：共享状态未加锁、锁顺序不一致、`await` 跨锁、死锁、竞态
- 资源泄漏：文件/连接/任务未释放、`spawn` 后无回收
- 数据破坏：迁移不可逆、删除/覆盖用户数据、事务缺失

**P1 逻辑错误或边界缺失**
- 条件写反、off-by-one、`<` 与 `<=`、时区/编码/舍入
- 空集合 / 空字符串 / 超大输入 / 超时 / 断网等边界
- 错误被吞掉（`let _ =`、`catch {}` 后继续）、失败后状态未回滚
- 破坏性行为缺少二次确认或 dry-run

**P2 可维护性（最多 3 条，挑最关键的）**
- 重复逻辑可以合并、抽象层次错位、命名误导（如 `send` 其实不发）
- 缺失关键注释说明「为什么」

## 3. 输出格式

每条按这个结构，逐条给「位置 + 问题 + 为什么 + 建议改法」：

```
[P0] src-tauri/src/agent/run.rs:348
问题：system_prompt 每轮重建但 Thread 只在首轮创建，之后改配置不生效。
影响：用户在设置里改了提示词，当前会话不会更新，容易被当成 bug 反复改。
建议：把 prompt 版本号写进 ThreadConfig，指纹变化时 unload 重建。
```

- 代码片段直接引用关键行，不要贴整段。
- 没有问题的部分明确说「未发现 P0/P1」，不要为了凑数硬挑。
- 给出整体结论：可以合并 / 修完 P0 再合并 / 需要重新设计。

## 4. 不要做的事

- 不评价缩进、引号、换行、排序、命名大小写——`cargo fmt` / `prettier` / `eslint` 的职责。
- 不建议无关重构（「顺便把这几个文件拆了」）。
- 不猜测没读到的代码：没看到调用方就说明「未确认调用方」。
- 不直接改代码，除非用户说「顺手修」。
"#;

const DEBUG_FIX: &str = r#"---
name: debug-fix
description: 排查报错时使用。用户贴出堆栈、编译失败、测试挂掉或行为异常时，强制走「定位根因 → 最小化复现 → 验证假设 → 改代码 → 跑测试确认」的闭环，禁止不看原因就改代码。当出现 error、crash、panic、fail、卡死时触发。
---

# 排查与修复（debug-fix）

铁律：**没定位到根因之前，不改业务代码。** 猜着改会引入第二个 bug，而且原来的问题还在。

## 1. 读完整错误，不要只看第一行

- 编译错误：从**第一个** error 开始（后面多是连锁反应），看清期望类型 vs 实际类型。
- 运行时堆栈：panic 行 + 往下的业务帧，跳过标准库内部帧。
- 测试失败：失败的断言值、期望值、输入数据。
- 日志/网络：状态码、请求体、响应体、耗时，别只看「失败」两个字。

信息不足时，先补证据（加日志、跑最小命令），而不是猜。

## 2. 定位根因（三选一，说清选了哪条）

1. **二分**：`git bisect`、注释掉一半、逐个禁用配置，快速缩小范围。
2. **最小复现**：抽出几十行可独立运行的用例（临时文件放 `/tmp` 或项目内 `scratch/`，用完删）。
3. **对照**：找同类实现/上一个能跑的版本，diff 出差异点。

写下你的假设，例如：「怀疑是 X 未初始化导致 Y 空指针」。**假设必须能用一次运行证伪。**

## 3. 验证假设，再动代码

- 用最小命令验证：`cargo run --example x`、`node -e`、单测、`curl`。
- 假设不成立就换一个，**不要**在未验证的假设上叠加补丁。
- 找到根因后，先说明：触发条件、影响范围、为什么现有代码没防住。

## 4. 最小化修改

- 只改根因相关的地方；顺手发现的其他问题记下来告诉用户，不动手。
- 不改公共接口签名（除非根因就在签名设计）。
- 加防护时优先在**入口校验**，而不是在每个调用点 try/catch。

## 5. 必跑验证

修完至少跑最小范围验证，并把命令和结果贴出来：

```sh
cargo check -p <crate>          # Rust 编译
cargo test -p <crate> <filter>  # 相关单测
pnpm test -- <pattern>          # 前端
pytest tests/test_x.py -k y     # Python
```

- 失败就继续修，**不要**把「看起来应该没问题」当成通过。
- 无法运行（缺依赖/缺设备）就明确说「未验证」，并给出用户可自行执行的命令。

## 6. 收尾

回报：根因一句话 → 改了哪些文件 → 验证命令与结果 → 仍存在的风险。
如果同类问题可能出现在别处，指出位置但不要顺手改。
"#;

const PROJECT_ONBOARD: &str = r#"---
name: project-onboard
description: 首次进入陌生仓库或用户要求梳理架构、生成/更新 AGENTS.md 时使用。扫描构建文件与目录树，提取真实可用的构建/测试/Lint 命令，产出一份 60 行以内的 AGENTS.md。当用户说「了解下这个项目」「生成 AGENTS.md」「梳理架构」时触发。
---

# 项目上手（project-onboard）

目标：**10 秒内让下一个会话知道这个项目怎么跑、有哪些禁区。** 产出必须短（≤60 行）且可执行。

## 1. 先扫，不要问

按顺序看这些文件，缺哪个跳过：

| 文件 | 能确定的东西 |
|---|---|
| `Cargo.toml` / `Cargo.lock` | Rust、是否 workspace、crate 划分 |
| `package.json` / `pnpm-lock.yaml` / `bun.lockb` | JS/TS、包管理器、scripts 里的真实命令 |
| `src-tauri/tauri.conf.json` | Tauri 版本与构建目录 |
| `pyproject.toml` / `requirements.txt` | Python 与测试/格式化工具 |
| `go.mod` / `pom.xml` / `build.gradle` | Go / JVM |
| `CMakeLists.txt` / `Makefile` | 原生构建入口 |
| `AGENTS.md` / `README.md` / `docs/` | 已有的约定，**优先沿用**，别自创一套 |

再 `ls` 一层目录，确认真是这些结构（例如 `crates/`、`apps/`、`src-tauri/`）。

## 2. 命令必须是真跑得起来的

- 只写**仓库里确实存在**的命令：`package.json` 的 `scripts`、`Makefile` 的 target、CI 配置里的命令行。
- 不确定就不要写。相比「写了错的命令」，宁可直接省略。
- 查 CI 是最省事的办法：`.github/workflows/*.yml` 里跑的什么，就是标准命令。

## 3. 生成 AGENTS.md

用下面的骨架，把它放在**仓库根目录**（多包仓库放实际开发入口那一层，并在根目录留一句话指向它）：

```markdown
# Project Context (AGENTS.md)

## 1. Tech Stack & Architecture
- **Core**: <一句话：语言/版本 + 框架>
- **Key Directories**:
  - `<dir>`: <职责，一句话；有硬约束就写清（如「纯抽象层，禁止平台路径」）>

## 2. Essential Commands
- **Build**: `<真实命令>`
- **Test (Fast)**: `<最小范围测试>`
- **Lint**: `<真实命令>`
- **Format**: `<真实命令>`

## 3. Coding Conventions & Boundaries
- <错误处理约定：用哪个错误库、是否允许 unwrap>
- <改完必须跑什么验证>
- <禁区：迁移文件、发版脚本、生成产物等>
```

写作要求：

- **每行都要有信息量**。禁止「代码整洁」「遵循最佳实践」这类空话。
- 目录职责写「为什么这么分层」，不是把目录名翻译一遍。
- 禁区要具体到路径或文件名。
- 总长 ≤ 60 行——它会进每次会话的上下文，越长越费 token。
- 语言跟随仓库：中文注释的仓库就写中文。

## 4. 更新而不是重写

已存在 `AGENTS.md` 时：

- 保留用户原有内容与结构，只补缺失章节、纠正过期命令。
- 修改前先说明打算改哪几段，除非用户已明确说「直接改」。
- 不确定的旧内容标 `<!-- TODO: 确认 -->`，不要删。

## 5. 顺带产出（可选，用户没要求就不做）

- 缺 `.gitignore` 条目（`node_modules`、`target/`、`.venv`、构建产物）可以提一句。
- 架构图、模块清单这类长内容写进 `docs/`，AGENTS.md 里只放一行链接。
"#;

const HANDOFF_TASK: &str = r#"---
name: handoff-task
description: 用户要离开（吃饭、出门、开会）并托付长任务时使用。先一次性给出执行计划与高风险步骤，随后在只读分析和普通编译测试阶段静默推进，只在破坏性操作或关键分叉点挂起等待远程批准，并给出一句 50 字以内的推送摘要。当用户说「我去吃个饭」「帮我跑完」「有事走了，你继续」时触发。
---

# 离座托管（handoff-task）

用户不在电脑前，手机可能随时看通知。**你的每一次挂起都是一次打扰，所以只在真正需要人决定时挂起。**

## 1. 开工前：一次性把话说清

用 5～10 行给出计划，格式固定：

```
目标：<一句话>
计划：
1. <步骤>
2. <步骤>
风险点：<哪一步可能删数据/强推/发版，需要我停下来问你>
预计验证：<最后跑什么命令确认成功>
```

计划只写一次，不要边做边刷屏式汇报。

## 2. 可以静默推进的

- 读代码、搜索、分析、生成方案
- 编辑源码、写测试
- 跑构建、跑单测、跑 lint、跑格式化
- 失败重试（同一思路最多 2 次，换思路要重新说明）

这些**不要**每次都输出长段落，一句话交代进度即可（「改完 A 模块，开始跑测试」）。

## 3. 必须停下来等的

- 删除/覆盖用户数据（迁库、`rm -rf`、清缓存目录）
- `git push --force`、改写历史、删分支、打标签、发版
- 改 CI/CD、改部署脚本、改签名与密钥
- 新增依赖或升级大版本
- 两种方案各有代价、无法从代码判断用户偏好
- 连续 2 次修复失败，需要用户补充信息

挂起时按这个模板，第一行就是推送摘要（≤50 字，手机通知栏能一眼看懂）：

```
【需要你决定】要不要删掉旧的 sessions.db？（会丢历史对话）
原因：迁移脚本要求先清空，代码里没有备份逻辑。
选项：A 先备份再删（多花 2 分钟）｜B 直接删
等你回复，其余任务已暂停。
```

- 摘要里不要出现文件全路径、堆栈、英文术语堆叠。
- 一次只问一个问题；多个问题合并成「选项 A/B」。

## 4. 结束时

- 先给结论：完成了什么、验证结果（命令 + 通过/失败）。
- 再给遗留：没做的、有风险的、需要用户回来确认的。
- 不主动 push、不主动提交，除非用户说「直接推」。

## 5. 红线

- 不因为「用户不在」就放大权限：放权级别没变，该弹确认卡的照弹。
- 不把失败包装成成功；跑不过的测试明确写「失败」，附错误首行。
- 长时间无进展时，主动挂起并说明卡在哪，而不是继续瞎试。
"#;

//! 项目探针：扫描仓库结构与构建文件，生成一份 ≤60 行、可直接执行的 AGENTS.md。
//!
//! 设计约束（对齐 project-onboard 技能）：
//! - **只写跑得起来的命令**：命令来自 `package.json` 的 scripts、cargo 的固定子命令、
//!   仓库里真实存在的 wrapper（`./mvnw`、`./gradlew`），不靠猜。
//! - **不写空话**：目录职责只描述能确认的部分；无法推断的（代码规范、禁区）
//!   留成 `<!-- TODO -->`，交给用户或 Agent 补，而不是编一句「遵循最佳实践」。
//! - **不覆盖**：默认只写不存在的 AGENTS.md，`force` 才覆盖。

use std::fs;
use std::path::{Path, PathBuf};

/// 探针结果（渲染 AGENTS.md 的全部输入）
#[derive(Debug, Default)]
pub(crate) struct Probe {
    /// 技术栈一句话（多包时按出现顺序拼接）
    pub stack: Vec<String>,
    /// 关键目录 + 职责
    pub key_dirs: Vec<(String, String)>,
    /// 命令分组：标签 → 命令
    pub commands: Vec<(String, String)>,
}

/// 扫描项目根目录；任何 IO 失败都按「没探测到」处理，不阻塞生成。
pub(crate) fn probe(root: &Path) -> Probe {
    let mut p = Probe::default();

    // ---- 技术栈 ----
    let cargo = read(root, "Cargo.toml");
    let package = read(root, "package.json");
    let pyproject = read(root, "pyproject.toml");
    let requirements = read(root, "requirements.txt");
    let go_mod = read(root, "go.mod");

    if let Some(cargo) = cargo.as_deref() {
        p.stack.push(if cargo.contains("[workspace]") {
            "Rust workspace".into()
        } else {
            "Rust".into()
        });
    }
    if root.join("src-tauri").join("tauri.conf.json").is_file() {
        p.stack.push("Tauri".into());
    }
    if let Some(json) = package.as_deref() {
        let deps = node_dependencies(json);
        let mut labels: Vec<String> = Vec::new();
        for (key, label) in [
            ("next", "Next.js"),
            ("react", "React"),
            ("vue", "Vue"),
            ("svelte", "Svelte"),
            ("solid-js", "Solid"),
            ("vite", "Vite"),
        ] {
            if let Some(version) = deps.get(key) {
                labels.push(format!("{label} {}", clean_version(version)));
            }
        }
        let runtime = if deps.contains_key("typescript") || has_tsconfig(root) {
            "TypeScript"
        } else {
            "Node.js"
        };
        let mut label = runtime.to_string();
        if !labels.is_empty() {
            label.push_str(" + ");
            label.push_str(&labels.join(" + "));
        }
        p.stack.push(label);
    }
    if pyproject.is_some() || requirements.is_some() {
        p.stack.push("Python".into());
    }
    if go_mod.is_some() {
        p.stack.push("Go".into());
    }
    if root.join("pom.xml").is_file() {
        p.stack.push("JVM (Maven)".into());
    } else if root.join("build.gradle").is_file() || root.join("build.gradle.kts").is_file() {
        p.stack.push("JVM (Gradle)".into());
    }

    // ---- 关键目录 ----
    for entry in fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if is_noise_dir(&name) || p.key_dirs.len() >= 6 {
            continue;
        }
        if let Some(desc) = dir_hint(&name) {
            p.key_dirs.push((name, desc.into()));
        }
    }

    // ---- 命令 ----
    if cargo.is_some() {
        let ws = if p.stack.iter().any(|s| s.contains("workspace")) {
            " --workspace"
        } else {
            ""
        };
        push_cmd(&mut p.commands, "Build", &format!("cargo build{ws}"));
        push_cmd(
            &mut p.commands,
            "Test (Fast)",
            &format!("cargo test{ws} --lib"),
        );
        push_cmd(
            &mut p.commands,
            "Lint",
            &format!("cargo clippy{ws} -- -D warnings"),
        );
        push_cmd(&mut p.commands, "Format", "cargo fmt --all");
    }

    if let Some(json) = package.as_deref() {
        let pm = node_package_manager(root);
        for (script, label) in [
            ("build", "Build"),
            ("test", "Test (Fast)"),
            ("lint", "Lint"),
            ("format", "Format"),
        ] {
            if has_script(json, script) {
                push_cmd(&mut p.commands, label, &format!("{pm} run {script}"));
            }
        }
    }

    if let Some(py) = pyproject.or(requirements) {
        if py.contains("pytest") {
            push_cmd(&mut p.commands, "Test (Fast)", "pytest");
        }
        if py.contains("ruff") {
            push_cmd(&mut p.commands, "Lint", "ruff check .");
            push_cmd(&mut p.commands, "Format", "ruff format .");
        }
    }

    if go_mod.is_some() {
        push_cmd(&mut p.commands, "Build", "go build ./...");
        push_cmd(&mut p.commands, "Test (Fast)", "go test ./...");
        push_cmd(&mut p.commands, "Lint", "go vet ./...");
    }

    if root.join("pom.xml").is_file() {
        let mvn = if root.join("mvnw").is_file() {
            "./mvnw"
        } else {
            "mvn"
        };
        push_cmd(&mut p.commands, "Test (Fast)", &format!("{mvn} test"));
    } else if root.join("build.gradle").is_file() || root.join("build.gradle.kts").is_file() {
        let gradle = if root.join("gradlew").is_file() {
            "./gradlew"
        } else {
            "gradle"
        };
        push_cmd(&mut p.commands, "Test (Fast)", &format!("{gradle} test"));
    }

    p
}

/// 渲染 AGENTS.md（目标 ≤60 行：每次会话都会进上下文）
pub(crate) fn render(root: &Path, p: &Probe) -> String {
    let title = root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Project".into());
    let mut out = String::new();

    out.push_str("# Project Context (AGENTS.md)\n\n");
    out.push_str(&format!(
        "<!-- 由 astra init 于 {} 扫描生成；命令与目录请按需修正 -->\n\n",
        title
    ));

    out.push_str("## 1. Tech Stack & Architecture\n");
    out.push_str(&format!(
        "- **Core**: {}\n",
        if p.stack.is_empty() {
            "<!-- TODO: 语言 / 框架 / 版本 -->".to_string()
        } else {
            p.stack.join(" / ")
        }
    ));
    if p.key_dirs.is_empty() {
        out.push_str("- **Key Directories**: <!-- TODO: 目录与职责 -->\n");
    } else {
        out.push_str("- **Key Directories**:\n");
        for (dir, desc) in &p.key_dirs {
            out.push_str(&format!("  - `{dir}`: {desc}\n"));
        }
    }

    out.push_str("\n## 2. Essential Commands\n");
    if p.commands.is_empty() {
        out.push_str("- <!-- TODO: 本项目真实的构建 / 测试 / Lint 命令 -->\n");
    } else {
        // 同一标签下可能有多条命令（如 Tauri 仓库既有 cargo build 也有 pnpm run build）
        let mut grouped: Vec<(String, Vec<String>)> = Vec::new();
        for (label, cmd) in &p.commands {
            match grouped.iter_mut().find(|(l, _)| l == label) {
                Some((_, cmds)) => cmds.push(cmd.clone()),
                None => grouped.push((label.clone(), vec![cmd.clone()])),
            }
        }
        for (label, cmds) in grouped {
            let joined = cmds
                .iter()
                .map(|c| format!("`{c}`"))
                .collect::<Vec<_>>()
                .join(" / ");
            out.push_str(&format!("- **{label}**: {joined}\n"));
        }
    }

    out.push_str("\n## 3. Coding Conventions & Boundaries\n");
    out.push_str("- <!-- TODO: 错误处理约定（错误库 / 是否允许 unwrap） -->\n");
    out.push_str("- <!-- TODO: 改完代码必须跑的验证命令 -->\n");
    out.push_str("- <!-- TODO: 禁区：迁移文件、发版脚本、生成产物等 -->\n");

    let lines = out.lines().count();
    if lines > 60 {
        // 兜底：超出预算时裁掉命令列表尾部（宁可少写也不要撑爆上下文）
        out = out.lines().take(60).collect::<Vec<_>>().join("\n");
        out.push('\n');
    }
    out
}

/// 写入 AGENTS.md；已存在且未 force 时报错（保护用户已有内容）。
pub(crate) fn write_agents_md(root: &Path, force: bool) -> Result<PathBuf, String> {
    let target = root.join("AGENTS.md");
    if target.exists() && !force {
        return Err(format!(
            "{} 已存在。确认要覆盖请加 --force（或让 Agent 按「更新而非重写」处理）",
            target.display()
        ));
    }
    let probe = probe(root);
    fs::write(&target, render(root, &probe))
        .map_err(|e| format!("写入 {} 失败: {e}", target.display()))?;
    Ok(target)
}

// ===== 内部工具 =====

fn read(root: &Path, name: &str) -> Option<String> {
    fs::read_to_string(root.join(name)).ok()
}

fn push_cmd(list: &mut Vec<(String, String)>, label: &str, cmd: &str) {
    if cmd.trim().is_empty() || list.iter().any(|(_, c)| c == cmd) {
        return;
    }
    list.push((label.to_string(), cmd.to_string()));
}

fn is_noise_dir(name: &str) -> bool {
    matches!(
        name,
        "node_modules"
            | "target"
            | "build"
            | "dist"
            | "out"
            | ".git"
            | ".venv"
            | "venv"
            | "__pycache__"
            | ".next"
            | ".turbo"
            | "DerivedData"
            | "Pods"
    ) || name.starts_with('.')
}

/// 目录名 → 职责提示；返回 None 表示无法确认，宁可不写
fn dir_hint(name: &str) -> Option<&'static str> {
    Some(match name {
        "crates" => "Rust crate 划分（按能力分层）",
        "src" => "主源码",
        "src-tauri" => "Tauri 宿主与 Rust 后端",
        "apps" => "可运行的应用（宿主/入口）",
        "packages" => "共享包",
        "relay" => "中继服务",
        "probe" => "独立探针程序",
        "docs" => "设计文档与规范",
        "tests" => "集成测试与夹具",
        "scripts" => "开发脚本",
        "ios" => "iOS 宿主",
        "android" => "Android 宿主",
        "design" => "设计稿与资源",
        _ => return None,
    })
}

fn has_tsconfig(root: &Path) -> bool {
    root.join("tsconfig.json").is_file() || root.join("tsconfig.base.json").is_file()
}

/// 从 package.json 里取 dependencies + devDependencies（名字 → 版本）
fn node_dependencies(json: &str) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return out;
    };
    for key in ["dependencies", "devDependencies", "peerDependencies"] {
        if let Some(obj) = value.get(key).and_then(|v| v.as_object()) {
            for (name, version) in obj {
                if let Some(v) = version.as_str() {
                    out.insert(name.clone(), v.to_string());
                }
            }
        }
    }
    out
}

fn has_script(json: &str, script: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(json)
        .ok()
        .and_then(|v| v.get("scripts").and_then(|s| s.get(script)).cloned())
        .is_some()
}

fn node_package_manager(root: &Path) -> &'static str {
    if root.join("pnpm-lock.yaml").is_file() {
        "pnpm"
    } else if root.join("bun.lockb").is_file() || root.join("bun.lock").is_file() {
        "bun"
    } else if root.join("yarn.lock").is_file() {
        "yarn"
    } else {
        "npm"
    }
}

/// `^18.2.0` → `18`；`~1.2.3` → `1.2`，只保留主版本信息
fn clean_version(raw: &str) -> String {
    let trimmed = raw.trim_start_matches(['^', '~', '=', '>', '<', ' ']);
    let mut parts = trimmed.split('.');
    let major = parts.next().unwrap_or("");
    let minor = parts.next().unwrap_or("");
    if minor.is_empty() || minor.contains('x') || minor.contains('*') {
        major.to_string()
    } else {
        format!("{major}.{minor}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("astra-onboard-{label}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detects_rust_and_node_stack() {
        let root = temp_root("detect");
        fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        fs::write(
            root.join("package.json"),
            r#"{"scripts":{"build":"vite build","test":"vitest"},
                "devDependencies":{"typescript":"^5.4.0","react":"^18.2.0"}}"#,
        )
        .unwrap();
        fs::write(root.join("pnpm-lock.yaml"), "").unwrap();
        fs::create_dir_all(root.join("crates")).unwrap();
        fs::create_dir_all(root.join("node_modules")).unwrap();

        let p = probe(&root);
        let stack = p.stack.join(" / ");
        assert!(stack.contains("Rust workspace"), "{stack}");
        assert!(stack.contains("React 18.2"), "{stack}");
        assert!(stack.contains("TypeScript"), "{stack}");
        // 噪声目录不进关键目录
        assert!(p.key_dirs.iter().all(|(d, _)| d != "node_modules"));
        assert!(p.key_dirs.iter().any(|(d, _)| d == "crates"));
        // 命令来自真实 script 与固定子命令
        let cmds: Vec<&str> = p.commands.iter().map(|(_, c)| c.as_str()).collect();
        assert!(cmds.contains(&"cargo build --workspace"));
        assert!(cmds.contains(&"pnpm run build"));
        assert!(cmds.contains(&"pnpm run test"));
    }

    #[test]
    fn render_stays_within_budget_and_has_sections() {
        let root = temp_root("render");
        fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        for dir in ["crates", "src", "docs", "relay", "probe", "tests"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let p = probe(&root);
        let md = render(&root, &p);
        assert!(md.starts_with("# Project Context (AGENTS.md)"));
        assert!(md.contains("## 2. Essential Commands"));
        assert!(md.contains("cargo clippy"));
        assert!(md.lines().count() <= 60, "{} lines", md.lines().count());
    }

    #[test]
    fn write_refuses_existing_without_force() {
        let root = temp_root("write");
        fs::write(root.join("AGENTS.md"), "user-owned").unwrap();
        assert!(write_agents_md(&root, false).is_err());
        assert_eq!(
            fs::read_to_string(root.join("AGENTS.md")).unwrap(),
            "user-owned"
        );
        write_agents_md(&root, true).unwrap();
        assert!(fs::read_to_string(root.join("AGENTS.md"))
            .unwrap()
            .contains("Project Context"));
    }

    #[test]
    fn unknown_dirs_are_not_described() {
        let root = temp_root("unknown");
        fs::create_dir_all(root.join("thesis")).unwrap();
        let p = probe(&root);
        assert!(p.key_dirs.is_empty());
    }
}

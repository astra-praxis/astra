use serde::Serialize;
use std::fs;
use std::path::Path;

// ===== 类型定义（保持原有）=====

#[derive(Debug, Serialize, Clone)]
pub(crate) struct SubProject {
    name: String,
    path: String,
}

/// 目录浏览条目（项目文件浏览器用）
#[derive(Debug, Serialize)]
pub(crate) struct DirEntryInfo {
    name: String,
    path: String,
    is_dir: bool,
}

#[derive(Debug, Serialize)]
pub(crate) struct ProjectCard {
    name: String,
    path: String,
    has_readme: bool,
    sub_projects: Vec<SubProject>,
}

// ===== 命令：列出目录一级条目（项目文件浏览器） =====

/// 列出目录下的一级条目：目录在前、按名称排序；跳过隐藏项；上限 2000 条。
#[tauri::command]
pub(crate) async fn list_dir_entries(path: String) -> Result<Vec<DirEntryInfo>, String> {
    tokio::task::spawn_blocking(move || {
        let dir = Path::new(&path);
        let entries = fs::read_dir(dir).map_err(|e| format!("读取目录失败: {e}"))?;
        let mut out: Vec<DirEntryInfo> = Vec::new();
        for entry in entries.flatten() {
            if out.len() >= 2000 {
                break;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let entry_path = entry.path();
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            out.push(DirEntryInfo {
                name,
                path: entry_path.to_string_lossy().to_string(),
                is_dir,
            });
        }
        out.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(out)
    })
    .await
    .map_err(|e| format!("任务执行失败: {e}"))?
}

#[tauri::command]
pub(crate) async fn scan_workspace(path: String) -> Result<Vec<ProjectCard>, String> {
    tokio::task::spawn_blocking(move || {
        let dir = Path::new(&path);

        if !dir.is_dir() {
            app_log!(
                error,
                "workspace",
                "scan_workspace: not a directory: {}",
                path
            );
            return Err(format!("路径不是有效的目录: {}", path));
        }

        let entries = match fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) => {
                app_log!(
                    error,
                    "workspace",
                    "scan_workspace: read_dir failed {}: {}",
                    path,
                    e
                );
                return Err(format!("读取目录失败: {}", e));
            }
        };

        let mut projects = Vec::new();

        for entry in entries {
            let entry = entry.map_err(|e| format!("读取条目失败: {}", e))?;
            let entry_path = entry.path();

            if !entry_path.is_dir() {
                continue;
            }

            // 跳过隐藏目录（以 . 开头）
            let folder_name = entry_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();

            if folder_name.starts_with('.') {
                continue;
            }

            // 检查 README.md（只读扫描绝不静默写盘；无 README 时直接使用文件夹名）
            let readme_path = entry_path.join("README.md");
            let has_readme = readme_path.exists();

            let project_name = if has_readme {
                match fs::read_to_string(&readme_path) {
                    Ok(content) => content
                        .lines()
                        .next()
                        .unwrap_or(&folder_name)
                        .trim()
                        .trim_start_matches("# ")
                        .trim()
                        .to_string(),
                    Err(_) => folder_name.clone(),
                }
            } else {
                folder_name.clone()
            };

            projects.push(ProjectCard {
                name: project_name,
                path: entry_path.to_string_lossy().to_string(),
                has_readme,
                sub_projects: scan_sub_projects(&entry_path),
            });
        }

        projects.sort_by_key(|a| a.name.to_lowercase());
        app_log!(
            info,
            "workspace",
            "scan_workspace ok: {} projects ({})",
            projects.len(),
            path
        );
        Ok(projects)
    })
    .await
    .map_err(|e| {
        app_log!(
            error,
            "workspace",
            "scan_workspace: task join failed: {}",
            e
        );
        format!("扫描工作空间失败: {}", e)
    })?
}

// ===== 命令：列出项目内文件（@ 文件引用候选） =====

/// 递归列出项目内文件的相对路径（`/` 分隔），供输入框 @ 引用弹层搜索。
#[tauri::command]
pub(crate) async fn list_project_files(path: String) -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(move || {
        let root = Path::new(&path);
        if !root.is_dir() {
            app_log!(
                error,
                "workspace",
                "list_project_files: not a directory: {}",
                path
            );
            return Err(format!("路径不是有效的目录: {}", path));
        }
        Ok(collect_project_files(root))
    })
    .await
    .map_err(|e| format!("扫描项目文件失败: {}", e))?
}

/// 读取项目内单个文本文件的预览内容（手机端文件浏览用，手机发起）。
/// 路径安全：目标必须在 project_root 内（canonicalize 前缀校验），文本上限 256 KB，
/// 超出截断并标注；二进制/非 UTF-8 文件明确报错不猜编码
#[tauri::command]
pub(crate) async fn agent_read_project_file(
    project_root: String,
    path: String,
) -> Result<String, String> {
    tokio::task::spawn_blocking(move || {
        let root = Path::new(&project_root);
        if !root.is_dir() {
            return Err(format!("路径不是有效的目录: {}", project_root));
        }
        // 手机端只传相对路径；拒绝绝对路径与越界（.. 逃逸在 canonicalize 后拦截）
        if Path::new(&path).is_absolute() {
            return Err("只允许项目内的相对路径".into());
        }
        let target = root.join(&path);
        let root_canon = root
            .canonicalize()
            .map_err(|e| format!("项目目录不可访问: {e}"))?;
        let target_canon = target
            .canonicalize()
            .map_err(|_| format!("文件不存在或不可访问: {}", path))?;
        if !target_canon.starts_with(&root_canon) {
            return Err("路径越出项目目录，已拒绝".into());
        }
        if !target_canon.is_file() {
            return Err(format!("不是文件: {}", path));
        }
        use std::io::Read;
        const MAX_READ: usize = 256 * 1024;
        let total_size = std::fs::metadata(&target_canon)
            .map(|m| m.len())
            .map_err(|e| format!("读取文件信息失败: {e}"))?;
        let file = std::fs::File::open(&target_canon).map_err(|e| format!("读取失败: {e}"))?;
        // 限长读取（MAX_READ + 1 字节即可判断是否截断），防止超大文件直接读进内存导致 OOM
        let mut bytes = Vec::with_capacity((total_size as usize).min(MAX_READ + 1));
        file.take((MAX_READ + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("读取失败: {e}"))?;
        let truncated = bytes.len() > MAX_READ;
        if truncated {
            bytes.truncate(MAX_READ);
        }
        // 剥 UTF-8 BOM 再转文本
        let body = bytes
            .strip_prefix([0xEF, 0xBB, 0xBF].as_slice())
            .unwrap_or(&bytes);
        // 含 NUL 字节大概率为二进制文件，直接拒绝
        if body.contains(&0) {
            return Err(format!("二进制/非 UTF-8 文件，手机端不支持预览: {}", path));
        }
        if truncated {
            // 截断点可能落在多字节 UTF-8 字符中间：按有效前缀切齐，避免误判为二进制
            let valid_len = match std::str::from_utf8(body) {
                Ok(_) => body.len(),
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                Err(_) => {
                    return Err(format!("二进制/非 UTF-8 文件，手机端不支持预览: {}", path));
                }
            };
            let cut = &body[..valid_len];
            let text = std::str::from_utf8(cut)
                .map_err(|_| format!("二进制/非 UTF-8 文件，手机端不支持预览: {}", path))?;
            Ok(format!(
                "{}\n\n…（已截断，全文 {} KB，用 Agent 的 read_file 查看完整内容）",
                text,
                total_size / 1024
            ))
        } else {
            String::from_utf8(body.to_vec())
                .map_err(|_| format!("二进制/非 UTF-8 文件，手机端不支持预览: {}", path))
        }
    })
    .await
    .map_err(|e| format!("读取项目文件失败: {}", e))?
}

/// 递归收集项目内文件的相对路径，独立成函数便于单测。
/// 跳过隐藏目录与常见构建产物目录，限制深度与数量，避免超大项目拖慢弹层。
pub(crate) fn collect_project_files(root: &Path) -> Vec<String> {
    const MAX_DEPTH: u32 = 8;
    const MAX_FILES: usize = 2000;
    // 这些目录几乎不会是 @ 引用的目标，跳过既省时间也避免候选被噪音塞满
    const SKIP_DIRS: &[&str] = &[
        "node_modules",
        ".git",
        "dist",
        "build",
        "target",
        ".next",
        ".nuxt",
        "__pycache__",
        ".venv",
        "venv",
        "vendor",
        "coverage",
        ".idea",
        ".vscode",
        ".cache",
        "out",
        ".output",
        "bin",
        "obj",
    ];

    fn walk(dir: &Path, rel: &str, depth: u32, out: &mut Vec<String>) {
        if depth >= MAX_DEPTH || out.len() >= MAX_FILES {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut items: Vec<_> = entries.flatten().collect();
        items.sort_by_key(|e| e.file_name());
        for entry in items {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().to_string();
            let child_rel = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if file_type.is_dir() {
                if name.starts_with('.') || SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                walk(&entry.path(), &child_rel, depth + 1, out);
            } else if file_type.is_file() && !name.starts_with('.') {
                if out.len() >= MAX_FILES {
                    return;
                }
                out.push(child_rel);
            }
        }
    }

    let mut files = Vec::new();
    walk(root, "", 0, &mut files);
    files
}

// ===== 扫描项目子目录 =====

pub(crate) fn scan_sub_projects(project_dir: &Path) -> Vec<SubProject> {
    let mut subs = Vec::new();

    let entries = match fs::read_dir(project_dir) {
        Ok(e) => e,
        Err(_) => return subs,
    };

    for entry in entries.flatten() {
        let entry_path = entry.path();

        if !entry_path.is_dir() {
            continue;
        }

        let folder_name = match entry_path.file_name() {
            Some(n) => n.to_string_lossy().to_string(),
            None => continue,
        };

        if folder_name.starts_with('.') || folder_name == "node_modules" {
            continue;
        }

        subs.push(SubProject {
            name: folder_name,
            path: entry_path.to_string_lossy().to_string(),
        });
    }

    subs.sort_by_key(|a| a.name.to_lowercase());
    subs
}

// ===== 命令：创建新项目 =====

#[tauri::command]
pub(crate) fn create_project(
    workspace_path: String,
    folder_name: String,
    project_name: String,
) -> Result<ProjectCard, String> {
    // 验证文件夹名称
    if folder_name.trim().is_empty() {
        return Err("文件夹名称不能为空".to_string());
    }

    let folder_name = folder_name.trim();

    // 不允许以 . 开头（隐藏目录）
    if folder_name.starts_with('.') {
        return Err("文件夹名称不能以 . 开头".to_string());
    }

    // 不允许包含路径分隔符
    if folder_name.contains('/') || folder_name.contains('\\') {
        return Err("文件夹名称不能包含路径分隔符".to_string());
    }

    let project_dir = Path::new(&workspace_path).join(folder_name);

    // 检查目录是否已存在
    if project_dir.exists() {
        app_log!(
            warn,
            "workspace",
            "create_project: dir exists: {}",
            project_dir.display()
        );
        return Err(format!("文件夹 '{}' 已存在", folder_name));
    }

    // 创建目录
    if let Err(e) = fs::create_dir_all(&project_dir) {
        app_log!(
            error,
            "workspace",
            "create_project: mkdir failed {}: {}",
            project_dir.display(),
            e
        );
        return Err(format!("创建目录失败: {}", e));
    }

    let project_name = if project_name.trim().is_empty() {
        folder_name.to_string()
    } else {
        project_name.trim().to_string()
    };

    // 写入 README.md
    let readme_content = format!("# {}\n\nThis is the {} project.", project_name, folder_name);
    let readme_path = project_dir.join("README.md");
    if let Err(e) = fs::write(&readme_path, &readme_content) {
        app_log!(
            error,
            "workspace",
            "create_project: write README failed: {}",
            e
        );
        return Err(format!("创建 README.md 失败: {}", e));
    }
    app_log!(
        info,
        "workspace",
        "create_project ok: {}",
        project_dir.display()
    );

    Ok(ProjectCard {
        name: project_name,
        path: project_dir.to_string_lossy().to_string(),
        has_readme: true,
        sub_projects: scan_sub_projects(&project_dir),
    })
}

/// 拖拽附件导入用的文件元信息：路径/文件名/字节大小/是否目录。
/// 不存在或不可访问时返回 Err，由前端静默过滤
#[derive(Debug, Serialize)]
pub(crate) struct FileMeta {
    path: String,
    name: String,
    size: u64,
    is_dir: bool,
}

/// 查询单个路径的文件元信息（Agent 对话框拖拽文件导入）
#[tauri::command]
pub(crate) fn file_meta(path: String) -> Result<FileMeta, String> {
    let meta = fs::metadata(&path).map_err(|e| format!("读取文件信息失败: {}", e))?;
    Ok(FileMeta {
        name: Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone()),
        size: meta.len(),
        is_dir: meta.is_dir(),
        path,
    })
}
// ===== 测试 =====

#[cfg(test)]
mod lib_tests {
    use super::*;

    /// 在临时目录里搭一棵小项目树，验证 collect_project_files 的收集/过滤规则
    #[test]
    fn collect_project_files_skips_hidden_and_junk_dirs() {
        let root = std::env::temp_dir().join("astra-lib-collect-files");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src/components")).unwrap();
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::create_dir_all(root.join("dist")).unwrap();

        fs::write(root.join("README.md"), "# demo").unwrap();
        fs::write(root.join(".env"), "K=V").unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        fs::write(root.join("src/components/Button.tsx"), "x").unwrap();
        fs::write(root.join("node_modules/pkg/index.js"), "x").unwrap();
        fs::write(root.join(".git/config"), "x").unwrap();
        fs::write(root.join("dist/index.html"), "x").unwrap();

        let files = collect_project_files(&root);

        // 只收普通文件，跳过隐藏文件与 node_modules/.git/dist
        assert_eq!(
            files,
            vec![
                "README.md".to_string(),
                "src/components/Button.tsx".to_string(),
                "src/main.rs".to_string(),
            ]
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// 非目录路径报错（命令层校验）
    #[test]
    fn collect_project_files_nested_dirs_use_slash() {
        let root = std::env::temp_dir().join("astra-lib-collect-nested");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("a/b/c")).unwrap();
        fs::write(root.join("a/b/c/deep.txt"), "x").unwrap();

        let files = collect_project_files(&root);
        assert_eq!(files, vec!["a/b/c/deep.txt".to_string()]);

        let _ = fs::remove_dir_all(&root);
    }
}

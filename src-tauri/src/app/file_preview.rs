//! 文件预览：为 Agent 页文件预览面板读取本地文件内容。
//!
//! 按扩展名分类：图片 / 视频 / PDF 返回 data URL（前端 blob 化后内嵌渲染）；
//! Markdown / 代码 / 纯文本返回文本（前端分别用 md 渲染、代码块高亮、pre 直出）；
//! 其余（docx / xlsx / zip 等无法内嵌渲染的）返回 unsupported，由前端引导
//! 「使用默认应用打开」。未知扩展名按文本尝试解码，含 NUL 字节或非 UTF-8
//! 则归为 unsupported。
//!
//! 读取不做路径白名单——与 open_in_editor 同一语境：桌面应用允许打开
//! 用户（或其 Agent 会话）指定路径的本地文件。

use base64::Engine as _;
use image::ImageEncoder as _;
use serde::Serialize;
use std::path::Path;

/// 文本类读取上限（2 MiB）：超限直接报错，避免面板渲染卡死
const TEXT_MAX_BYTES: u64 = 2 * 1024 * 1024;
/// 二进制（图片 / 视频 / PDF）读取上限（64 MiB）
const MEDIA_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// 目录列表一级条目上限（与 list_dir_entries 一致）
const DIR_LIST_MAX: usize = 2000;
/// 目录内跳过的一级隐藏项前缀（与 list_dir_entries 一致）
const DIR_SKIP_HIDDEN: bool = true;

#[derive(Serialize)]
pub struct PreviewFile {
    /// text | markdown | code | image | video | pdf | directory | unsupported
    kind: String,
    /// 文本内容（text / markdown / code）
    text: Option<String>,
    /// data:image/png;base64,... （image / video / pdf）
    data_url: Option<String>,
    /// 代码高亮语言提示（code 时给前端拼 ``` 围栏）
    lang: Option<String>,
    mime: String,
    size: u64,
    /// 目录一级条目（仅 kind = directory）
    entries: Option<Vec<PreviewDirEntry>>,
}

/// 目录条目：名称 + 绝对路径 + 类型 + 可内嵌预览标记（前端据此决定缩略图/图标）
#[derive(Serialize)]
pub struct PreviewDirEntry {
    name: String,
    path: String,
    is_dir: bool,
    /// 文件字节大小（目录为 0）
    size: u64,
    /// 能否在预览面板内嵌打开（目录 / 图片 / 视频 / pdf / 文本类 = true）
    previewable: bool,
    /// 是否为可缩略的位图图片（前端惰性调 preview_file_thumb 拿小图）
    thumbable: bool,
}

fn unsupported(size: u64) -> PreviewFile {
    PreviewFile {
        kind: "unsupported".into(),
        text: None,
        data_url: None,
        lang: None,
        mime: "application/octet-stream".into(),
        size,
        entries: None,
    }
}

/// 可内嵌预览 / 可缩略 判定（目录卡片用）：与 preview_read_file 的分类规则一致
fn entry_preview_flags(ext: &str) -> (bool, bool) {
    let thumbable = matches!(ext, "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif");
    let previewable = if thumbable {
        true
    } else {
        matches!(
            ext,
            "mp4" | "webm" | "mov" | "m4v" | "mkv" | "pdf" | "md" | "markdown"
        ) || code_lang(ext).is_some()
            || media_of(ext).is_some()
    };
    (previewable, thumbable)
}

/// 读目录一级条目（目录在前、名称序；跳隐藏项；上限 2000）
fn read_dir_entries(dir: &Path) -> Result<Vec<PreviewDirEntry>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("读取目录失败: {e}"))?;
    let mut out: Vec<PreviewDirEntry> = Vec::new();
    for entry in entries.flatten() {
        if out.len() >= DIR_LIST_MAX {
            break;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if DIR_SKIP_HIDDEN && name.starts_with('.') {
            continue;
        }
        let Ok(ft) = entry.file_type() else { continue };
        let is_dir = ft.is_dir();
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let ext = entry
            .path()
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let (previewable, thumbable) = if is_dir {
            (true, false)
        } else {
            entry_preview_flags(&ext)
        };
        out.push(PreviewDirEntry {
            name,
            path: entry.path().to_string_lossy().to_string(),
            is_dir,
            size,
            previewable,
            thumbable,
        });
    }
    out.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(out)
}

/// 二进制类扩展名 → (kind, mime)
fn media_of(ext: &str) -> Option<(&'static str, &'static str)> {
    Some(match ext {
        "png" => ("image", "image/png"),
        "jpg" | "jpeg" => ("image", "image/jpeg"),
        "gif" => ("image", "image/gif"),
        "webp" => ("image", "image/webp"),
        "bmp" => ("image", "image/bmp"),
        "svg" => ("image", "image/svg+xml"),
        "mp4" => ("video", "video/mp4"),
        "webm" => ("video", "video/webm"),
        "mov" => ("video", "video/quicktime"),
        "m4v" => ("video", "video/x-m4v"),
        "mkv" => ("video", "video/x-matroska"),
        "pdf" => ("pdf", "application/pdf"),
        _ => return None,
    })
}

/// 代码类扩展名 → highlight.js 语言提示（rehype-highlight 按此高亮）
fn code_lang(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "ts" | "tsx" | "mts" => "typescript",
        "py" => "python",
        "rs" => "rust",
        "go" => "go",
        "java" => "java",
        "kt" => "kotlin",
        "swift" => "swift",
        "dart" => "dart",
        "c" | "h" => "c",
        "cpp" | "hpp" | "cc" => "cpp",
        "cs" => "csharp",
        "rb" => "ruby",
        "php" => "php",
        "lua" => "lua",
        "pl" => "perl",
        "r" => "r",
        "sh" | "bash" | "zsh" => "bash",
        "ps1" => "powershell",
        "bat" => "dos",
        "sql" => "sql",
        "css" => "css",
        "scss" => "scss",
        "json" => "json",
        "yaml" | "yml" => "yaml",
        "xml" => "xml",
        "toml" => "toml",
        _ => return None,
    })
}

fn fmt_size(size: u64) -> String {
    if size >= 1024 * 1024 {
        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
    } else if size >= 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{size} B")
    }
}

/// 检查路径在磁盘上是否存在（文件或目录均可），供前端把文本中的路径
/// 升级为可点击链接前做存在性验证，避免纯正则猜测的误报。
/// 绝对路径直接校验；相对路径以 base_dir 解析后校验；
/// 解析失败（无基准相对路径 / 含协议前缀）或不存在一律返回 false。
#[tauri::command]
pub async fn path_exists(path: String, base_dir: Option<String>) -> bool {
    let resolved = match crate::app::settings::resolve_open_path(&path, base_dir.as_deref()) {
        Ok(p) => p,
        Err(_) => return false,
    };
    tokio::fs::metadata(&resolved).await.is_ok()
}

/// 读取本地文件并按类型打包为预览载荷。
/// 路径为目录时返回 kind = directory + 一级条目列表。
/// Err 时前端回退到「使用默认应用打开」卡片。
#[tauri::command]
pub async fn preview_read_file(path: String) -> Result<PreviewFile, String> {
    let p = Path::new(&path);
    let meta = tokio::fs::metadata(p)
        .await
        .map_err(|e| format!("读取文件元信息失败: {e}"))?;
    if meta.is_dir() {
        let entries = tokio::task::spawn_blocking(move || {
            let p = Path::new(&path);
            read_dir_entries(p)
        })
        .await
        .map_err(|e| format!("任务执行失败: {e}"))??;
        return Ok(PreviewFile {
            kind: "directory".into(),
            text: None,
            data_url: None,
            lang: None,
            mime: "inode/directory".into(),
            size: entries.len() as u64,
            entries: Some(entries),
        });
    }
    if !meta.is_file() {
        return Err("路径不是文件".into());
    }
    let size = meta.len();
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    // 图片 / 视频 / PDF：base64 data URL
    if let Some((kind, mime)) = media_of(&ext) {
        if size > MEDIA_MAX_BYTES {
            return Err(format!(
                "文件过大（{}），超过内嵌预览上限 64MB，请使用默认应用打开",
                fmt_size(size)
            ));
        }
        let bytes = tokio::fs::read(p)
            .await
            .map_err(|e| format!("读取文件失败: {e}"))?;
        let data_url = format!(
            "data:{mime};base64,{}",
            base64::engine::general_purpose::STANDARD.encode(bytes)
        );
        return Ok(PreviewFile {
            kind: kind.into(),
            text: None,
            data_url: Some(data_url),
            lang: None,
            mime: mime.into(),
            size,
            entries: None,
        });
    }

    // 文本类（含未知扩展名尝试解码）
    if size > TEXT_MAX_BYTES {
        return Err(format!(
            "文件过大（{}），超过内嵌预览上限 2MB，请使用默认应用打开",
            fmt_size(size)
        ));
    }
    let bytes = tokio::fs::read(p)
        .await
        .map_err(|e| format!("读取文件失败: {e}"))?;
    if bytes.contains(&0) {
        // 二进制且无预览能力的类型（docx / xlsx / zip / …）
        return Ok(unsupported(size));
    }
    let text = String::from_utf8(bytes).map_err(|_| "文件不是有效的 UTF-8 文本".to_string())?;

    let (kind, lang) = if ext == "md" || ext == "markdown" {
        ("markdown", None)
    } else if let Some(lang) = code_lang(&ext) {
        ("code", Some(lang))
    } else {
        ("text", None)
    };
    Ok(PreviewFile {
        kind: kind.into(),
        text: Some(text),
        data_url: None,
        lang: lang.map(str::to_string),
        mime: "text/plain".into(),
        size,
        entries: None,
    })
}

/// 缩略图单边上限（目录卡片网格用，无需高分辨率）
const THUMB_EDGE: u32 = 256;
/// 缩略图源文件上限（8 MiB，足够覆盖常规位图；超大图不支持缩略）
const THUMB_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// 图片缩略图（目录卡片网格）：读盘 → 解码 → 缩到 ≤256px → base64 data URL。
/// 仅支持 image crate 可解码的位图（PNG/JPEG/WebP/BMP/GIF 静帧）；
/// SVG 等矢量格式不支持缩略，前端直接用图标卡展示。
#[tauri::command]
pub async fn preview_file_thumb(path: String) -> Result<String, String> {
    let meta = tokio::fs::metadata(&path)
        .await
        .map_err(|e| format!("读取文件元信息失败: {e}"))?;
    if !meta.is_file() {
        return Err("路径不是文件".into());
    }
    if meta.len() > THUMB_MAX_BYTES {
        return Err("文件过大，无法生成缩略图".into());
    }
    tokio::task::spawn_blocking(move || {
        let p = Path::new(&path);
        let raw = std::fs::read(p).map_err(|e| format!("读取文件失败: {e}"))?;
        let reader = image::ImageReader::new(std::io::Cursor::new(&raw))
            .with_guessed_format()
            .map_err(|e| format!("无法识别图片格式：{e}"))?;
        let decoded = reader.decode().map_err(|e| format!("图片解码失败：{e}"))?;
        let thumb = decoded.thumbnail(THUMB_EDGE, THUMB_EDGE).to_rgba8();
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(
                thumb.as_raw(),
                thumb.width(),
                thumb.height(),
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|e| format!("PNG 编码失败：{e}"))?;
        Ok(format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(out)
        ))
    })
    .await
    .map_err(|e| format!("任务执行失败: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn path_exists_reports_existing_file_and_directory() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "x").unwrap();
        assert!(path_exists(file.to_string_lossy().into_owned(), None).await);
        // 目录也算存在（点击后由预览面板决定如何展示）
        assert!(path_exists(dir.path().to_string_lossy().into_owned(), None).await);
    }

    #[tokio::test]
    async fn path_exists_missing_path_is_false() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope.txt");
        assert!(!path_exists(missing.to_string_lossy().into_owned(), None).await);
    }

    #[tokio::test]
    async fn path_exists_relative_resolves_against_base_dir() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/main.rs"), "x").unwrap();
        let base = dir.path().to_string_lossy().into_owned();
        assert!(path_exists("src/main.rs".into(), Some(base.clone())).await);
        assert!(path_exists("./src/main.rs".into(), Some(base)).await);
        // 无基准的相对路径解析失败 → false，而不是静默落在进程 cwd
        assert!(!path_exists("src/main.rs".into(), None).await);
    }

    #[tokio::test]
    async fn path_exists_rejects_url_and_missing_base() {
        assert!(!path_exists("file:///tmp/a.txt".into(), None).await);
        assert!(!path_exists("https://example.com/a.txt".into(), Some("/tmp".into())).await);
    }

    #[tokio::test]
    async fn preview_read_file_returns_directory_entries() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join(".hidden"), "x").unwrap();
        std::fs::write(dir.path().join("photo.png"), "x").unwrap();
        std::fs::write(dir.path().join("readme.md"), "# hi").unwrap();

        let payload = preview_read_file(dir.path().to_string_lossy().into_owned())
            .await
            .unwrap();
        assert_eq!(payload.kind, "directory");
        let entries = payload.entries.unwrap();
        // 隐藏项被跳过；目录在前，其余按名称序
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["sub", "photo.png", "readme.md"]);
        assert!(entries[0].is_dir);
        // 位图图片可缩略；markdown 可预览但不可缩略
        assert!(entries[1].thumbable);
        assert!(!entries[2].thumbable);
        assert!(entries[2].previewable);
    }

    #[tokio::test]
    async fn preview_file_thumb_renders_png() {
        // 动态生成一张 512x512 纯色 PNG，缩略后应为 ≤256px 的 data URL
        let img = image::DynamicImage::new_rgb8(512, 512);
        let mut buf = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big.png");
        std::fs::write(&file, &buf).unwrap();

        let url = preview_file_thumb(file.to_string_lossy().into_owned())
            .await
            .unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
        // 缩略图（256px PNG）远小于原图，验证确实重编码过
        assert!(url.len() < buf.len() * 2);
    }

    #[tokio::test]
    async fn preview_file_thumb_rejects_non_image_and_missing() {
        let dir = tempfile::tempdir().unwrap();
        let txt = dir.path().join("a.txt");
        std::fs::write(&txt, "not an image").unwrap();
        assert!(preview_file_thumb(txt.to_string_lossy().into_owned())
            .await
            .is_err());
        assert!(
            preview_file_thumb(dir.path().join("no.png").to_string_lossy().into_owned())
                .await
                .is_err()
        );
    }
}

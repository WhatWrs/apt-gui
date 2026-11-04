//! 程序图标解析（FR-UXF-05）。
//!
//! 数据来源全部是**本机已安装包**：
//! `dpkg-query -L` → `*.desktop` → `Icon=` → 系统图标主题。
//!
//! # 安全边界
//! - `.desktop` 与图标文件内容都视为不可信输入。
//! - 图标路径必须 canonicalize 后落在允许根目录内（防符号链接逃逸）。
//! - 扩展名白名单 + 单文件大小上限，避免把任意文件读成 base64。
//! - 只读、零提权；命令一律 `Command::arg` 数组。

use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

/// 图标文件大小上限（1 MiB）。超过则不读。
///
/// 高清 PNG（512/1024）常见 400~700 KiB，512 KiB 会误伤
/// ghost-downloader 这类单尺寸大图。前端另有 48 MB 总预算兜底。
const MAX_ICON_BYTES: u64 = 1024 * 1024;
/// `.desktop` 文件大小上限（128 KiB）。
const MAX_DESKTOP_BYTES: u64 = 128 * 1024;
/// 单包最多检查的 `.desktop` 文件数。
const MAX_DESKTOPS: usize = 8;

const PIXMAP_ROOTS: &[&str] = &["/usr/share/pixmaps", "/usr/local/share/pixmaps"];
const THEME_ROOTS: &[&str] = &["/usr/share/icons", "/usr/local/share/icons"];

/// `.ico` 在 WebKitGTK 下通常可渲染；失败时前端 `onError` 会回退通用图标。
const ICON_EXTS: &[&str] = &["png", "svg", "jpg", "jpeg", "ico", "xpm"];

/// 尺寸目录的查找顺序。先取适合 20px 行高的小图，再逐级回退。
///
/// 同时列出 `64x64` 与 `64` 两种命名：freedesktop 主题用前者，
/// KDE Breeze 用后者。`@2` 是高 DPI 变体，放在同尺寸之后。
const ICON_SIZE_DIRS: &[&str] = &[
    "64x64",
    "48x48",
    "32x32",
    "24x24",
    "22x22",
    "16x16",
    "96x96",
    "72x72",
    "128x128",
    "256x256",
    "256x256@2",
    "384x384",
    "512x512",
    "512x512@2",
    "1024x1024",
    "scalable",
    "64",
    "48",
    "32",
    "24",
    "22",
    "16",
    "96",
    "72",
    "128",
    "256",
    "384",
    "512",
];

/// 主题内的上下文目录。桌面程序图标通常在 `apps`，KDE 的
/// “系统设置”类条目则散落在 `places` / `categories` / `actions` / `status`。
const ICON_CONTEXTS: &[&str] = &[
    "apps",
    "places",
    "categories",
    "devices",
    "actions",
    "preferences",
    "status",
    "mimetypes",
    "emblems",
];

/// 解析包的程序图标，返回 `data:image/...;base64,...`。
///
/// 未安装、无 `.desktop`、`Icon=` 无法解析、文件不合法 → `None`。
pub fn package_icon(package: &str, arch: &str) -> Option<String> {
    let files = package_files(package, arch);
    let mut candidates: Vec<(bool, bool, PathBuf)> = files
        .desktops
        .into_iter()
        .filter_map(|path| {
            let content = read_limited(&path, MAX_DESKTOP_BYTES)?;
            let (icon, hidden) = parse_desktop_icon(&content)?;
            if icon.trim().is_empty() {
                return None;
            }
            let stem = path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            // 排序键：可见条目优先；文件名与包名相同优先
            Some((hidden, stem != package, path))
        })
        .collect();
    candidates.sort_by_key(|(hidden, mismatch, path)| (*hidden, *mismatch, path.clone()));

    for (_, _, path) in candidates.into_iter().take(MAX_DESKTOPS) {
        let Some(content) = read_limited(&path, MAX_DESKTOP_BYTES) else {
            continue;
        };
        let Some((icon, _)) = parse_desktop_icon(&content) else {
            continue;
        };
        let Some(file) = resolve_icon(&icon, PIXMAP_ROOTS, THEME_ROOTS, &files.owned) else {
            continue;
        };
        if let Some(url) = load_icon(&file, PIXMAP_ROOTS, THEME_ROOTS, &files.owned) {
            return Some(url);
        }
    }
    None
}

/// 一个包的文件清单：`.desktop` 与全部已登记路径。
struct PackageFiles {
    desktops: Vec<PathBuf>,
    /// `dpkg-query -L` 的完整输出，用于放行包自带的 `/opt/...` 图标。
    owned: Vec<PathBuf>,
}

/// 读取包的文件清单（按 dpkg 输出顺序）。
///
/// 只调用一次 `dpkg-query`：`.desktop` 和图标归属校验共用同一份结果，
/// 避免每个候选图标再多起一个进程。
fn package_files(package: &str, arch: &str) -> PackageFiles {
    let read = |spec: &str| -> Option<String> {
        let out = run_dpkg(&["-L", "--", spec]).ok()?;
        if !out.status.success() {
            return None;
        }
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    };

    let raw = read(package).or_else(|| {
        if package.contains(':') {
            None
        } else {
            read(&format!("{package}:{arch}"))
        }
    });
    let Some(raw) = raw else {
        return PackageFiles {
            desktops: Vec::new(),
            owned: Vec::new(),
        };
    };

    let owned: Vec<PathBuf> = raw
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    let desktops = owned
        .iter()
        .filter(|path| {
            path.to_str().is_some_and(|line| {
                line.ends_with(".desktop")
                    && (line.starts_with("/usr/share/applications/")
                        || line.starts_with("/usr/local/share/applications/"))
            })
        })
        .cloned()
        .collect();
    PackageFiles { desktops, owned }
}

fn run_dpkg(args: &[&str]) -> Result<std::process::Output, String> {
    Command::new("dpkg-query")
        .env("LC_ALL", "C")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("执行 dpkg-query 失败: {e}"))
}

/// 解析 `[Desktop Entry]` 组中的 `Icon=` 与 `NoDisplay=`。
///
/// 返回 `(Icon 值, 是否 NoDisplay=true)`。不读其他组的同名键
/// （Desktop Actions 也可能有 Icon，但那不是主图标）。
fn parse_desktop_icon(content: &str) -> Option<(String, bool)> {
    let mut in_main = false;
    let mut icon: Option<String> = None;
    let mut no_display = false;

    for line in content.lines() {
        let line = line.trim_end();
        if line.starts_with('[') && line.ends_with(']') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        if let Some(v) = line.strip_prefix("Icon=") {
            if icon.is_none() {
                icon = Some(v.trim().to_string());
            }
        } else if line == "NoDisplay=true" {
            no_display = true;
        }
    }
    icon.map(|i| (i, no_display))
}

/// 解析 `Icon=` 的值到实际文件。
///
/// 值可以是绝对路径，或图标名（不带扩展名，按 freedesktop 约定）。
fn resolve_icon(
    icon: &str,
    pixmap_roots: &[&str],
    theme_roots: &[&str],
    owned: &[PathBuf],
) -> Option<PathBuf> {
    let icon = icon.trim();
    if icon.is_empty() || icon.contains('\0') {
        return None;
    }

    if icon.starts_with('/') {
        // 绝对路径常见于第三方包：`/opt/<vendor>/...`。
        // 允许范围不是“任意绝对路径”，而是“该包 dpkg 文件清单里的路径”。
        let path = Path::new(icon);
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return None;
        }
        return validate_icon_path(path, pixmap_roots, theme_roots, owned);
    }

    // 图标名只允许单段文件名，禁止路径穿越
    if icon.contains('/') || icon.contains('\\') || icon.contains("..") {
        return None;
    }
    let has_ext = ICON_EXTS
        .iter()
        .any(|ext| icon.to_ascii_lowercase().ends_with(&format!(".{ext}")));

    for root in pixmap_roots {
        let root = Path::new(root);
        if has_ext {
            if let Some(p) = validate_icon_path(&root.join(icon), pixmap_roots, theme_roots, owned)
            {
                return Some(p);
            }
        } else {
            for ext in ICON_EXTS {
                if let Some(p) = validate_icon_path(
                    &root.join(format!("{icon}.{ext}")),
                    pixmap_roots,
                    theme_roots,
                    owned,
                ) {
                    return Some(p);
                }
            }
        }
    }

    for root in theme_roots {
        let root = Path::new(root);
        // hicolor 是标准回退主题，优先
        if let Some(p) = try_theme(
            root,
            "hicolor",
            icon,
            has_ext,
            pixmap_roots,
            theme_roots,
            owned,
        ) {
            return Some(p);
        }
        // 其余主题：按目录名排序，限制数量，避免大主题目录拖慢
        let Ok(rd) = std::fs::read_dir(root) else {
            continue;
        };
        let mut themes: Vec<String> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_type().ok().filter(|t| t.is_dir()).map(|_| e))
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|name| name != "hicolor" && !name.starts_with('.'))
            .collect();
        themes.sort();
        for theme in themes.into_iter().take(12) {
            if let Some(p) = try_theme(
                root,
                &theme,
                icon,
                has_ext,
                pixmap_roots,
                theme_roots,
                owned,
            ) {
                return Some(p);
            }
        }
    }
    None
}

/// 在单个主题内查找图标。
///
/// 两种目录布局都要试：
/// - freedesktop / hicolor：`<theme>/<size>/<context>/`
/// - KDE Breeze：`<theme>/<context>/<size>/`
///
/// 目录不存在时 `canonicalize` 会失败，代价只是一次失败的系统调用。
fn try_theme(
    root: &Path,
    theme: &str,
    icon: &str,
    has_ext: bool,
    pixmap_roots: &[&str],
    theme_roots: &[&str],
    owned: &[PathBuf],
) -> Option<PathBuf> {
    let theme_dir = root.join(theme);
    let try_base = |base: PathBuf| -> Option<PathBuf> {
        if has_ext {
            return validate_icon_path(&base.join(icon), pixmap_roots, theme_roots, owned);
        }
        for ext in ICON_EXTS {
            if let Some(p) = validate_icon_path(
                &base.join(format!("{icon}.{ext}")),
                pixmap_roots,
                theme_roots,
                owned,
            ) {
                return Some(p);
            }
        }
        None
    };

    for size in ICON_SIZE_DIRS {
        for context in ICON_CONTEXTS {
            if let Some(p) = try_base(theme_dir.join(size).join(context)) {
                return Some(p);
            }
        }
    }
    for context in ICON_CONTEXTS {
        for size in ICON_SIZE_DIRS {
            if let Some(p) = try_base(theme_dir.join(context).join(size)) {
                return Some(p);
            }
        }
    }
    None
}

/// 校验路径合法并返回 canonicalize 后的路径。
///
/// 放行条件（满足其一）：
/// 1. 解析结果位于 pixmap / theme 根目录内；
/// 2. 解析结果正是该包 `dpkg-query -L` 登记的文件（第三方 `/opt` 应用）。
///
/// 注意校验对象是 **canonical 后的目标**：包内符号链接指向包外时仍会被拒。
fn validate_icon_path(
    path: &Path,
    pixmap_roots: &[&str],
    theme_roots: &[&str],
    owned: &[PathBuf],
) -> Option<PathBuf> {
    let canonical = std::fs::canonicalize(path).ok()?;
    if !canonical.is_file() {
        return None;
    }
    if !ICON_EXTS.iter().any(|ext| {
        canonical
            .extension()
            .map(|e| e.eq_ignore_ascii_case(ext))
            .unwrap_or(false)
    }) {
        return None;
    }
    let size = std::fs::metadata(&canonical).ok()?.len();
    if size == 0 || size > MAX_ICON_BYTES {
        return None;
    }

    let in_theme_roots = pixmap_roots.iter().chain(theme_roots.iter()).any(|root| {
        std::fs::canonicalize(root)
            .map(|r| canonical.starts_with(r))
            .unwrap_or(false)
    });
    let in_package = owned.iter().any(|p| p == &canonical);
    (in_theme_roots || in_package).then_some(canonical)
}

/// 读取图标文件并编码为 data URL。
fn load_icon(
    path: &Path,
    pixmap_roots: &[&str],
    theme_roots: &[&str],
    owned: &[PathBuf],
) -> Option<String> {
    let canonical = validate_icon_path(path, pixmap_roots, theme_roots, owned)?;
    let bytes = std::fs::read(&canonical).ok()?;
    let ext = canonical
        .extension()?
        .to_string_lossy()
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        "xpm" => "image/x-xpixmap",
        _ => return None,
    };
    Some(format!("data:{mime};base64,{}", base64_encode(&bytes)))
}

/// 有大小上限的文本读取（先看 metadata，避免读超大文件）。
fn read_limited(path: &Path, limit: u64) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// 标准 Base64 编码（带 `=` 填充）。
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b2 & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_known_vectors() {
        for (input, expect) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64_encode(input.as_bytes()), expect);
        }
    }

    #[test]
    fn parses_desktop_icon_only_from_main_group() {
        let raw = "[Desktop Entry]\nNoDisplay=true\nIcon=vlc\n\n[Desktop Action foo]\nIcon=wrong\n";
        assert_eq!(parse_desktop_icon(raw), Some(("vlc".to_string(), true)));
        let raw2 = "[Desktop Entry]\nName=X\nIcon=0ad\n";
        assert_eq!(parse_desktop_icon(raw2), Some(("0ad".to_string(), false)));
        assert_eq!(parse_desktop_icon("[Desktop Action x]\nIcon=nope\n"), None);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aptgui-icons-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolves_hicolor_png_in_theme_root() {
        let root = temp_dir("hicolor");
        let apps = root.join("hicolor/48x48/apps");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(apps.join("demo.png"), b"\x89PNG").unwrap();

        let pixmaps: Vec<&str> = vec![];
        let themes = vec![root.to_str().unwrap()];
        let file = resolve_icon("demo", &pixmaps, &themes, &[]).expect("应解析到图标");
        assert!(file.ends_with("hicolor/48x48/apps/demo.png"));

        let url = load_icon(&file, &pixmaps, &themes, &[]).unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
    }

    #[test]
    fn resolves_kde_numeric_sizes_and_contexts() {
        let root = temp_dir("kde");
        let base = root.join("breeze/preferences/32");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("preferences-desktop-theme.svg"), b"<svg/>").unwrap();

        let pixmaps: Vec<&str> = vec![];
        let themes = vec![root.to_str().unwrap()];
        let file = resolve_icon("preferences-desktop-theme", &pixmaps, &themes, &[])
            .expect("KDE 的 preferences 上下文也应解析");
        assert!(file.ends_with("breeze/preferences/32/preferences-desktop-theme.svg"));
    }

    #[test]
    fn resolves_large_size_icons() {
        let root = temp_dir("large");
        let base = root.join("hicolor/512x512/apps");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("modern.png"), b"\x89PNG").unwrap();

        let pixmaps: Vec<&str> = vec![];
        let themes = vec![root.to_str().unwrap()];
        let file = resolve_icon("modern", &pixmaps, &themes, &[]).expect("512x512 也应解析");
        assert!(file.ends_with("hicolor/512x512/apps/modern.png"));
    }

    #[test]
    fn allows_icon_owned_by_package_outside_theme_roots() {
        let root = temp_dir("owned-root");
        let vendor = temp_dir("owned-vendor");
        let icon = vendor.join("logo.png");
        std::fs::write(&icon, b"\x89PNG").unwrap();

        let roots = vec![root.to_str().unwrap()];
        let owned = vec![icon.clone()];

        // 不在主题根内，但属于该包 → 放行
        assert!(validate_icon_path(&icon, &roots, &roots, &owned).is_some());
        let icon_str = icon.to_string_lossy().to_string();
        let resolved = resolve_icon(&icon_str, &roots, &roots, &owned).expect("包内绝对路径放行");
        assert_eq!(resolved, icon);

        // 不属于任何包 → 仍拒绝
        assert!(validate_icon_path(&icon, &roots, &roots, &[]).is_none());
        assert!(resolve_icon(&icon_str, &roots, &roots, &[]).is_none());
    }

    #[test]
    fn rejects_file_outside_allowed_roots() {
        let root = temp_dir("allowed");
        let outside = temp_dir("outside");
        let evil = outside.join("evil.png");
        std::fs::write(&evil, b"x").unwrap();

        let roots = vec![root.to_str().unwrap()];
        assert!(validate_icon_path(&evil, &roots, &roots, &[]).is_none());

        // 绝对路径写进 Icon= 也一样被拦
        let icon = evil.to_string_lossy().to_string();
        assert!(resolve_icon(&icon, &roots, &roots, &[]).is_none());
    }

    #[test]
    fn rejects_dotdot_in_absolute_icon_path() {
        let vendor = temp_dir("dotdot");
        let icon = vendor.join("logo.png");
        std::fs::write(&icon, b"x").unwrap();
        let sneaky = format!(
            "{}/../{}/logo.png",
            vendor.display(),
            vendor.file_name().unwrap().to_string_lossy()
        );
        let owned = vec![icon.clone()];

        let roots: Vec<&str> = vec![];
        assert!(
            resolve_icon(&sneaky, &roots, &roots, &owned).is_none(),
            "含 .. 的路径不参与归属判断"
        );
    }

    #[test]
    fn rejects_symlink_escape() {
        let root = temp_dir("symlink-root");
        let outside = temp_dir("symlink-out");
        let secret = outside.join("secret.png");
        std::fs::write(&secret, b"secret").unwrap();
        let link = root.join("link.png");
        std::os::unix::fs::symlink(&secret, &link).unwrap();

        let roots = vec![root.to_str().unwrap()];
        assert!(
            validate_icon_path(&link, &roots, &roots, &[]).is_none(),
            "符号链接指到根目录外必须拒绝"
        );
    }

    #[test]
    fn rejects_disallowed_extension_and_oversize() {
        let root = temp_dir("ext");
        let txt = root.join("demo.txt");
        std::fs::write(&txt, b"hello").unwrap();
        let big = root.join("big.png");
        std::fs::write(&big, vec![0u8; (MAX_ICON_BYTES + 1) as usize]).unwrap();

        let roots = vec![root.to_str().unwrap()];
        assert!(validate_icon_path(&txt, &roots, &roots, &[]).is_none());
        assert!(validate_icon_path(&big, &roots, &roots, &[]).is_none());
    }

    #[test]
    fn maps_ico_and_xpm_mime_types() {
        let root = temp_dir("mime");
        let ico = root.join("app.ico");
        std::fs::write(&ico, b"ico").unwrap();
        let xpm = root.join("app.xpm");
        std::fs::write(&xpm, b"xpm").unwrap();

        let roots = vec![root.to_str().unwrap()];
        let ico_url = load_icon(&ico, &roots, &roots, &[]).expect("ico 应可编码");
        assert!(ico_url.starts_with("data:image/x-icon;base64,"));
        let xpm_url = load_icon(&xpm, &roots, &roots, &[]).expect("xpm 应可编码");
        assert!(xpm_url.starts_with("data:image/x-xpixmap;base64,"));
    }
}

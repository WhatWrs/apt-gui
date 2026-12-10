//! MOD-AptQuery：向 apt 询问「可升级集合」「hold 集合」与源属性（对应系分 IF-10 / TR-09）
//!
//! 为什么不自己算：`PackageIndex` 只按版本号大小比较，无法复现 apt 的候选版本策略
//! （`NotAutomatic`/`ButAutomaticUpgrades` 源属性、`apt_preferences` Pin、hold）。
//! 实测在 Debian 13 + backports 环境下两者数量相差两个数量级（238 vs 3）。
//!
//! 本模块只做三件事，全部**只读、零提权、不取锁**：
//! - `apt list --upgradable` → 权威可升级集合（含候选来源 suite）
//! - `apt-mark showhold`      → 被锁定的包
//! - `*_InRelease` / `*_Release` → suite → 「是否自动升级源」映射
//!
//! 失败语义（对应系分 §8）：返回 `AptQueryOutcome::Unavailable`，由调用方降级到
//! 旧口径并**显式标注口径未校验**，绝不返回空集合冒充「没有可升级项」。

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// 单次 apt 调用的超时上限。
///
/// 本机实测 `apt list --upgradable` 约 350–420ms，取 5s 留 12 倍余量；
/// 超时即降级，避免 lists 异常时阻塞启动。
const APT_TIMEOUT: Duration = Duration::from_secs(5);

/// 一条「apt 认为可升级」的记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradableItem {
    pub name: String,
    pub arch: String,
    /// 候选版本所属 suite（apt 输出 `<name>/<suite>` 的 suite 部分，可能逗号分隔）
    pub suite: String,
    pub candidate_version: String,
    pub installed_version: String,
}

impl UpgradableItem {
    /// 候选是否来自「默认不作为升级候选」的源（如 Debian backports）。
    ///
    /// `suite` 形如 `stable-backports` 或 `stable,stable`，逐个查 `suite_traits`
    /// （值为 true 表示该 suite 是受限源）。任一命中即返回 true。
    /// 查不到时按普通源处理——未知来源不应被悄悄打上 backports 标签。
    pub fn from_non_automatic_source(&self, suite_traits: &HashMap<String, bool>) -> bool {
        let mut any_known = false;
        for s in self.suite.split(',') {
            let key = normalize_suite(s);
            if let Some(limited) = suite_traits.get(&key) {
                any_known = true;
                if *limited {
                    return true;
                }
            }
        }
        // 全部未知：不判定为非自动源
        let _ = any_known;
        false
    }
}

/// apt 查询结果。`Unavailable` 表示「问不到」，与「问到了但为空」严格区分。
#[derive(Debug, Clone)]
pub enum AptQueryOutcome {
    Ok(AptQuery),
    /// 命令失败/超时/解析不出结构。`reason` 用于 UI 展示，不得吞掉。
    Unavailable { reason: String },
}

/// 一次查询的完整结果。
#[derive(Debug, Clone, Default)]
pub struct AptQuery {
    pub upgradable: Vec<UpgradableItem>,
    pub held: Vec<String>,
    /// suite → 是否自动升级源
    pub suite_traits: HashMap<String, bool>,
}

/// 从真实系统查询。任何一步失败都返回 `Unavailable`。
pub fn query_system(lists_dir: &str) -> AptQueryOutcome {
    // lists 未初始化时 `apt list --upgradable` 仍会成功退出并只打印 `Listing...`，
    // 直接采信就会把「索引没准备好」误报成「没有可升级项」。
    if !lists_available(lists_dir) {
        return AptQueryOutcome::Unavailable {
            reason: format!("{lists_dir} 下没有 Packages 索引，请先刷新软件源"),
        };
    }

    let suite_traits = read_suite_traits(lists_dir);

    let upgradable = match run_apt(&["list", "--upgradable", "--no-color"]) {
        Ok(out) => parse_upgradable(&out),
        Err(reason) => return AptQueryOutcome::Unavailable { reason },
    };

    // hold 只是附加信息，失败不致命：降级为空集合，不阻断可升级口径
    let held = run_apt_mark(&["showhold"])
        .map(|out| parse_hold(&out))
        .unwrap_or_default();

    AptQueryOutcome::Ok(AptQuery {
        upgradable,
        held,
        suite_traits,
    })
}

/// 读取当前被 `apt-mark hold` 锁定的包（只读、零提权）。
///
/// F3 的 hold/unhold 执行后用它复核真实结果：apt-mark 对「匹配不到」也可能
/// 返回 0，只看退出码会把「什么都没做」当成成功。
pub fn held_packages() -> Result<HashSet<String>, String> {
    let out = run_apt_mark(&["showhold"])?;
    Ok(parse_hold(&out).into_iter().collect())
}

/// 跑一条 apt 子命令：数组传参（禁 shell）、`LC_ALL=C`、stdin 关闭、带超时。
///
/// 只用 stdout。apt 会往 stderr 打
/// `WARNING: apt does not have a stable CLI interface.`，那是噪音不是失败。
fn run_apt(args: &[&str]) -> Result<String, String> {
    run_command("apt", args)
}

/// 跑 `apt-mark`。
///
/// 注意：`apt-mark` 是独立二进制，`apt mark` 不是合法子命令
/// （`apt mark showhold` 会以「无效的操作 mark」退出 100）。
fn run_apt_mark(args: &[&str]) -> Result<String, String> {
    run_command("apt-mark", args)
}

fn run_command(program: &str, args: &[&str]) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("无法启动 {program}：{e}"))?;

    // 必须在等待的同时排空 stdout。管道缓冲区只有 64KB，输出超限时 apt 会
    // 阻塞在 write 上永远不退出，轮询 try_wait 的写法会一直等到超时。
    let stdout = child.stdout.take();
    let reader = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        if let Some(mut out) = stdout {
            out.read_to_end(&mut buf)?;
        }
        Ok(buf)
    });

    let deadline = Instant::now() + APT_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = reader
                    .join()
                    .map_err(|_| "读取 apt 输出的线程异常退出".to_string())?
                    .map_err(|e| format!("读取 apt 输出失败：{e}"))?;
                if !status.success() {
                    return Err(format!("{program} {} 退出码 {status}", args.join(" ")));
                }
                return String::from_utf8(bytes)
                    .map_err(|e| format!("{program} 输出不是 UTF-8：{e}"));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "{program} {} 超过 {}s 未返回",
                        args.join(" "),
                        APT_TIMEOUT.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("等待 {program} 失败：{e}"));
            }
        }
    }
}

/// 解析 `apt list --upgradable --no-color` 的输出。
///
/// 实测格式（Debian 13 / apt 3.0.4，`LC_ALL=C`）：
/// ```text
/// Listing...
/// code/stable 1.145.3-1794015171 amd64 [upgradable from: 1.145.2-1793945276]
/// microsoft-edge-stable/stable,stable 157.0.4341.46-1 amd64 [upgradable from: 157.0.4341.42-1]
/// python3-gbinder/stable-backports 1.3.1+ds-1~bpo13+1 amd64 [upgradable from: 1.3.1]
/// ```
///
/// 容错：跳过 `Listing...`、空行、字段不足的行；`[upgradable from: ...]` 缺失时
/// `installed_version` 留空。
pub fn parse_upgradable(text: &str) -> Vec<UpgradableItem> {
    let mut items = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line == "Listing..." {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(qualified) = parts.next() else { continue };
        let Some(version) = parts.next() else { continue };
        let Some(arch) = parts.next() else { continue };

        // `<name>/<suite>[,<suite>]`；没有 `/` 说明格式变了，跳过而不是猜
        let Some((name, suite)) = qualified.split_once('/') else {
            continue;
        };
        if name.is_empty() || suite.is_empty() || version.is_empty() || arch.is_empty() {
            continue;
        }

        // 剩余部分是 `[upgradable from: <ver>]`
        let rest = parts.collect::<Vec<_>>().join(" ");
        let installed_version = rest
            .strip_prefix("[upgradable from:")
            .and_then(|s| s.strip_suffix(']'))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        items.push(UpgradableItem {
            name: name.to_string(),
            arch: arch.to_string(),
            suite: suite.to_string(),
            candidate_version: version.to_string(),
            installed_version,
        });
    }
    items
}

/// 解析 `apt-mark showhold` 的输出（每行一个包名）。
pub fn parse_hold(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// suite 名归一化：apt 输出与 Release 头部的大小写/空白差异不应影响匹配。
fn normalize_suite(suite: &str) -> String {
    suite.trim().to_ascii_lowercase()
}

/// 扫描 lists 目录下的 Release 文件，建立
/// `suite → 是否「默认不作为升级候选」的源`。
///
/// 判据只看 `NotAutomatic: yes`。Debian backports 正是这一类
/// （`NotAutomatic: yes` + `ButAutomaticUpgrades: yes`）：apt 只把该源当作
/// 「曾从该源安装过的包」的候选，不会把整个系统推上去。
///
/// 注意：`ButAutomaticUpgrades` 决定的是「apt 会不会自动升级」，不是
/// 「这个源算不算升级源」——UI 要打的是后者这个标签，所以不能拿它当判据。
///
/// 本函数只用于打标签，**不参与可升级判定**——判定完全交给 apt。
/// 同名 suite 出现在多个源时取 OR（保守：只要有一个源声明 NotAutomatic 就标）。
fn read_suite_traits(lists_dir: &str) -> HashMap<String, bool> {
    let mut map: HashMap<String, bool> = HashMap::new();
    let Ok(dir) = std::fs::read_dir(lists_dir) else {
        return map;
    };
    for entry in dir.filter_map(|e| e.ok()) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with("_InRelease") && !name.ends_with("_Release") {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let headers = parse_release_headers(&content);
        let Some(suite) = headers.get("suite") else {
            continue;
        };
        let limited = headers
            .get("notautomatic")
            .map(|v| v.eq_ignore_ascii_case("yes"))
            .unwrap_or(false);

        map.entry(normalize_suite(suite))
            .and_modify(|existing| *existing = *existing || limited)
            .or_insert(limited);
    }
    map
}

/// 解析 Release / InRelease 的头部字段（小写键）。
///
/// InRelease 是明文签名，头部在 `Hash:` 行之后、PGP 签名块之前。
/// 扫到签名块即停。
fn parse_release_headers(content: &str) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    for line in content.lines() {
        if line.starts_with("-----BEGIN PGP SIGNATURE") {
            break;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
    }
    headers
}

/// 目录是否存在（用于区分「lists 未初始化」与「确实没有可升级项」）。
pub fn lists_available(lists_dir: &str) -> bool {
    let Ok(dir) = std::fs::read_dir(Path::new(lists_dir)) else {
        return false;
    };
    dir.filter_map(|e| e.ok())
        .any(|e| e.file_name().to_string_lossy().ends_with("_Packages"))
}

/// `apt-cache show` / `apt-cache policy` 补充出的详情字段。
#[derive(Debug, Clone, Default)]
pub struct PackageShowInfo {
    pub architecture: Option<String>,
    pub priority: Option<String>,
    pub source_package: Option<String>,
    pub tags: Vec<String>,
    pub download_size: Option<u64>,
    pub description: Option<String>,
    pub repository_sources: Vec<String>,
}

/// 读一个包的 `apt-cache show` 字段，并用 `apt-cache policy` 补仓库来源。
///
/// 全部只读、零提权；`apt-cache` 输出按 Debian control stanza 解析。
pub fn show_package(name: &str, version: &str) -> Result<PackageShowInfo, String> {
    let text = run_command("apt-cache", &["show", name])?;
    let stanzas = parse_control_stanzas(&text);
    let stanza = stanzas
        .iter()
        .find(|fields| fields.get("Version").is_some_and(|v| v == version))
        .or_else(|| stanzas.first())
        .ok_or_else(|| format!("apt-cache show 没有返回 {name} 的字段"))?;

    let get = |key: &str| {
        stanza
            .get(key)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };

    let tags = stanza
        .get("Tag")
        .map(|raw| {
            raw.split(|c| c == ',' || c == '\n')
                .map(str::trim)
                .filter(|tag| !tag.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let description = stanza
        .get("Description-en")
        .or_else(|| stanza.get("Description"))
        .map(|raw| format_description(raw));

    let repository_sources = apt_show_sources(name).unwrap_or_else(|_| {
        run_command("apt-cache", &["policy", name])
            .map(|out| parse_policy_sources(&out))
            .unwrap_or_default()
    });

    Ok(PackageShowInfo {
        architecture: get("Architecture"),
        priority: get("Priority"),
        source_package: get("Source")
            .and_then(|source| source.split_whitespace().next().map(str::to_string)),
        tags,
        download_size: get("Size").and_then(|size| size.parse().ok()),
        description,
        repository_sources,
    })
}

/// 读 `apt show` 的 `APT-Sources`，保留 apt 的原始来源文本。
fn apt_show_sources(name: &str) -> Result<Vec<String>, String> {
    let text = run_command("apt", &["show", name])?;
    let stanzas = parse_control_stanzas(&text);
    let raw = stanzas
        .first()
        .and_then(|fields| fields.get("APT-Sources"))
        .map(String::as_str)
        .unwrap_or("");
    Ok(raw
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect())
}

/// 把 Debian control 输出拆成多个 stanza；续行并入上一个字段。
fn parse_control_stanzas(text: &str) -> Vec<HashMap<String, String>> {
    let mut stanzas = Vec::new();
    let mut current: HashMap<String, String> = HashMap::new();
    let mut field: Option<String> = None;

    for line in text.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                stanzas.push(std::mem::take(&mut current));
            }
            field = None;
            continue;
        }

        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(key) = &field {
                let entry = current.entry(key.clone()).or_default();
                if !entry.is_empty() {
                    entry.push('\n');
                }
                entry.push_str(line.trim_start());
            }
            continue;
        }

        if let Some((key, value)) = line.split_once(':') {
            let key = key.trim().to_string();
            let value = value.trim_start();
            current
                .entry(key.clone())
                .and_modify(|entry| {
                    if !entry.is_empty() {
                        entry.push('\n');
                    }
                    entry.push_str(value);
                })
                .or_insert_with(|| value.to_string());
            field = Some(key);
        }
    }

    if !current.is_empty() {
        stanzas.push(current);
    }
    stanzas
}

/// Description 字段首行是 summary，续行是正文；中间空一行便于阅读。
fn format_description(raw: &str) -> String {
    let mut lines = raw.lines();
    let summary = lines.next().unwrap_or("").trim();
    let body = lines
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    if body.is_empty() {
        summary.to_string()
    } else {
        format!("{summary}\n\n{body}")
    }
}

/// 从 `apt-cache policy` 的候选行提取 `suite/component arch`，去重。
///
/// 本地安装但没有仓库候选的包（如手工安装的 deb）只有
/// `100 /var/lib/dpkg/status`，此时返回该路径作为来源，与 `apt show`
/// 的 `APT-Sources` 一致。
fn parse_policy_sources(text: &str) -> Vec<String> {
    let mut sources = Vec::new();
    let mut local_status = false;
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 && parts[0] == "100" && parts[1] == "/var/lib/dpkg/status" {
            local_status = true;
            continue;
        }
        // 形如 `500 URL trixie/main amd64 Packages`
        if parts.len() < 5 || parts[0] != "500" {
            continue;
        }
        let source = format!("{} {}", parts[2], parts[3]);
        if !sources.contains(&source) {
            sources.push(source);
        }
    }
    if sources.is_empty() && local_status {
        sources.push("/var/lib/dpkg/status".into());
    }
    sources
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_real_apt_output() {
        // 真实样本：Debian 13 / apt 3.0.4 / LC_ALL=C（2026-11-11 本机采样）
        let text = "Listing...\n\
            code/stable 1.145.3-1794015171 amd64 [upgradable from: 1.145.2-1793945276]\n\
            microsoft-edge-stable/stable,stable 157.0.4341.46-1 amd64 [upgradable from: 157.0.4341.42-1]\n\
            python3-gbinder/stable-backports 1.3.1+ds-1~bpo13+1 amd64 [upgradable from: 1.3.1]\n";
        let items = parse_upgradable(text);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].name, "code");
        assert_eq!(items[0].suite, "stable");
        assert_eq!(items[0].candidate_version, "1.145.3-1794015171");
        assert_eq!(items[0].installed_version, "1.145.2-1793945276");
        assert_eq!(items[1].suite, "stable,stable");
        assert_eq!(items[2].suite, "stable-backports");
        assert_eq!(items[2].arch, "amd64");
    }

    #[test]
    fn parse_empty_output_is_empty_not_error() {
        assert!(parse_upgradable("Listing...\n").is_empty());
        assert!(parse_upgradable("").is_empty());
        assert!(parse_upgradable("Listing...\n\n\n").is_empty());
    }

    #[test]
    fn parse_skips_malformed_lines() {
        let text = "Listing...\n\
            no-slash-here 1.0 amd64 [upgradable from: 0.9]\n\
            onlytwo/stable 1.0\n\
            \n\
            good/stable 2.0 i386 [upgradable from: 1.0]\n";
        let items = parse_upgradable(text);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "good");
        assert_eq!(items[0].arch, "i386");
    }

    #[test]
    fn parse_handles_missing_upgradable_from() {
        // [upgradable from: ...] 缺失时 installed_version 留空，不 panic
        let items = parse_upgradable("foo/stable 1.0 amd64\n");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].installed_version, "");
    }

    #[test]
    fn parse_hold_lines() {
        assert_eq!(parse_hold("foo\nbar\n\n"), vec!["foo", "bar"]);
        assert!(parse_hold("").is_empty());
    }

    /// 真实 apt-mark 冒烟：确认调用的是独立二进制 `apt-mark`，不是
    /// `apt mark`（后者会以「无效的操作 mark」退出 100）。
    /// 默认忽略，手动执行：`cargo test --offline held_packages_uses_real_apt_mark -- --ignored`
    #[test]
    #[ignore = "需要真实 apt-mark（Debian 系统）"]
    fn held_packages_uses_real_apt_mark() {
        let held = held_packages().expect("apt-mark showhold 应能执行并返回包名");
        eprintln!("当前 hold 包数量: {}", held.len());
    }

    #[test]
    fn release_headers_parsed_for_backports() {
        // InRelease 结构：PGP 明文签名头 → 空行 → 字段 → 签名块
        let content = "-----BEGIN PGP SIGNED MESSAGE-----\n\
            Hash: SHA512\n\
            \n\
            Origin: Debian Backports\n\
            Suite: stable-backports\n\
            NotAutomatic: yes\n\
            ButAutomaticUpgrades: yes\n\
            \n\
            -----BEGIN PGP SIGNATURE-----\n\
            Suite: should-not-be-read\n";
        let h = parse_release_headers(content);
        assert_eq!(h.get("suite").map(String::as_str), Some("stable-backports"));
        assert_eq!(h.get("notautomatic").map(String::as_str), Some("yes"));
        assert_eq!(h.get("butautomaticupgrades").map(String::as_str), Some("yes"));
    }

    #[test]
    fn non_automatic_detection() {
        let mut traits = HashMap::new();
        // true = 该 suite 是「默认不作为升级候选」的源
        traits.insert("stable-backports".to_string(), true);
        traits.insert("stable".to_string(), false);

        let item = |suite: &str| UpgradableItem {
            name: "x".into(),
            arch: "amd64".into(),
            suite: suite.into(),
            candidate_version: "2".into(),
            installed_version: "1".into(),
        };

        assert!(item("stable-backports").from_non_automatic_source(&traits));
        assert!(!item("stable").from_non_automatic_source(&traits));
        assert!(!item("stable,stable").from_non_automatic_source(&traits));
        // 多源里只要有一个受限源就标
        assert!(item("stable,stable-backports").from_non_automatic_source(&traits));
        // 未知源不打标签
        assert!(!item("unknown").from_non_automatic_source(&traits));
    }

    #[test]
    fn release_traits_mark_backports_as_limited() {
        // 真实 backports 头部：NotAutomatic + ButAutomaticUpgrades
        // 前者才是「受限源」判据，后者只影响 apt 的自动升级行为
        let content = "Suite: stable-backports\n\
            NotAutomatic: yes\n\
            ButAutomaticUpgrades: yes\n";
        let h = parse_release_headers(content);
        let limited = h
            .get("notautomatic")
            .map(|v| v.eq_ignore_ascii_case("yes"))
            .unwrap_or(false);
        assert!(limited);
    }

    #[test]
    fn control_stanzas_select_version_and_join_description() {
        let text = "Package: jargon-text\nVersion: 4.4.7-4.1\nArchitecture: all\nTag: role::data, made-of::text\nDescription-en: definitive compendium of hacker slang\n This is the Jargon File.\n More body.\n\nPackage: other\nVersion: 1.0\n";
        let stanzas = parse_control_stanzas(text);
        assert_eq!(stanzas.len(), 2);
        let first = &stanzas[0];
        assert_eq!(first.get("Architecture").map(String::as_str), Some("all"));
        assert_eq!(
            first.get("Description-en").map(String::as_str),
            Some("definitive compendium of hacker slang\nThis is the Jargon File.\nMore body.")
        );
        let description = format_description(first.get("Description-en").unwrap());
        assert!(description.starts_with("definitive compendium"));
        assert!(description.contains("This is the Jargon File."));
    }

    #[test]
    fn policy_sources_keep_suite_and_arch_deduplicated() {
        let text = "jargon-text:\n\
            \x20 已安装：(无)\n\
            \x20 候选： 4.4.7-4.1\n\
            \x20 版本列表：\n\
            \x20    4.4.7-4.1 500\n\
            \x20       500 mirror+https://example/debian trixie/main amd64 Packages\n\
            \x20       500 mirror+https://example/debian trixie/main i386 Packages\n\
            \x20       500 mirror+https://example/debian trixie/main amd64 Packages\n";
        let sources = parse_policy_sources(text);
        assert_eq!(sources, vec!["trixie/main amd64", "trixie/main i386"]);
    }

    #[test]
    fn policy_sources_fall_back_to_local_dpkg_status() {
        let text = "linuxqq:\n\
            \x20 已安装：3.2.34-53644\n\
            \x20 候选： 3.2.34-53644\n\
            \x20 版本列表：\n\
            \x20 *** 3.2.34-53644 100\n\
            \x20       100 /var/lib/dpkg/status\n";
        let sources = parse_policy_sources(text);
        assert_eq!(sources, vec!["/var/lib/dpkg/status"]);
    }

    #[test]
    fn apt_sources_are_preserved_verbatim() {
        let text = "Package: nvidia-open\nVersion: 620.70.10-1\nAPT-Sources: https://developer.download.nvidia.com/compute/cuda/repos/debian13/x86_64  Packages\nDescription: test\n";
        let stanzas = parse_control_stanzas(text);
        assert_eq!(
            stanzas[0].get("APT-Sources").map(String::as_str),
            Some("https://developer.download.nvidia.com/compute/cuda/repos/debian13/x86_64  Packages")
        );
    }
}

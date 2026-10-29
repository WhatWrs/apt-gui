pub mod parser;

use serde::Serialize;

/// 返回给前端的包摘要（对应 DATA-01 PackageEntry 的子集，走 IPC）
#[derive(Serialize)]
pub struct PackageSummary {
    pub name: String,
    pub version: String,
    pub status: &'static str,
    pub size_kb: u64,
    pub section: String,
}

/// M0-3 性能原型：读取真实 Debian main 索引，返回全部包数据给前端
///
/// 路径硬编码指向本机真实索引，供前端虚拟滚动性能测量。
/// 若文件不存在，则回退生成等量的合成数据保证测量可进行。
#[tauri::command]
fn list_packages() -> Vec<PackageSummary> {
    let candidates = [
        "/var/lib/apt/lists/mirrors.ustc.edu.cn_debian_dists_trixie_main_binary-amd64_Packages",
        "/var/lib/apt/lists/*_Packages",
    ];
    let mut content = String::new();
    for p in candidates {
        if p.contains('*') {
            continue; // 通配符需 glob，本原型不展开
        }
        if let Ok(c) = std::fs::read_to_string(p) {
            content = c;
            break;
        }
    }

    if content.is_empty() {
        // 回退：生成 60,000 条合成数据，保证前端测量可进行
        return (0..60_000)
            .map(|i| PackageSummary {
                name: format!("synthetic-package-{i}"),
                version: "1.0.0".into(),
                status: "available",
                size_kb: i % 1000,
                section: "misc".into(),
            })
            .collect();
    }

    parser::parse_index(&content)
        .into_iter()
        .map(|e| PackageSummary {
            name: e.name,
            version: e.version,
            status: e.status,
            size_kb: e.size,
            section: e.section,
        })
        .collect()
}

/// M0-3：保存前端测量结果到文件，供无 GUI 交互环境采集
#[tauri::command]
fn save_perf(count: usize, ipc_ms: f64, p95_frame_ms: f64) -> String {
    let path = std::env::current_dir()
        .unwrap_or_default()
        .join("perf_result.txt");
    let content = format!(
        "count={count} ipc_ms={ipc_ms:.1} p95_frame_ms={p95_frame_ms:.1}\n"
    );
    let _ = std::fs::write(&path, content);
    path.to_string_lossy().into_owned()
}

#[tauri::command]
fn greet(name: &str) -> String {
    format!("你好，{name}！Tauri 命令链路正常。")
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![greet, list_packages, save_perf])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

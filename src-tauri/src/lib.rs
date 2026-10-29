pub mod apt_backend;
pub mod backend;
use backend::Backend;
pub mod commands;
pub mod index;
pub mod model;
pub mod parser;

use serde::Serialize;

/// M0 性能原型用的包摘要（保持与 PerfBench.tsx 前端兼容）
#[derive(Serialize)]
pub struct PackageSummary {
    pub name: String,
    pub version: String,
    pub status: String,
    pub size_kb: u64,
    pub section: String,
}

/// M0-3 性能原型：读取真实包数据返回给前端虚拟滚动测量
///
/// 从构建好的只读索引取全部包。若索引构建失败（如文件缺失），
/// 回退生成 60,000 条合成数据保证测量可进行。
/// 生成合成包数据（M0 性能原型回退路径）
fn synthetic(n: usize) -> Vec<PackageSummary> {
    (0..n)
        .map(|i| PackageSummary {
            name: format!("synthetic-package-{i}"),
            version: "1.0.0".into(),
            status: "available".into(),
            size_kb: (i % 1000) as u64,
            section: "misc".into(),
        })
        .collect()
}

#[tauri::command]
fn list_packages(state: tauri::State<apt_backend::AptBackend>) -> Vec<PackageSummary> {
    // 取全量列表（query 空 = 全部，view=all，offset 0，limit 6 万）
    let page = match state.search_packages("", backend::ViewFilter::All, 0, 60_000) {
        Ok(p) if !p.items.is_empty() => p,
        _ => return synthetic(60_000),
    };

    page.items
        .into_iter()
        .map(|e| PackageSummary {
            name: e.name,
            version: e.version,
            status: match e.status {
                model::PackageStatus::Installed => "installed".into(),
                model::PackageStatus::Upgradable => "upgradable".into(),
                model::PackageStatus::Available => "available".into(),
            },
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
        .manage(
            apt_backend::AptBackend::new()
                .expect("apt 后端初始化失败：无法读取 dpkg status 或 apt lists"),
        )
        .invoke_handler(tauri::generate_handler![
            greet,
            list_packages,
            save_perf,
            commands::search_packages,
            commands::get_package_detail
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

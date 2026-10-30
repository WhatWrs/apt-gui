pub mod apt_backend;
pub mod backend;
pub mod commands;
pub mod helper;
pub mod index;
pub mod model;
pub mod parser;
pub mod priv_proxy;
pub mod txn_parser;

/// M1 冒烟用：验证 Tauri 命令链路正常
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
            commands::search_packages,
            commands::get_package_detail,
            commands::resolve_changes,
            commands::apply_transaction,
            commands::refresh_lists,
            commands::detect_broken
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

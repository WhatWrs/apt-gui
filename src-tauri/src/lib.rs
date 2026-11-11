use tauri::Manager;

pub mod apt_backend;
pub mod apt_query;
pub mod audit;
pub mod backend;
pub mod commands;
pub mod helper;
pub mod history;
pub mod icons;
pub mod index;
pub mod lock;
pub mod model;
pub mod parser;
pub mod priv_proxy;
pub mod settings;
pub mod txn_parser;
pub mod volume;

/// M1 冒烟用：验证 Tauri 命令链路正常
#[tauri::command]
fn greet(name: &str) -> String {
    format!("你好，{name}！Tauri 命令链路正常。")
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            // M6：审计记录持久化到应用数据目录（Linux 下 ~/.local/share/<identifier>/，
            // 普通用户运行期可写，不需要 root）。AptBackend 在此构造并注入托管状态。
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| std::path::PathBuf::from("."));
            let backend = apt_backend::AptBackend::new(data_dir)
                .map_err(|e| format!("apt 后端初始化失败：{e}"))?;
            app.manage(backend);
            // UI-R3：偏好设置存储（与审计同目录，独立轻量状态，零提权）
            app.manage(settings::SettingsStore::new(
                app.path()
                    .app_data_dir()
                    .unwrap_or_else(|_| std::path::PathBuf::from(".")),
            ));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            greet,
            commands::search_packages,
            commands::get_package_detail,
            commands::get_package_icon,
            commands::open_external,
            commands::list_package_files,
            commands::find_file_owners,
            commands::resolve_changes,
            commands::apply_transaction,
            commands::cancel_run,
            commands::refresh_lists,
            commands::detect_broken,
            commands::get_history,
            commands::get_settings,
            commands::set_settings
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

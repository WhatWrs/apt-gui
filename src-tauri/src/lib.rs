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
pub mod polkit_session;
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
        // F5：必须第一个注册。第二个实例把启动参数发给本进程后自行退出；
        // 回调只恢复/聚焦已有窗口，不执行任何外部输入。
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .setup(|app| {
            // M6：审计记录持久化到应用数据目录（Linux 下 ~/.local/share/<identifier>/，
            // 普通用户运行期可写，不需要 root）。AptBackend 在此构造并注入托管状态。
            let data_dir = app
                .path()
                .app_data_dir()
                .unwrap_or_else(|_| std::path::PathBuf::from("."));
            // UI-R3：偏好设置存储（与审计同目录，独立轻量状态，零提权）。
            // F4 的授权保持时长也存在这里，启动时先读它再构造后端。
            let store = settings::SettingsStore::new(data_dir.clone());
            let retention =
                polkit_session::Retention::new(store.load().auth_keep_minutes);
            let backend = apt_backend::AptBackend::new(data_dir, retention.clone())
                .map_err(|e| format!("apt 后端初始化失败：{e}"))?;
            app.manage(backend);
            app.manage(store);
            // F4：设置保存后要立刻更新保持策略，故作为独立托管状态。
            app.manage(retention);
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
            commands::set_package_hold,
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

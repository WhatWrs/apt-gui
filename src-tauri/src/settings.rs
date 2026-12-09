//! AppSettings：UI 偏好读写与本地文件持久化（US-UIR-02 / OBJ-01）
//!
//! # 范围约束（C3）
//! 偏好**只影响初始视图**，不改变视图集合——Segmented 仍固定展示
//! 全部/已安装/可升级三视图，偏好决定首屏高亮与默认落点。
//!
//! # 落盘
//! - 目录：`app_data_dir`（Linux 下 `~/.local/share/<identifier>/`），普通用户可写，零提权。
//! - 文件：`settings.json`，单文件 JSON（原子写：先写临时文件再 rename）。
//! - 隐私口径（对齐 NFR-09）：**仅存 UI 偏好，不含任何凭据/遥测**。
//!
//! # 失败语义
//! 读写失败返回错误但不 panic、不阻断主流程；读取失败回退默认值。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// 视图筛选枚举的字符串形态（对齐 frontend `ViewFilter`）。
/// 仅定义本模块需要的取值，未知值回退默认。
const DEFAULT_VIEW: &str = "upgradable";

/// UI 偏好设置。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppSettings {
    /// 初始视图：all | installed | upgradable
    #[serde(default = "default_view")]
    pub default_view: String,
    /// F4：授权保持时长（整分钟，0 = 每次询问）。上限 5 由 polkit 126 决定。
    #[serde(default)]
    pub auth_keep_minutes: u8,
    /// 默认主题：dark | light。GPUI 原生界面启动时读取；Tauri 界面只保留该字段。
    #[serde(default = "default_theme")]
    pub default_theme: String,
}

fn default_view() -> String {
    DEFAULT_VIEW.to_string()
}

fn default_theme() -> String {
    "dark".to_string()
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            default_view: default_view(),
            auth_keep_minutes: 0,
            default_theme: default_theme(),
        }
    }
}

/// 偏好存储：目录 + 文件路径。
#[derive(Debug, Clone)]
pub struct SettingsStore {
    dir: PathBuf,
}

impl SettingsStore {
    /// 从数据目录构造。
    pub fn new(data_dir: PathBuf) -> Self {
        Self { dir: data_dir }
    }

    /// 设置文件路径（`<data_dir>/settings.json`）。
    fn settings_path(&self) -> PathBuf {
        self.dir.join("settings.json")
    }

    /// 读取当前设置。文件缺失/损坏/路径异常时回退默认值，不报错（偏好非关键路径）。
    pub fn load(&self) -> AppSettings {
        match std::fs::read_to_string(self.settings_path()) {
            Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
            Err(_) => AppSettings::default(),
        }
    }

    /// 保存设置。先建目录，再原子写（临时文件 + rename，避免半写文件）。
    pub fn save(&self, settings: &AppSettings) -> Result<(), String> {
        if let Err(e) = std::fs::create_dir_all(&self.dir) {
            return Err(format!("创建设置目录失败: {e}"));
        }
        let path = self.settings_path();
        let tmp = self.dir.join("settings.json.tmp");
        let raw = serde_json::to_string_pretty(settings)
            .map_err(|e| format!("序列化设置失败: {e}"))?;
        std::fs::write(&tmp, raw).map_err(|e| format!("写设置文件失败: {e}"))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("落盘设置失败: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每个用例独立目录：cargo test 默认并行，共用目录会互相删文件（曾导致偶发失败）。
    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "aptgpm-settings-test-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn load_returns_default_when_missing() {
        let store = SettingsStore::new(temp_dir("missing"));
        let s = store.load();
        assert_eq!(s.default_view, "upgradable");
        assert_eq!(s.auth_keep_minutes, 0);
    }

    #[test]
    fn save_then_load_roundtrips() {
        let dir = temp_dir("roundtrip");
        let store = SettingsStore::new(dir.clone());
        let mut s = AppSettings::default();
        s.default_view = "installed".into();
        s.auth_keep_minutes = 3;
        store.save(&s).expect("save 应成功");
        let loaded = store.load();
        assert_eq!(loaded.default_view, "installed");
        assert_eq!(loaded.auth_keep_minutes, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_falls_back_on_corrupt_file() {
        let dir = temp_dir("corrupt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("settings.json"), "{ not json").unwrap();
        let store = SettingsStore::new(dir.clone());
        let s = store.load();
        assert_eq!(s.default_view, "upgradable");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
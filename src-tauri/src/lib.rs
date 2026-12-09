//! APT 后端库：供 GPUI 前端和提权 helper 复用。
//!
//! 这里只保留与界面框架无关的业务、数据和安全边界；
//! 旧的 Tauri command 层与 WebView 入口已随旧 UI 移除。

pub mod apt_backend;
pub mod apt_query;
pub mod audit;
pub mod backend;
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

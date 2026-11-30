//! 画面に公開する command。引数は ID や設定値だけにし、パスの最終判断は Rust 側で行う。

use serde::Serialize;
use sweeper_core::env::RunMode;
use tauri::State;

use crate::AppState;

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: &'static str,
    pub mode: RunMode,
    pub data_dir: String,
    pub log_dir: String,
    /// 対象ユーザー（別アカウントで昇格しているか。ADR-0012）
    pub user: sweeper_core::user::UserSummary,
}

pub fn app_info(state: &AppState) -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION"),
        mode: state.mode,
        data_dir: state.data_dir.display().to_string(),
        log_dir: state.log_dir.display().to_string(),
        user: sweeper_core::user::summary(),
    }
}

#[tauri::command]
pub fn get_app_info(state: State<'_, AppState>) -> AppInfo {
    app_info(&state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn app_info_serializes_for_frontend() {
        let state = AppState {
            mode: RunMode::Limited,
            data_dir: PathBuf::from(r"C:\Users\x\AppData\Local\Sweeper"),
            log_dir: PathBuf::from(r"C:\Users\x\AppData\Local\Sweeper\logs"),
            scans: Default::default(),
            settings: Default::default(),
            guards: crate::category_commands::GuardState::new(Default::default()),
            cleanup: crate::cleanup_commands::CleanupState::in_memory(
                std::env::temp_dir().join("sweeper-test-q"),
            ),
            uninstall: Default::default(),
            dev: Default::default(),
        };
        let json = serde_json::to_value(app_info(&state)).unwrap();
        // フロントエンドの AppInfo 型（src/lib/api.ts）と一致させる
        assert_eq!(json["mode"], "limited");
        assert_eq!(json["dataDir"], r"C:\Users\x\AppData\Local\Sweeper");
        assert_eq!(json["logDir"], r"C:\Users\x\AppData\Local\Sweeper\logs");
        assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(json["user"]["otherAccount"], false);
        assert!(json["user"]["name"].is_string());
        assert!(json["user"]["processName"].is_string());
    }
}

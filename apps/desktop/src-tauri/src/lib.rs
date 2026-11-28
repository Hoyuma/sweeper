//! Tauri シェル。画面からの要求を受けて各クレートを呼ぶだけで、判断ロジックは持たない。

mod commands;
mod logging;

use std::path::PathBuf;

use sweeper_core::env::{RunMode, data_dir};
use tauri::Manager;

/// 起動時に決まり、以後変わらない情報。
pub struct AppState {
    pub mode: RunMode,
    pub data_dir: PathBuf,
    pub log_dir: PathBuf,
}

pub fn run() {
    // 権限判定に失敗したら安全側（縮退モード）に倒す
    let mode = RunMode::detect().unwrap_or(RunMode::Limited);
    let data_dir = data_dir(mode).unwrap_or_else(|_| std::env::temp_dir().join("Sweeper"));
    let log_dir = data_dir.join("logs");
    let _log_guard = logging::init(&log_dir);
    tracing::info!(?mode, data_dir = %data_dir.display(), "Sweeper を起動");

    tauri::Builder::default()
        // 二重起動したら既存のウィンドウを前に出す（必ず最初に登録する）
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .manage(AppState {
            mode,
            data_dir,
            log_dir,
        })
        .invoke_handler(tauri::generate_handler![commands::get_app_info])
        .run(tauri::generate_context!())
        .expect("Tauri アプリの実行に失敗しました");
}

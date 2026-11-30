//! Tauri シェル。画面からの要求を受けて各クレートを呼ぶだけで、判断ロジックは持たない。

mod category_commands;
mod cleanup_commands;
mod commands;
mod dev_commands;
mod error;
mod index_store;
mod logging;
mod managed;
mod release_commands;
mod scan_commands;
mod settings;
mod system_commands;
mod uninstall_commands;

use std::path::PathBuf;
use std::sync::RwLock;

use sweeper_core::env::{RunMode, data_dir, webview_dir};
use tauri::{Emitter, Manager};

/// 起動時に決まり、以後変わらない情報。
pub struct AppState {
    pub mode: RunMode,
    pub data_dir: PathBuf,
    pub log_dir: PathBuf,
    pub scans: scan_commands::ScanRegistry,
    pub settings: RwLock<settings::Settings>,
    pub guards: category_commands::GuardState,
    pub cleanup: cleanup_commands::CleanupState,
    pub uninstall: uninstall_commands::UninstallState,
    pub dev: dev_commands::DevState,
}

/// 書き出し先（対象ユーザーの「ダウンロード」）。別アカウントで昇格していても本人が見つけられる場所（ADR-0012）。
pub fn user_downloads() -> Result<PathBuf, error::CommandError> {
    sweeper_core::user::target()
        .folder(sweeper_core::user::UserFolder::Downloads)
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| error::CommandError::Internal("ダウンロードフォルダが見つかりません".into()))
}

pub fn run() {
    // 権限判定に失敗したら安全側（縮退モード）に倒す
    let mode = RunMode::detect().unwrap_or(RunMode::Limited);
    let data_dir = data_dir(mode).unwrap_or_else(|_| std::env::temp_dir().join("Sweeper"));
    let log_dir = data_dir.join("logs");
    let webview_dir = webview_dir(&data_dir);
    index_store::prepare_data_dir(&data_dir, mode);
    index_store::prepare_webview_dir(&webview_dir, mode);
    let _log_guard = logging::init(&log_dir);
    tracing::info!(?mode, data_dir = %data_dir.display(), webview_dir = %webview_dir.display(), "Sweeper を起動");
    let user = sweeper_core::user::summary();
    tracing::info!(
        target_user = %user.name,
        process_user = %user.process_name,
        other_account = user.other_account,
        "対象ユーザー"
    );
    let user_settings = settings::load(&data_dir);
    let cleanup = cleanup_commands::CleanupState::open(&data_dir, mode).unwrap_or_else(|e| {
        // データ置き場に書けない場合は一時フォルダに逃がす（履歴・隔離の記録は失わないようファイルに残す）
        tracing::error!(error = %e, "ジャーナルを開けないので一時フォルダを使う");
        cleanup_commands::CleanupState::open(&std::env::temp_dir().join("Sweeper"), mode)
            .expect("一時フォルダにもジャーナルを作れない")
    });
    let quarantine_days = user_settings.quarantine_days;
    let guards = category_commands::GuardState::new(sweeper_guard::GuardSettings {
        work_folders: user_settings.work_folders.clone(),
        unprotected: user_settings.unprotected.clone(),
        data_dir: Some(data_dir.clone()),
    });

    tauri::Builder::default()
        // 二重起動したら既存のウィンドウを前に出す（必ず最初に登録する）
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        // 更新の確認は command から行う（公開鍵が無いビルドでは無効）
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(AppState {
            mode,
            data_dir,
            log_dir,
            scans: Default::default(),
            settings: RwLock::new(user_settings),
            guards,
            cleanup,
            uninstall: Default::default(),
            dev: Default::default(),
        })
        .setup(move |app| {
            // メインウィンドウは tauri.conf.json で create: false にしてここで作る。
            // WebView2 のデータ置き場を起動ユーザーのプロファイルではなくデータ置き場の下にするため（ADR-0011）。
            let main = app
                .config()
                .app
                .windows
                .iter()
                .find(|w| w.label == "main")
                .cloned()
                .ok_or("tauri.conf.json にメインウィンドウの設定が無い")?;
            tauri::WebviewWindowBuilder::from_config(app.handle(), &main)?
                .data_directory(webview_dir)
                .build()?;

            // 中断した操作の復帰と期限切れの隔離の削除は、画面を待たせないよう裏で行う
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                let st = handle.state::<AppState>();
                cleanup_commands::startup_maintenance(&st.cleanup, quarantine_days);
            });
            Ok(())
        })
        // 片付けの途中でウィンドウを閉じたら、すぐには閉じず、今の項目を終えて止まってから終了する。
        // （強制終了・停電はジャーナルで次の起動時に確定する。executor::recover）
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle().clone();
                let st = app.state::<AppState>();
                if st.cleanup.is_running() {
                    api.prevent_close();
                    st.cleanup.request_cancel();
                    let _ = app.emit("cleanup-closing", ());
                    std::thread::spawn(move || {
                        let st = app.state::<AppState>();
                        while st.cleanup.is_running() {
                            std::thread::sleep(std::time::Duration::from_millis(200));
                        }
                        app.exit(0);
                    });
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_app_info,
            scan_commands::get_volumes,
            scan_commands::start_scan,
            scan_commands::cancel_scan,
            scan_commands::list_children,
            scan_commands::get_node,
            scan_commands::search_nodes,
            scan_commands::extension_summary,
            scan_commands::get_scan_volume,
            scan_commands::open_in_explorer,
            scan_commands::load_cached_scans,
            category_commands::get_settings,
            category_commands::save_settings,
            category_commands::get_protections,
            category_commands::check_protection,
            category_commands::detect_categories,
            cleanup_commands::build_plan,
            cleanup_commands::execute_plan,
            cleanup_commands::cancel_cleanup,
            cleanup_commands::cleanup_running,
            cleanup_commands::list_operations,
            cleanup_commands::operation_entries,
            cleanup_commands::list_quarantine,
            cleanup_commands::restore_quarantined,
            cleanup_commands::purge_quarantined,
            uninstall_commands::list_apps,
            uninstall_commands::measure_apps,
            uninstall_commands::uninstall_apps,
            uninstall_commands::detect_leftovers,
            uninstall_commands::remove_broken_entry,
            uninstall_commands::export_app_list,
            dev_commands::find_dev_projects,
            dev_commands::list_dev_tools,
            dev_commands::run_dev_tool,
            dev_commands::find_duplicates,
            dev_commands::cancel_duplicates,
            dev_commands::allow_dup_folder,
            system_commands::system_status,
            system_commands::analyze_system,
            system_commands::run_system_action,
            system_commands::undo_system_change,
            release_commands::check_update,
            release_commands::install_update,
            release_commands::export_diagnostics,
        ])
        .run(tauri::generate_context!())
        .expect("Tauri アプリの実行に失敗しました");
}

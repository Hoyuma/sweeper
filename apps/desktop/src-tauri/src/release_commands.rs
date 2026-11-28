//! 配布まわりの command（P7）：更新の確認・適用、診断ログの書き出し。
//!
//! 外部への通信は更新の確認だけ（テレメトリなし。PLAN.md「配布・更新・署名」）。
//! 更新は Tauri の更新用鍵（minisign）で署名されたものだけを受け付ける。公開鍵はビルド時に
//! 環境変数 `SWEEPER_UPDATER_PUBKEY` で埋め込み、無ければ更新機能は無効（開発版・未設定のビルド）。

use std::io::Write;

use serde::Serialize;
use sweeper_core::env::known_folder;
use tauri::State;
use tauri_plugin_updater::UpdaterExt;
use windows::Win32::UI::Shell::FOLDERID_Downloads;

use crate::AppState;
use crate::error::CommandError;

/// ビルド時に埋め込んだ更新用の公開鍵。
pub const UPDATER_PUBKEY: Option<&str> = option_env!("SWEEPER_UPDATER_PUBKEY");

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum UpdateStatus {
    /// このビルドでは更新機能が無効
    Disabled,
    UpToDate,
    Available {
        version: String,
        notes: Option<String>,
    },
}

fn updater(app: &tauri::AppHandle) -> Result<Option<tauri_plugin_updater::Updater>, CommandError> {
    let Some(key) = UPDATER_PUBKEY.filter(|k| !k.trim().is_empty()) else {
        return Ok(None);
    };
    app.updater_builder()
        .pubkey(key)
        .build()
        .map(Some)
        .map_err(|e| CommandError::Internal(e.to_string()))
}

#[tauri::command]
pub async fn check_update(app: tauri::AppHandle) -> Result<UpdateStatus, CommandError> {
    let Some(u) = updater(&app)? else {
        return Ok(UpdateStatus::Disabled);
    };
    match u
        .check()
        .await
        .map_err(|e| CommandError::Internal(e.to_string()))?
    {
        Some(up) => Ok(UpdateStatus::Available {
            version: up.version.clone(),
            notes: up.body.clone(),
        }),
        None => Ok(UpdateStatus::UpToDate),
    }
}

/// 更新をダウンロードして適用し、再起動する（署名を確かめてから）。
#[tauri::command]
pub async fn install_update(app: tauri::AppHandle) -> Result<(), CommandError> {
    let Some(u) = updater(&app)? else {
        return Err(CommandError::InvalidInput(
            "このビルドでは更新機能が無効です".into(),
        ));
    };
    let Some(up) = u
        .check()
        .await
        .map_err(|e| CommandError::Internal(e.to_string()))?
    else {
        return Err(CommandError::InvalidInput("新しい版はありません".into()));
    };
    up.download_and_install(|_, _| {}, || {})
        .await
        .map_err(|e| CommandError::Internal(e.to_string()))?;
    app.restart();
}

/// 診断ログ（ZIP）を「ダウンロード」に書き出し、エクスプローラーで示す。戻り値はパス。
#[tauri::command(async)]
pub fn export_diagnostics(state: State<'_, AppState>) -> Result<String, CommandError> {
    let dir =
        known_folder(&FOLDERID_Downloads).map_err(|e| CommandError::Internal(e.to_string()))?;
    let path = dir.join(format!(
        "sweeper-diagnostics-{}.zip",
        crate::index_store::now_ms()
    ));
    let file =
        std::fs::File::create_new(&path).map_err(|e| CommandError::Internal(e.to_string()))?;
    let summary = diagnostics_summary(&state);
    write_zip(file, &state.log_dir, &summary).map_err(|e| CommandError::Internal(e.to_string()))?;
    if let Ok(p) = sweeper_core::NormalizedPath::new(&path.to_string_lossy()) {
        let _ = crate::scan_commands::explorer_select(&p);
    }
    Ok(path.display().to_string())
}

/// 要約（版・動作モード・設定・最近の操作の種類と結果）。ファイルのパスは入れない。
fn diagnostics_summary(state: &AppState) -> String {
    let ops: Vec<serde_json::Value> = state
        .cleanup
        .journal
        .lock()
        .ok()
        .and_then(|j| j.recent_operations(50).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|o| serde_json::json!({ "kind": o.kind, "status": o.status, "startedAt": o.started_at, "summary": o.summary }))
        .collect();
    let settings = state.settings.read().map(|s| s.clone()).unwrap_or_default();
    serde_json::to_string_pretty(&serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "mode": state.mode,
        "managed": crate::managed::is_managed(),
        "updater": UPDATER_PUBKEY.is_some(),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "settings": {
            "quarantineDays": settings.quarantine_days,
            "includeOtherUsers": settings.include_other_users,
            "quarantineSafeItems": settings.quarantine_safe_items,
            "workFolders": settings.work_folders.len(),
            "unprotected": settings.unprotected.len(),
        },
        "recentOperations": ops,
    }))
    .unwrap_or_default()
}

/// ログ（新しい順に最大 14 ファイル・各 5MB まで）と要約を ZIP に入れる。
fn write_zip(
    file: std::fs::File,
    log_dir: &std::path::Path,
    summary: &str,
) -> zip::result::ZipResult<()> {
    let mut z = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    z.start_file("summary.json", opts)?;
    z.write_all(summary.as_bytes())?;
    let mut logs: Vec<_> = std::fs::read_dir(log_dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("sweeper"))
                .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
                .collect()
        })
        .unwrap_or_default();
    logs.sort_by_key(|l| std::cmp::Reverse(l.0));
    for (_, p) in logs.into_iter().take(14) {
        let Ok(bytes) = std::fs::read(&p) else {
            continue;
        };
        let tail = &bytes[bytes.len().saturating_sub(5 * 1024 * 1024)..];
        let name = format!(
            "logs/{}",
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        );
        z.start_file(name, opts)?;
        z.write_all(tail)?;
    }
    z.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_contains_summary_and_logs() {
        let d = tempfile::tempdir().unwrap();
        let logs = d.path().join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("sweeper.2026-11-29.log"), b"hello log").unwrap();
        std::fs::write(logs.join("other.txt"), b"ignored").unwrap();
        let out = d.path().join("diag.zip");
        write_zip(
            std::fs::File::create(&out).unwrap(),
            &logs,
            "{\"version\":\"x\"}",
        )
        .unwrap();
        let mut z = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let names: Vec<String> = (0..z.len())
            .map(|i| z.by_index(i).unwrap().name().to_owned())
            .collect();
        assert!(names.contains(&"summary.json".to_owned()));
        assert!(names.contains(&"logs/sweeper.2026-11-29.log".to_owned()));
        assert!(!names.iter().any(|n| n.contains("other")));
    }
}

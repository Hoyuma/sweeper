//! システム系の操作の command（P6）。すべて管理者のみ・実行前に復元ポイント・ジャーナルに記録。
//! 設定を変える操作は変更前の値を記録し、履歴から「元に戻す」ができる。

use serde::{Deserialize, Serialize};
use sweeper_actions::restore_point::{self, PointKind, PointResult};
use sweeper_actions::system::{self, Undo, cleanmgr, dism, power, recycle, shadow, vhd};
use sweeper_core::env::RunMode;
use sweeper_journal::{EntryResult, Method, NewEntry, OperationKind, OperationStatus, TargetKind};
use tauri::State;

use crate::AppState;
use crate::error::CommandError;

/// 画面に出すシステムの状態（読み取りのみ）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemStatus {
    pub elevated: bool,
    /// 管理下 PC（ドメイン参加・MDM 登録）。既定ではシステム操作を無効にする（P7）
    pub managed: bool,
    pub system_ops_allowed: bool,
    pub hibernate: power::HibernateState,
    pub hiberfil_bytes: Option<u64>,
    pub pagefile_bytes: Option<u64>,
    pub search_index_bytes: Option<u64>,
    pub shadow_copies: Vec<shadow::ShadowCopy>,
    pub virtual_disks: Vec<vhd::VirtualDisk>,
    pub handlers: Vec<String>,
}

fn file_size(p: &str) -> Option<u64> {
    std::fs::metadata(p).ok().map(|m| m.len())
}

#[tauri::command(async)]
pub fn system_status(state: State<'_, AppState>) -> SystemStatus {
    let elevated = state.mode == RunMode::Elevated;
    let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let program_data =
        std::env::var("ProgramData").unwrap_or_else(|_| format!("{drive}\\ProgramData"));
    let managed = crate::managed::is_managed();
    SystemStatus {
        elevated,
        managed,
        system_ops_allowed: system_ops_allowed(&state),
        hibernate: power::hibernate_state(),
        hiberfil_bytes: file_size(&format!("{drive}\\hiberfil.sys")),
        pagefile_bytes: file_size(&format!("{drive}\\pagefile.sys")),
        search_index_bytes: file_size(&format!(
            "{program_data}\\Microsoft\\Search\\Data\\Applications\\Windows\\Windows.edb"
        )),
        shadow_copies: if elevated {
            shadow::list().unwrap_or_default()
        } else {
            Vec::new()
        },
        virtual_disks: vhd::find(),
        handlers: cleanmgr::handlers(),
    }
}

/// システム操作を許すか：管理者で、管理下 PC なら設定で明示的に許可したときだけ。
pub fn system_ops_allowed(state: &AppState) -> bool {
    state.mode == RunMode::Elevated
        && (!crate::managed::is_managed()
            || state
                .settings
                .read()
                .expect("ロック")
                .allow_system_on_managed)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReservedStorage {
    pub enabled: Option<bool>,
    pub component_store: Option<dism::ComponentStore>,
}

/// 時間のかかる問い合わせ（DISM）。
#[tauri::command(async)]
pub fn analyze_system(state: State<'_, AppState>) -> ReservedStorage {
    if state.mode != RunMode::Elevated {
        return ReservedStorage {
            enabled: None,
            component_store: None,
        };
    }
    ReservedStorage {
        enabled: dism::reserved_storage_enabled().ok(),
        component_store: dism::analyze().ok(),
    }
}

/// 操作の結果（メッセージと、元に戻すための記録）。
type Outcome = Result<(String, Option<Undo>), String>;

/// 実行する操作。
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum SystemAction {
    CleanupHandlers { names: Vec<String> },
    ComponentCleanup,
    EmptyRecycleBin,
    SetHibernate { state: power::HibernateState },
    SetReservedStorage { enabled: bool },
    DeleteOldShadows,
    CompactVhd { path: String },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionResult {
    pub restore_point: Option<PointResult>,
    pub success: bool,
    pub message: String,
    /// 元に戻せる操作なら、その記録の ID
    pub undo_entry: Option<i64>,
}

#[tauri::command(async)]
pub fn run_system_action(
    state: State<'_, AppState>,
    action: SystemAction,
) -> Result<ActionResult, CommandError> {
    if !system_ops_allowed(&state) {
        return Err(CommandError::InvalidInput(
            "システム操作は管理者で、管理下の PC では設定で許可したときだけ実行できます".into(),
        ));
    }
    // 仮想ディスクは検出したものだけ。Docker Desktop が起動中なら断る
    if let SystemAction::CompactVhd { path } = &action {
        if !vhd::find()
            .iter()
            .any(|d| d.path.eq_ignore_ascii_case(path))
        {
            return Err(CommandError::InvalidInput(
                "検出した仮想ディスクではありません".into(),
            ));
        }
        let running = sweeper_actions::processes::running_process_names();
        if running.contains("docker desktop.exe") {
            return Err(CommandError::InvalidInput(
                "Docker Desktop を終了してから実行してください".into(),
            ));
        }
    }
    let known_handlers = cleanmgr::handlers();
    if let SystemAction::CleanupHandlers { names } = &action
        && !names.iter().all(|n| cleanmgr::is_known(n, &known_handlers))
    {
        return Err(CommandError::InvalidInput(
            "未登録のハンドラが含まれています".into(),
        ));
    }

    // 実行する前にジャーナルへ記録する（レビュー指摘）。設定の変更は今の値を「元に戻す」情報として先に残す。
    // ディスクが一杯などで記録できなければ、何も変えずに止める
    let (target, method) = describe(&action);
    let pre_undo = match &action {
        SystemAction::SetHibernate { .. } => Some(Undo::Hibernate {
            previous: power::hibernate_state(),
        }),
        SystemAction::SetReservedStorage { .. } => Some(Undo::ReservedStorage {
            previous_enabled: dism::reserved_storage_enabled()
                .map_err(CommandError::InvalidInput)?,
        }),
        _ => None,
    };
    let (op, entry) = {
        let journal = state.cleanup.journal.lock().expect("ロック");
        let op = journal
            .begin_operation(OperationKind::System)
            .map_err(internal)?;
        let entry = journal
            .add_entry(
                &op,
                &NewEntry {
                    target: &target,
                    target_kind: if method == Method::Setting {
                        TargetKind::Setting
                    } else {
                        TargetKind::Command
                    },
                    method,
                    size_bytes: None,
                    alloc_bytes: None,
                    file_id: None,
                },
            )
            .map_err(internal)?;
        if let Some(u) = &pre_undo {
            let info = serde_json::to_string(u).map_err(internal)?;
            journal
                .set_entry_result(entry, EntryResult::Pending, None, Some(&info))
                .map_err(internal)?;
        }
        (op, entry)
    };

    // ごみ箱以外は実行前に復元ポイント（PLAN.md「安全設計 5」）
    let point = (!matches!(action, SystemAction::EmptyRecycleBin))
        .then(|| restore_point::begin("Sweeper: システムの整理", PointKind::SystemChange));

    let outcome: Outcome = match &action {
        SystemAction::CleanupHandlers { names } => cleanmgr::run_handlers(names).and_then(|o| {
            if o.ok() {
                Ok(("ディスククリーンアップを実行しました".into(), None))
            } else {
                Err(o.error_text())
            }
        }),
        SystemAction::ComponentCleanup => {
            let o = dism::start_component_cleanup();
            if o.ok() {
                Ok(("コンポーネントストアを整理しました".into(), None))
            } else {
                Err(o.error_text())
            }
        }
        SystemAction::EmptyRecycleBin => {
            recycle::empty_all().map(|()| ("ごみ箱を空にしました".into(), None))
        }
        SystemAction::SetHibernate { state: s } => power::set_hibernate(*s)
            .map(|_| ("休止状態の設定を変えました".into(), pre_undo.clone())),
        SystemAction::SetReservedStorage { enabled } => dism::set_reserved_storage(*enabled)
            .map(|_| ("予約済み記憶域の設定を変えました".into(), pre_undo.clone())),
        SystemAction::DeleteOldShadows => shadow::list().and_then(|list| {
            let old = shadow::all_but_newest(list);
            let n = old.len();
            for s in &old {
                shadow::delete(&s.id)?;
            }
            Ok((
                format!("古い復元ポイントを {n} 個削除しました（最新は残しました）"),
                None,
            ))
        }),
        SystemAction::CompactVhd { path } => {
            // WSL を止めてから圧縮する（Docker Desktop は上で確認済み）
            let _ = system::cmd::run(
                &system::cmd::system32("wsl.exe"),
                &["--shutdown"],
                std::time::Duration::from_secs(120),
            );
            vhd::compact(std::path::Path::new(path))
                .map(|(b, a)| (format!("圧縮しました：{b} → {a} バイト"), None))
        }
    };
    if let Some(PointResult::Created { sequence }) = point {
        restore_point::end(sequence);
    }

    // 結果を記録する（「元に戻す」の情報は実行前に書いたものを残す）
    let journal = state.cleanup.journal.lock().expect("ロック");
    let (success, message, undo_entry) = match outcome {
        Ok((msg, undo)) => {
            journal
                .set_entry_result(entry, EntryResult::Done, None, None)
                .map_err(internal)?;
            (true, msg, undo.map(|_| entry))
        }
        Err(e) => {
            journal
                .set_entry_result(entry, EntryResult::Failed, Some(&e), None)
                .map_err(internal)?;
            (false, e, None)
        }
    };
    journal
        .finish_operation(
            &op,
            if success {
                OperationStatus::Completed
            } else {
                OperationStatus::Failed
            },
            None,
        )
        .map_err(internal)?;
    Ok(ActionResult {
        restore_point: point,
        success,
        message,
        undo_entry,
    })
}

/// ジャーナルに書く対象の説明と方法。
fn describe(action: &SystemAction) -> (String, Method) {
    match action {
        SystemAction::CleanupHandlers { names } => {
            (format!("cleanmgr: {}", names.join(", ")), Method::Handler)
        }
        SystemAction::ComponentCleanup => ("DISM /StartComponentCleanup".into(), Method::Command),
        SystemAction::EmptyRecycleBin => ("ごみ箱".into(), Method::Handler),
        SystemAction::SetHibernate { state: s } => {
            (format!("powercfg hibernate {s:?}"), Method::Setting)
        }
        SystemAction::SetReservedStorage { enabled } => (
            format!("予約済み記憶域 {}", if *enabled { "有効" } else { "無効" }),
            Method::Setting,
        ),
        SystemAction::DeleteOldShadows => ("古い復元ポイント".into(), Method::Command),
        SystemAction::CompactVhd { path } => (format!("VHDX 圧縮: {path}"), Method::Command),
    }
}

/// 設定の変更を元に戻す（履歴から）。
#[tauri::command(async)]
pub fn undo_system_change(state: State<'_, AppState>, entry_id: i64) -> Result<(), CommandError> {
    if !system_ops_allowed(&state) {
        return Err(CommandError::InvalidInput(
            "管理者で実行してください".into(),
        ));
    }
    let journal = state.cleanup.journal.lock().expect("ロック");
    let e = journal
        .entry(entry_id)
        .map_err(internal)?
        .filter(|e| e.method == Method::Setting && e.result == EntryResult::Done)
        .ok_or_else(|| CommandError::InvalidInput("元に戻せる設定の変更ではありません".into()))?;
    let undo: Undo = serde_json::from_str(e.restore_info.as_deref().unwrap_or_default())
        .map_err(|_| CommandError::InvalidInput("元に戻す情報がありません".into()))?;
    system::undo(&undo).map_err(CommandError::InvalidInput)?;
    journal
        .set_entry_result(entry_id, EntryResult::Restored, None, None)
        .map_err(internal)?;
    Ok(())
}

fn internal(e: impl std::fmt::Display) -> CommandError {
    CommandError::Internal(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_deserialize_from_frontend_shape() {
        let a: SystemAction =
            serde_json::from_str(r#"{"kind":"setHibernate","state":"reduced"}"#).unwrap();
        assert!(matches!(
            a,
            SystemAction::SetHibernate {
                state: power::HibernateState::Reduced
            }
        ));
        let b: SystemAction =
            serde_json::from_str(r#"{"kind":"cleanupHandlers","names":["Temporary Files"]}"#)
                .unwrap();
        assert!(matches!(b, SystemAction::CleanupHandlers { .. }));
        assert!(serde_json::from_str::<SystemAction>(r#"{"kind":"formatDisk"}"#).is_err());
    }
}

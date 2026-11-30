//! アンインストーラの command（P4）。
//!
//! 画面はアプリの ID だけを渡す。実行するコマンドは Rust 側でレジストリの値から組み立てる。
//! 残骸は検出結果にあるパスだけを片付けリストに入れられ、消すときは P3 の実行エンジンで隔離する。

use std::collections::HashMap;
use std::sync::RwLock;
use std::time::{Duration, UNIX_EPOCH};

use serde::Serialize;
use sweeper_actions::restore_point::{self, PointKind, PointResult};
use sweeper_core::env::{RunMode, known_folder};
use sweeper_core::user::UserFolder;
use sweeper_guard::Verdict;
use sweeper_journal::{EntryResult, Method, NewEntry, OperationKind, OperationStatus, TargetKind};
use sweeper_uninstall::inventory::Source;
use sweeper_uninstall::{
    AppEntry, InstallerKind, Leftover, RunResult, broken, command, export, inventory, leftovers,
    usage,
};
use tauri::ipc::Channel;
use tauri::{Manager, State};
use windows::Win32::UI::Shell::FOLDERID_ProgramData;

use crate::AppState;
use crate::error::CommandError;

/// 1 つのアンインストーラを待つ上限。
const TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(Default)]
pub struct UninstallState {
    apps: RwLock<HashMap<String, AppEntry>>,
    /// 最後に検出した残骸（このパスだけを片付けリストに入れられる）
    leftovers: RwLock<Vec<Leftover>>,
}

impl UninstallState {
    pub fn is_known_leftover(&self, path: &str) -> bool {
        self.leftovers
            .read()
            .expect("ロック")
            .iter()
            .any(|l| l.path.eq_ignore_ascii_case(path))
    }
}

/// 画面に出すアプリ 1 件。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppRow {
    #[serde(flatten)]
    pub app: AppEntry,
    /// 最終使用日（UNIX ミリ秒。分からなければ None）
    pub last_used: Option<i64>,
}

#[tauri::command(async)]
pub fn list_apps(state: State<'_, AppState>) -> Vec<AppRow> {
    let mut apps = inventory::list_win32();
    apps.extend(inventory::list_store());
    let prefetch = if state.mode == RunMode::Elevated {
        known_folder(&windows::Win32::UI::Shell::FOLDERID_Windows)
            .map(|w| usage::prefetch_times(&w.join("Prefetch")))
            .unwrap_or_default()
    } else {
        HashMap::new()
    };
    let rows: Vec<AppRow> = apps
        .into_iter()
        .map(|app| {
            let last_used = app
                .install_location
                .as_deref()
                .and_then(|l| usage::last_used(std::path::Path::new(l), &prefetch))
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64);
            AppRow { app, last_used }
        })
        .collect();
    *state.uninstall.apps.write().expect("ロック") = rows
        .iter()
        .map(|r| (r.app.id.clone(), r.app.clone()))
        .collect();
    rows
}

/// インストール先の実測サイズ（割当）。
#[tauri::command(async)]
pub fn measure_apps(state: State<'_, AppState>, ids: Vec<String>) -> HashMap<String, u64> {
    let apps = state.uninstall.apps.read().expect("ロック").clone();
    ids.into_iter()
        .filter_map(|id| {
            let loc = apps.get(&id)?.install_location.clone()?;
            let p = sweeper_core::NormalizedPath::new(&loc).ok()?;
            // ドライブのルートや Program Files そのものを測らない（壊れた InstallLocation への備え）
            if p.components().count() < 2 {
                return None;
            }
            let scan = sweeper_scan::Scan::new(p);
            Some((id, scan.run().totals.alloc))
        })
        .collect()
}

/// アンインストールの進捗。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum UninstallEvent {
    RestorePoint {
        result: PointResult,
    },
    Started {
        id: String,
        name: String,
        silent: bool,
    },
    Finished {
        id: String,
        result: RunResult,
    },
    Done {
        leftovers: Vec<LeftoverRow>,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftoverRow {
    #[serde(flatten)]
    pub leftover: Leftover,
    pub alloc: u64,
    /// ガードが拒否した理由（Program Files など）。拒否なら選べない
    pub denied: Option<String>,
}

/// まとめてアンインストールする（順番に 1 つずつ）。
#[tauri::command]
pub fn uninstall_apps(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
    on_event: Channel<UninstallEvent>,
) -> Result<(), CommandError> {
    let known = state.uninstall.apps.read().expect("ロック").clone();
    let targets: Vec<AppEntry> =
        ids.iter()
            .map(|id| {
                known.get(id).cloned().ok_or_else(|| {
                    CommandError::InvalidInput(format!("一覧にないアプリです: {id}"))
                })
            })
            .collect::<Result<_, _>>()?;
    // 別アカウントで昇格していると、本人だけのアプリ（HKCU）と Store アプリのアンインストーラは
    // そのアカウントとして動き、ログオン中のユーザーのアプリを正しく消せない（ADR-0012）
    if !sweeper_core::user::target().is_process_user
        && targets
            .iter()
            .any(|a| matches!(a.source, Source::Hkcu | Source::Store))
    {
        return Err(CommandError::InvalidInput(format!(
            "このユーザーだけにインストールされたアプリと Store アプリは、別のアカウント（{}）で昇格しているときはアンインストールできません。Windows の設定（アプリ）から {} として削除してください",
            sweeper_core::user::process().name,
            sweeper_core::user::target().name
        )));
    }
    if targets.iter().any(|a| a.no_remove) {
        return Err(CommandError::InvalidInput(
            "削除できないアプリが含まれています".into(),
        ));
    }
    let elevated = state.mode == RunMode::Elevated;
    std::thread::Builder::new()
        .name("uninstall".into())
        .spawn(move || {
            let st = app.state::<AppState>();
            // アンインストールの前に復元ポイント（PLAN.md「安全設計 5」）
            let point = elevated.then(|| {
                restore_point::begin("Sweeper: アプリのアンインストール", PointKind::Uninstall)
            });
            if let Some(p) = &point {
                let _ = on_event.send(UninstallEvent::RestorePoint { result: p.clone() });
            }
            let mut removed = Vec::new();
            {
                let journal = st.cleanup.journal.lock().expect("ロック");
                let op = journal.begin_operation(OperationKind::Uninstall).ok();
                let mut ok = 0;
                for a in &targets {
                    let cmd = command::build(a);
                    let silent =
                        a.kind == InstallerKind::Store || cmd.as_ref().is_some_and(|c| c.silent);
                    let _ = on_event.send(UninstallEvent::Started {
                        id: a.id.clone(),
                        name: a.name.clone(),
                        silent,
                    });
                    let entry = op.as_ref().and_then(|op| {
                        journal
                            .add_entry(
                                op,
                                &NewEntry {
                                    target: &a.name,
                                    target_kind: TargetKind::App,
                                    method: Method::Uninstall,
                                    size_bytes: a.estimated_size,
                                    alloc_bytes: None,
                                    file_id: Some(&a.id),
                                },
                            )
                            .ok()
                    });
                    let result = if a.kind == InstallerKind::Store {
                        command::remove_store_package(&a.key)
                    } else if let Some(c) = &cmd {
                        command::run(c, TIMEOUT)
                    } else {
                        RunResult::CouldNotStart {
                            message: "アンインストールの方法が分かりません".into(),
                        }
                    };
                    let success = matches!(
                        result,
                        RunResult::Success | RunResult::RebootRequired | RunResult::AlreadyRemoved
                    );
                    if success {
                        ok += 1;
                        removed.push(a.clone());
                    }
                    if let Some(e) = entry {
                        let reason = serde_json::to_string(&result).ok();
                        let _ = journal.set_entry_result(
                            e,
                            if success {
                                EntryResult::Done
                            } else {
                                EntryResult::Failed
                            },
                            reason.as_deref(),
                            None,
                        );
                    }
                    let _ = on_event.send(UninstallEvent::Finished {
                        id: a.id.clone(),
                        result,
                    });
                }
                if let Some(op) = op {
                    let status = if ok == targets.len() {
                        OperationStatus::Completed
                    } else if ok == 0 {
                        OperationStatus::Failed
                    } else {
                        OperationStatus::Partial
                    };
                    let _ = journal.finish_operation(&op, status, None);
                }
            }
            if let Some(PointResult::Created { sequence }) = point {
                restore_point::end(sequence);
            }
            let rows = find_leftovers(&st, &removed);
            let _ = on_event.send(UninstallEvent::Done { leftovers: rows });
        })
        .map_err(|e| CommandError::Internal(e.to_string()))?;
    Ok(())
}

/// 一覧にないアプリの残骸を探す（アンインストール残骸カテゴリ）。
#[tauri::command(async)]
pub fn detect_leftovers(state: State<'_, AppState>) -> Vec<LeftoverRow> {
    find_leftovers(&state, &[])
}

fn find_leftovers(st: &AppState, removed: &[AppEntry]) -> Vec<LeftoverRow> {
    let mut installed = inventory::list_win32();
    installed.extend(inventory::list_store());
    // AppData は対象ユーザー（ログオン中のユーザー。ADR-0012）のもの
    let target = sweeper_core::user::target();
    let roots: Vec<_> = [
        target
            .folder(UserFolder::RoamingAppData)
            .map(std::path::Path::to_path_buf),
        target
            .folder(UserFolder::LocalAppData)
            .map(std::path::Path::to_path_buf),
        known_folder(&FOLDERID_ProgramData).ok(),
    ]
    .into_iter()
    .flatten()
    .collect();
    let found = leftovers::detect(&installed, removed, &roots);
    let guard = st.guards.guard.read().expect("ロック").clone();
    let rows: Vec<LeftoverRow> = found
        .into_iter()
        .map(|l| {
            let denied = match guard.check(&l.path) {
                Verdict::Allow(_) => None,
                Verdict::Deny(r) => Some(r.to_string()),
            };
            let alloc = sweeper_core::NormalizedPath::new(&l.path)
                .map(|p| sweeper_scan::Scan::new(p).run().totals.alloc)
                .unwrap_or(0);
            LeftoverRow {
                leftover: l,
                alloc,
                denied,
            }
        })
        .collect();
    *st.uninstall.leftovers.write().expect("ロック") =
        rows.iter().map(|r| r.leftover.clone()).collect();
    rows
}

/// 壊れた項目を一覧から除く（.reg に書き出してから）。戻り値はバックアップのパス。
#[tauri::command(async)]
pub fn remove_broken_entry(state: State<'_, AppState>, id: String) -> Result<String, CommandError> {
    let app = state
        .uninstall
        .apps
        .read()
        .expect("ロック")
        .get(&id)
        .cloned()
        .ok_or_else(|| CommandError::InvalidInput("一覧にないアプリです".into()))?;
    if !app.broken {
        return Err(CommandError::InvalidInput(
            "壊れた項目ではありません（通常のアンインストールを使ってください）".into(),
        ));
    }
    let backup = broken::remove_entry(
        app.source,
        &app.key,
        &state.data_dir.join("backups"),
        crate::index_store::now_ms(),
    )
    .map_err(|e| CommandError::InvalidInput(e.to_string()))?;
    // ジャーナルに残す（取り消しは .reg を読み込めば戻る）
    let journal = state.cleanup.journal.lock().expect("ロック");
    if let Ok(op) = journal.begin_operation(OperationKind::Uninstall) {
        if let Ok(e) = journal.add_entry(
            &op,
            &NewEntry {
                target: &app.name,
                target_kind: TargetKind::Registry,
                method: Method::Delete,
                size_bytes: None,
                alloc_bytes: None,
                file_id: Some(&app.id),
            },
        ) {
            let info = serde_json::json!({ "backup": backup.display().to_string() }).to_string();
            let _ = journal.set_entry_result(e, EntryResult::Done, None, Some(&info));
        }
        let _ = journal.finish_operation(&op, OperationStatus::Completed, None);
    }
    state.uninstall.apps.write().expect("ロック").remove(&id);
    Ok(backup.display().to_string())
}

/// 再インストール用のリストを「ダウンロード」に書き出し、エクスプローラーで示す。
#[tauri::command(async)]
pub fn export_app_list(state: State<'_, AppState>, format: String) -> Result<String, CommandError> {
    let apps: Vec<AppEntry> = {
        let mut v: Vec<_> = state
            .uninstall
            .apps
            .read()
            .expect("ロック")
            .values()
            .cloned()
            .collect();
        v.sort_by_key(|a| a.name.to_lowercase());
        v
    };
    let (text, ext) = match format.as_str() {
        "csv" => (export::to_csv(&apps), "csv"),
        _ => (export::to_json(&apps), "json"),
    };
    let dir = crate::user_downloads()?;
    let stamp = crate::index_store::now_ms();
    let path = dir.join(format!("sweeper-apps-{stamp}.{ext}"));
    // 新しいファイルだけを作る（既存のファイルは上書きしない）
    let mut f =
        std::fs::File::create_new(&path).map_err(|e| CommandError::Internal(e.to_string()))?;
    std::io::Write::write_all(&mut f, text.as_bytes())
        .map_err(|e| CommandError::Internal(e.to_string()))?;
    if let Ok(p) = sweeper_core::NormalizedPath::new(&path.to_string_lossy()) {
        let _ = crate::scan_commands::explorer_select(&p);
    }
    Ok(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leftover_registry_only_accepts_detected_paths() {
        let st = UninstallState::default();
        *st.leftovers.write().unwrap() = vec![Leftover {
            path: r"C:\Users\a\AppData\Roaming\FooEditor".into(),
            confidence: sweeper_uninstall::Confidence::High,
            app: Some("Foo Editor".into()),
            reason: "x".into(),
        }];
        assert!(st.is_known_leftover(r"c:\users\a\appdata\roaming\fooeditor"));
        assert!(!st.is_known_leftover(r"C:\Users\a\Documents"));
    }

    #[test]
    fn app_row_serializes_flat() {
        let row = AppRow {
            app: AppEntry {
                id: "reg:hkcu:x".into(),
                name: "X".into(),
                publisher: String::new(),
                version: String::new(),
                install_location: None,
                uninstall_string: None,
                quiet_uninstall_string: None,
                estimated_size: Some(1024),
                install_date: None,
                kind: InstallerKind::Nsis,
                silent: true,
                source: sweeper_uninstall::Source::Hkcu,
                key: "x".into(),
                no_remove: false,
                broken: false,
            },
            last_used: None,
        };
        let v = serde_json::to_value(row).unwrap();
        assert_eq!(v["id"], "reg:hkcu:x");
        assert_eq!(v["kind"], "nsis");
        assert!(v["lastUsed"].is_null());
    }
}

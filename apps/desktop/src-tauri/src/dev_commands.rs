//! 開発キャッシュと重複ファイルの command（P5）。
//!
//! どちらも検出はインデックスから、削除は片付けリスト（P3 の実行エンジン）経由。
//! 開発ツールの公式コマンドは外部ツールが実行し、出力をジャーナルに残す。

use std::sync::RwLock;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde::Serialize;
use sweeper_core::Risk;
use sweeper_core::user::{self, UserFolder};
use sweeper_devcache::{DevProject, Tool, ToolOutput, catalog, find_on_path, find_projects, tools};
use sweeper_dupes::{Counters, DupGroup, HashCache, Options, Progress};
use sweeper_journal::{EntryResult, Method, NewEntry, OperationKind, OperationStatus, TargetKind};
use tauri::ipc::Channel;
use tauri::{Manager, State};

use crate::AppState;
use crate::error::CommandError;

#[derive(Default)]
pub struct DevState {
    projects: RwLock<Vec<DevProject>>,
    groups: RwLock<Vec<DupGroup>>,
    counters: std::sync::Arc<Counters>,
}

impl DevState {
    /// 開発キャッシュの検出結果にあるか（安全度も返す）。
    pub fn dev_project(&self, path: &str) -> Option<Risk> {
        self.projects
            .read()
            .expect("ロック")
            .iter()
            .find(|p| p.path.eq_ignore_ascii_case(path))
            .map(|p| p.risk)
    }

    /// 重複グループの大きさ（`path` がそのグループの一員でなければ None）。
    pub fn dup_group_size(&self, hash: &str, path: &str) -> Option<usize> {
        let groups = self.groups.read().expect("ロック");
        let g = groups.iter().find(|g| g.hash == hash)?;
        g.files
            .iter()
            .any(|f| f.path.eq_ignore_ascii_case(path))
            .then_some(g.files.len())
    }
}

// ---- 開発キャッシュ ----

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DevProjectRow {
    #[serde(flatten)]
    pub project: DevProject,
    pub preselect: bool,
}

/// スキャン済みのドライブから、プロジェクトの再生成物を探す。
#[tauri::command(async)]
pub fn find_dev_projects(state: State<'_, AppState>) -> Vec<DevProjectRow> {
    let mut all = Vec::new();
    for scan in state.scans.all() {
        let ix = scan.index().read().expect("ロック");
        all.extend(find_projects(&ix));
    }
    all.sort_by_key(|p| p.last_modified);
    *state.dev.projects.write().expect("ロック") = all.clone();
    let now = crate::index_store::now_ms();
    all.into_iter()
        .map(|p| DevProjectRow {
            preselect: sweeper_devcache::projects::preselect(&p, now, 30),
            project: p,
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolRow {
    #[serde(flatten)]
    pub tool: Tool,
    pub installed: bool,
    /// 実行の前提（Docker ならエンジンが動いていること）を満たすか。未インストールなら false
    pub ready: bool,
    /// キャッシュの場所の実測（測れないものは None）
    pub cache_bytes: Option<u64>,
}

/// 前提確認の時間切れ。Docker のエンジンが止まっていればすぐ失敗するので短くてよい
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

#[tauri::command(async)]
pub fn list_dev_tools() -> Vec<ToolRow> {
    // 同じ確認（docker version）を何度も走らせない
    let mut probed: std::collections::HashMap<(&str, &[&str]), bool> = Default::default();
    catalog()
        .into_iter()
        .map(|tool| {
            let exe = find_on_path(tool.exe);
            let installed = exe.is_some();
            let ready = exe.as_deref().is_some_and(|exe| {
                *probed
                    .entry((tool.exe, tool.probe))
                    .or_insert_with(|| tools::probe_ok(exe, tool.probe, PROBE_TIMEOUT))
            });
            let cache_bytes = (!tool.cache_paths.is_empty()).then(|| {
                tool.cache_paths
                    .iter()
                    .filter_map(|p| expand_env(p))
                    .filter_map(|p| sweeper_core::NormalizedPath::new(&p).ok())
                    .filter(|p| std::path::Path::new(p.as_str()).is_dir())
                    .map(|p| sweeper_scan::Scan::new(p).run().totals.alloc)
                    .sum()
            });
            ToolRow {
                tool,
                installed,
                ready,
                cache_bytes,
            }
        })
        .collect()
}

/// `%LOCALAPPDATA%` などを対象ユーザー（ログオン中のユーザー。ADR-0012）の値で展開する。
fn expand_env(p: &str) -> Option<String> {
    user::expand(p, user::target().vars())
}

/// 開発ツールの公式な掃除コマンドを実行する（実行内容と出力はジャーナルに残す）。
#[tauri::command(async)]
pub fn run_dev_tool(state: State<'_, AppState>, id: String) -> Result<ToolOutput, CommandError> {
    let tool = catalog()
        .into_iter()
        .find(|t| t.id == id)
        .ok_or_else(|| CommandError::InvalidInput(format!("不明なツール: {id}")))?;
    // 別アカウントで昇格していると、コマンドはそのアカウントとして動き、ログオン中のユーザーの
    // キャッシュではなく別人のものに作用する（ADR-0012）
    if !user::target().is_process_user {
        return Err(CommandError::InvalidInput(format!(
            "{} の掃除コマンドは、別のアカウント（{}）で昇格しているときは実行できません。{} として管理者権限なしで起動したターミナルから実行してください",
            tool.name,
            user::process().name,
            user::target().name
        )));
    }
    let exe = find_on_path(tool.exe)
        .ok_or_else(|| CommandError::InvalidInput(format!("{} が見つかりません", tool.exe)))?;
    // 前提を満たさないなら掃除コマンドを動かさない（一覧を開いた後にエンジンが止まった場合など）
    if !tools::probe_ok(&exe, tool.probe, PROBE_TIMEOUT) {
        return Err(CommandError::InvalidInput(format!(
            "{} の実行の前提を満たしていません（Docker なら Docker Desktop を起動してください）",
            tool.name
        )));
    }
    let journal = state.cleanup.journal.lock().expect("ロック");
    let op = journal
        .begin_operation(OperationKind::Cleanup)
        .map_err(internal)?;
    let target = format!("{} {}", tool.exe, tool.args.join(" "));
    let entry = journal
        .add_entry(
            &op,
            &NewEntry {
                target: &target,
                target_kind: TargetKind::Command,
                method: Method::Command,
                size_bytes: None,
                alloc_bytes: None,
                file_id: None,
            },
        )
        .map_err(internal)?;
    drop(journal);
    let out = tools::run(&exe, tool.args, Duration::from_secs(30 * 60));
    let journal = state.cleanup.journal.lock().expect("ロック");
    let info = serde_json::to_string(&out).ok();
    journal
        .set_entry_result(
            entry,
            if out.success {
                EntryResult::Done
            } else {
                EntryResult::Failed
            },
            (!out.success).then_some("コマンドが失敗しました"),
            info.as_deref(),
        )
        .map_err(internal)?;
    journal
        .finish_operation(
            &op,
            if out.success {
                OperationStatus::Completed
            } else {
                OperationStatus::Failed
            },
            None,
        )
        .map_err(internal)?;
    Ok(out)
}

// ---- 重複ファイル ----

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum DupEvent {
    Progress(Progress),
    Done { groups: Vec<DupGroup> },
}

/// スキャン済みのドライブで重複を探す。
#[tauri::command]
pub fn find_duplicates(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    scan_id: u32,
    min_size: u64,
    on_event: Channel<DupEvent>,
) -> Result<(), CommandError> {
    let scan = state.scans.get(scan_id)?;
    let serial = state.scans.volume_serial(scan_id).unwrap_or(0);
    let data_dir = state.data_dir.clone();
    std::thread::Builder::new()
        .name("duplicates".into())
        .spawn(move || {
            let st = app.state::<AppState>();
            let counters = st.dev.counters.clone();
            counters.cancel.store(false, Ordering::Relaxed);
            for c in [
                &counters.stage,
                &counters.candidates,
                &counters.hashed,
                &counters.hashed_bytes,
            ] {
                c.store(0, Ordering::Relaxed);
            }
            let guard = st.guards.guard.read().expect("ロック").clone();
            let cache = HashCache::open(data_dir.join("hashcache.db")).ok();
            let root = scan.index().read().expect("ロック").root_path().clone();
            let letter = root.root().chars().next().unwrap_or('C');
            let threads = match sweeper_dupes::has_seek_penalty(letter) {
                Some(true) => 1,
                _ => 8,
            };
            let opts = Options {
                min_size: min_size.max(4096),
                threads,
                downloads: user::target()
                    .folder(UserFolder::Downloads)
                    .and_then(|p| sweeper_core::NormalizedPath::new(&p.to_string_lossy()).ok()),
                allowed: st.settings.read().expect("ロック").dup_allowed(),
            };
            let worker = {
                let counters = counters.clone();
                let scan = scan.clone();
                std::thread::spawn(move || {
                    let ix = scan.index().read().expect("ロック");
                    sweeper_dupes::find(&ix, &guard, cache.as_ref(), serial, &opts, &counters)
                })
            };
            while !worker.is_finished() {
                let _ = on_event.send(DupEvent::Progress(counters.snapshot()));
                std::thread::sleep(Duration::from_millis(200));
            }
            let groups = worker.join().unwrap_or_default();
            *st.dev.groups.write().expect("ロック") = groups.clone();
            let _ = on_event.send(DupEvent::Done { groups });
        })
        .map_err(|e| CommandError::Internal(e.to_string()))?;
    Ok(())
}

#[tauri::command]
pub fn cancel_duplicates(state: State<'_, AppState>) {
    state.dev.counters.cancel.store(true, Ordering::Relaxed);
}

/// 重複の削除を許可するフォルダを 1 つ足した結果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AllowDupFolderResult {
    pub settings: crate::settings::Settings,
    /// 保護の状態を付け直した重複グループ
    pub groups: Vec<DupGroup>,
}

/// 重複の削除を許可するフォルダを足す（ADR-0010）。設定の読み・足し・保存を書き込みロックの中で行うので、
/// 続けて許可しても前の許可が消えない（レビュー指摘）。保護の状態はガードの重複用の判定で付け直す。
#[tauri::command]
pub fn allow_dup_folder(
    state: State<'_, AppState>,
    folder: String,
) -> Result<AllowDupFolderResult, CommandError> {
    let settings = {
        let mut cur = state.settings.write().expect("ロック");
        let mut next = cur.clone();
        next.dup_allowed_folders.push(folder.clone());
        let next = next.sanitized();
        if !next
            .dup_allowed_folders
            .iter()
            .any(|f| f.eq_ignore_ascii_case(&folder))
        {
            return Err(CommandError::Internal(format!(
                "このフォルダは許可できません（ドライブ直下や不正なパス）: {folder}"
            )));
        }
        crate::settings::save(&state.data_dir, &next)
            .map_err(|e| CommandError::Internal(e.to_string()))?;
        *cur = next.clone();
        next
    };
    let guard = state.guards.guard.read().expect("ロック").clone();
    let groups = {
        let mut groups = state.dev.groups.write().expect("ロック");
        sweeper_dupes::refresh_allowed(&mut groups, &guard, &settings.dup_allowed());
        groups.clone()
    };
    Ok(AllowDupFolderResult { settings, groups })
}

fn internal(e: impl std::fmt::Display) -> CommandError {
    CommandError::Internal(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dup_group_membership_and_dev_lookup() {
        let st = DevState::default();
        *st.groups.write().unwrap() = vec![DupGroup {
            hash: "h1".into(),
            size: 10,
            wasted: 10,
            files: vec![
                sweeper_dupes::DupFile {
                    path: r"C:\a".into(),
                    modified: None,
                    protected: false,
                    allowed: false,
                    in_downloads: false,
                },
                sweeper_dupes::DupFile {
                    path: r"C:\b".into(),
                    modified: None,
                    protected: false,
                    allowed: false,
                    in_downloads: false,
                },
            ],
        }];
        assert_eq!(st.dup_group_size("h1", r"c:\A"), Some(2));
        assert_eq!(st.dup_group_size("h1", r"C:\x"), None);
        assert_eq!(st.dup_group_size("nope", r"C:\a"), None);
        assert!(st.dev_project(r"C:\p\node_modules").is_none());
    }

    #[test]
    fn env_expansion() {
        let windir = std::env::var("WINDIR").unwrap();
        assert_eq!(expand_env("%WINDIR%\\x").unwrap(), format!("{windir}\\x"));
        assert!(expand_env("%NOPE_SWEEPER_VAR%").is_none());
    }
}

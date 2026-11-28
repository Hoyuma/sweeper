//! 片付けの実行（P3）：実行計画の作成・実行、履歴、隔離の復元と完全削除。
//!
//! 画面からは「どのルールのどのパスか」「どのスキャンのどのノードか」だけを受け取り、
//! 実際に消す対象は必ず Rust 側でガードを通して決める。

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sweeper_actions::executor::{Action, ItemProgress, PlanItem, RunSummary, execute, recover};
use sweeper_actions::{Location, QuarantineStore, RestoreInfo};
use sweeper_core::NormalizedPath;
use sweeper_core::env::RunMode;
use sweeper_guard::Verdict;
use sweeper_journal::{
    EntryResult, Journal, Method, NewEntry, OperationKind, OperationStatus, TargetKind,
};
use sweeper_rules::Method as RuleMethod;
use tauri::ipc::Channel;
use tauri::{Manager, State};

use crate::AppState;
use crate::error::CommandError;

/// 実行エンジンまわりの状態。
pub struct CleanupState {
    pub journal: Mutex<Journal>,
    pub store: QuarantineStore,
    plans: Mutex<HashMap<u32, Vec<PlanItem>>>,
    next_plan: Mutex<u32>,
    cancel: Arc<AtomicBool>,
    /// 片付けを実行中か。同時に二つ走らせない（キャンセルの合図を上書きしないため）
    running: Arc<AtomicBool>,
}

/// 実行中の印。Drop で外れるので、スレッドがどう終わっても残らない。
struct RunningGuard(Arc<AtomicBool>);

impl RunningGuard {
    /// 実行中でなければ印を付けて返す。実行中なら None。
    fn try_begin(flag: &Arc<AtomicBool>) -> Option<Self> {
        flag.compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .ok()
        .map(|_| Self(Arc::clone(flag)))
    }
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

impl CleanupState {
    pub fn open(data_dir: &std::path::Path, mode: RunMode) -> Result<Self, String> {
        std::fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
        let journal = Journal::open(data_dir.join("journal.db")).map_err(|e| e.to_string())?;
        // 管理者は対象と同じボリュームの $SweeperQuarantine（ACL を管理者だけに）。
        // 縮退モードはボリューム直下に作れないので、データ置き場の中（同じボリュームのものだけ隔離できる）
        let store = match mode {
            RunMode::Elevated => QuarantineStore::new(Location::PerVolume, true),
            RunMode::Limited => {
                QuarantineStore::new(Location::Fixed(data_dir.join("Quarantine")), false)
            }
        };
        Ok(Self {
            journal: Mutex::new(journal),
            store,
            plans: Mutex::new(HashMap::new()),
            next_plan: Mutex::new(0),
            cancel: Arc::new(AtomicBool::new(false)),
            running: Arc::new(AtomicBool::new(false)),
        })
    }

    #[cfg(test)]
    pub fn in_memory(quarantine: std::path::PathBuf) -> Self {
        Self {
            journal: Mutex::new(Journal::open_in_memory().unwrap()),
            store: QuarantineStore::new(Location::Fixed(quarantine), false),
            plans: Mutex::new(HashMap::new()),
            next_plan: Mutex::new(0),
            cancel: Arc::new(AtomicBool::new(false)),
            running: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl CleanupState {
    /// 片付けを実行中か。
    pub fn is_running(&self) -> bool {
        self.running.load(std::sync::atomic::Ordering::Acquire)
    }

    /// 実行中の片付けに止まるよう合図する（今の項目を終えたところで止まる）。
    pub fn request_cancel(&self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// 起動時の処理：中断した操作の復帰と、期限切れの隔離の完全削除。
pub fn startup_maintenance(state: &CleanupState, quarantine_days: u32) {
    let journal = state.journal.lock().expect("ロック");
    match recover(&journal, &state.store) {
        Ok(0) => {}
        Ok(n) => tracing::warn!(n, "中断した記録を確定した"),
        Err(e) => tracing::error!(error = %e, "ジャーナルの復帰に失敗"),
    }
    let now = crate::index_store::now_ms();
    let limit = i64::from(quarantine_days) * 86_400_000;
    match purge_where(&journal, &state.store, |info| {
        now - info.quarantined_at >= limit
    }) {
        Ok((0, _)) => {}
        Ok((n, freed)) => tracing::info!(n, freed, "期限切れの隔離を完全に削除した"),
        Err(e) => tracing::error!(error = %e, "期限切れの隔離の削除に失敗"),
    }
}

/// 条件に合う隔離を完全に削除する。（件数, 解放量）
fn purge_where(
    journal: &Journal,
    store: &QuarantineStore,
    pred: impl Fn(&RestoreInfo) -> bool,
) -> Result<(usize, u64), sweeper_journal::JournalError> {
    let targets: Vec<_> = journal
        .entries_with(Method::Quarantine, EntryResult::Done)?
        .into_iter()
        .filter_map(|e| {
            let info: RestoreInfo = serde_json::from_str(e.restore_info.as_deref()?).ok()?;
            pred(&info).then_some((e, info))
        })
        .collect();
    if targets.is_empty() {
        return Ok((0, 0));
    }
    let op = journal.begin_operation(OperationKind::Purge)?;
    let (mut n, mut freed) = (0, 0);
    for (e, info) in &targets {
        let pe = journal.add_entry(
            &op,
            &NewEntry {
                target: &info.original,
                target_kind: if info.is_dir {
                    TargetKind::Dir
                } else {
                    TargetKind::File
                },
                method: Method::Delete,
                size_bytes: Some(info.size),
                alloc_bytes: Some(info.alloc),
                file_id: e.file_id.as_deref(),
            },
        )?;
        match store.purge(info) {
            // 隔離先から本当に消えたときだけ「完全削除済み」にする（使用中などで残ったら隔離中のまま）
            Ok(r) if !std::path::Path::new(&info.stored).exists() => {
                n += 1;
                freed += info.alloc.max(r.freed);
                journal.set_entry_result(e.id, EntryResult::Purged, None, None)?;
                journal.set_entry_result(pe, EntryResult::Done, None, None)?;
            }
            Ok(r) => {
                let reason = format!(
                    "一部を消せなかったため隔離中のまま（{} 件残り）",
                    r.skipped.max(1)
                );
                journal.set_entry_result(pe, EntryResult::Failed, Some(&reason), None)?;
            }
            Err(err) => {
                journal.set_entry_result(pe, EntryResult::Failed, Some(&err.to_string()), None)?;
            }
        }
    }
    let status = if n == targets.len() {
        OperationStatus::Completed
    } else {
        OperationStatus::Partial
    };
    journal.finish_operation(
        &op,
        status,
        Some(&format!(r#"{{"purged":{n},"freed":{freed}}}"#)),
    )?;
    Ok((n, freed))
}

/// 画面からの「片付けリストに入れたもの」1 件。
#[derive(Debug, Clone, Deserialize)]
// rename_all はバリアント名（kind の値）だけに効く。中のフィールド（ruleId 等）は
// rename_all_fields が無いと snake_case のままになり、画面から送った値を読めない。
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum CartEntry {
    /// カテゴリ検出の項目（ルール ID とパス）
    Rule { rule_id: String, path: String },
    /// 容量の内訳から手で選んだもの（必ず隔離）
    Manual { scan_id: u32, node_id: u32 },
    /// アンインストール残骸（検出結果にあるパスだけ。必ず隔離）
    Leftover { path: String },
    /// 開発キャッシュ（検出結果にあるパスだけ。安全なものは削除、要確認は隔離）
    Dev { path: String },
    /// 重複ファイル（検出結果のグループの一員だけ。必ず隔離。グループの全部は選べない）
    Duplicate { hash: String, path: String },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanRow {
    pub path: String,
    /// "delete" | "deleteContents" | "quarantine"
    pub action: &'static str,
    pub alloc: u64,
    pub source: String,
    pub requires_closed: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Rejected {
    pub path: String,
    pub reason: String,
}

/// 実行計画（確認画面）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanView {
    pub id: u32,
    pub items: Vec<PlanRow>,
    pub rejected: Vec<Rejected>,
    pub delete_bytes: u64,
    pub quarantine_bytes: u64,
    /// 今起動していて、実行前に終了が必要なアプリ
    pub running_apps: Vec<String>,
}

fn action_name(a: &Action) -> &'static str {
    match a {
        Action::Delete => "delete",
        Action::DeleteContents { .. } => "deleteContents",
        Action::Quarantine => "quarantine",
    }
}

/// 片付けリストから実行計画を作る（ここで 1 回目のガード判定と同一性の記録を行う）。
#[tauri::command(async)]
pub fn build_plan(
    state: State<'_, AppState>,
    entries: Vec<CartEntry>,
) -> Result<PlanView, CommandError> {
    let guard = state.guards.guard.read().expect("ロック").clone();
    let detection = state.guards.last.read().expect("ロック").clone();
    let (quarantine_safe, dup_allowed) = {
        let st = state.settings.read().expect("ロック");
        (st.quarantine_safe_items, st.dup_allowed())
    };
    let rules = sweeper_rules::builtin_rules();
    let mut items = Vec::new();
    let mut rejected = Vec::new();

    // 重複：グループごとの選択数を数え、全部を選んだグループは丸ごと拒否する（必ず 1 つ残す）
    let mut dup_counts: HashMap<String, usize> = HashMap::new();
    for e in &entries {
        if let CartEntry::Duplicate { hash, .. } = e {
            *dup_counts.entry(hash.clone()).or_default() += 1;
        }
    }

    for e in entries {
        let (path, action, requires_closed, reboot_ok, source) = match e {
            CartEntry::Rule { rule_id, path } => {
                // 検出結果にあるもの（＝ルールに一致し、ガードが許したもの）だけを受け付ける
                let known = detection.as_ref().is_some_and(|d| {
                    d.items
                        .iter()
                        .any(|i| i.rule_id == rule_id && i.path == path && i.denied.is_none())
                });
                let rule = rules.iter().find(|r| r.id == rule_id);
                let (Some(rule), true) = (rule, known) else {
                    rejected.push(Rejected {
                        path,
                        reason: "検出結果にない項目です（再検出してください）".into(),
                    });
                    continue;
                };
                let cutoff = cutoff_filetime(rule.min_age_hours);
                let action = match &rule.method {
                    RuleMethod::DeleteContents if quarantine_safe => {
                        // 安全なものも隔離する設定：中身の 1 階層目を 1 件ずつ隔離する
                        for child in top_level_children(&path, cutoff) {
                            push_item(
                                &guard,
                                &child,
                                Action::Quarantine,
                                rule.requires_closed.clone(),
                                false,
                                rule.id.clone(),
                                &mut items,
                                &mut rejected,
                            );
                        }
                        continue;
                    }
                    RuleMethod::DeleteContents => Action::DeleteContents { cutoff },
                    RuleMethod::DeleteDir if quarantine_safe => Action::Quarantine,
                    RuleMethod::DeleteDir => Action::Delete,
                    RuleMethod::Quarantine => Action::Quarantine,
                    RuleMethod::Handler(_) => {
                        rejected.push(Rejected {
                            path,
                            reason: "Windows 標準の方法で消すもの（システム画面から実行）".into(),
                        });
                        continue;
                    }
                };
                (
                    path,
                    action,
                    rule.requires_closed.clone(),
                    rule.reboot_ok,
                    rule.id.clone(),
                )
            }
            CartEntry::Dev { path } => {
                let Some(risk) = state.dev.dev_project(&path) else {
                    rejected.push(Rejected {
                        path,
                        reason: "開発キャッシュの検出結果にない項目です（再検出してください）"
                            .into(),
                    });
                    continue;
                };
                let action = if risk == sweeper_core::Risk::Safe && !quarantine_safe {
                    Action::Delete
                } else {
                    Action::Quarantine
                };
                (path, action, vec![], false, "dev".into())
            }
            CartEntry::Duplicate { hash, path } => {
                let Some(size) = state.dev.dup_group_size(&hash, &path) else {
                    rejected.push(Rejected {
                        path,
                        reason: "重複の検出結果にない項目です（再検出してください）".into(),
                    });
                    continue;
                };
                let selected = dup_counts.get(&hash).copied().unwrap_or(0);
                if !sweeper_dupes::validate_selection(size, selected) {
                    rejected.push(Rejected {
                        path,
                        reason:
                            "同じ中身のファイルを全部消すことはできません（1 つは残してください）"
                                .into(),
                    });
                    continue;
                }
                // 重複は許可フォルダの中なら既定保護でも隔離できる（ADR-0010）
                push_item_with(
                    &guard,
                    &dup_allowed,
                    &path,
                    Action::Quarantine,
                    vec![],
                    false,
                    "duplicate".into(),
                    &mut items,
                    &mut rejected,
                );
                continue;
            }
            CartEntry::Leftover { path } => {
                if !state.uninstall.is_known_leftover(&path) {
                    rejected.push(Rejected {
                        path,
                        reason: "残骸の検出結果にない項目です（再検出してください）".into(),
                    });
                    continue;
                }
                (path, Action::Quarantine, vec![], false, "leftover".into())
            }
            CartEntry::Manual { scan_id, node_id } => {
                let scan = state.scans.get(scan_id)?;
                let ix = scan.index().read().expect("ロック");
                if !ix.contains(node_id) {
                    return Err(CommandError::UnknownNode(node_id));
                }
                (
                    ix.path(node_id).as_str().to_owned(),
                    Action::Quarantine,
                    vec![],
                    false,
                    "manual".into(),
                )
            }
        };
        push_item(
            &guard,
            &path,
            action,
            requires_closed,
            reboot_ok,
            source,
            &mut items,
            &mut rejected,
        );
    }

    let running = sweeper_actions::processes::running_process_names();
    let mut running_apps: Vec<String> = items
        .iter()
        .flat_map(|i| sweeper_actions::processes::running_among(&i.requires_closed, &running))
        .collect();
    running_apps.sort();
    running_apps.dedup();

    let view = PlanView {
        id: 0,
        items: items
            .iter()
            .map(|i| PlanRow {
                path: i.path.clone(),
                action: action_name(&i.action),
                alloc: i.alloc,
                source: i.source.clone(),
                requires_closed: i.requires_closed.clone(),
            })
            .collect(),
        rejected,
        delete_bytes: items
            .iter()
            .filter(|i| !matches!(i.action, Action::Quarantine))
            .map(|i| i.alloc)
            .sum(),
        quarantine_bytes: items
            .iter()
            .filter(|i| matches!(i.action, Action::Quarantine))
            .map(|i| i.alloc)
            .sum(),
        running_apps,
    };
    let id = {
        let mut n = state.cleanup.next_plan.lock().expect("ロック");
        *n += 1;
        *n
    };
    state
        .cleanup
        .plans
        .lock()
        .expect("ロック")
        .insert(id, items);
    Ok(PlanView { id, ..view })
}

#[allow(clippy::too_many_arguments)]
fn push_item(
    guard: &sweeper_guard::Guard,
    path: &str,
    action: Action,
    requires_closed: Vec<String>,
    reboot_ok: bool,
    source: String,
    items: &mut Vec<PlanItem>,
    rejected: &mut Vec<Rejected>,
) {
    push_item_with(
        guard,
        &[],
        path,
        action,
        requires_closed,
        reboot_ok,
        source,
        items,
        rejected,
    );
}

/// `dup_allowed` が空でなければ重複用の判定（[`sweeper_guard::Guard::check_duplicate`]）を使う。
#[allow(clippy::too_many_arguments)]
fn push_item_with(
    guard: &sweeper_guard::Guard,
    dup_allowed: &[NormalizedPath],
    path: &str,
    action: Action,
    requires_closed: Vec<String>,
    reboot_ok: bool,
    source: String,
    items: &mut Vec<PlanItem>,
    rejected: &mut Vec<Rejected>,
) {
    match guard.check_duplicate(path, dup_allowed) {
        Verdict::Allow(g) => {
            // 中身を消す場合の大きさは、フォルダ自体の割当ではなく配下の合計
            let alloc = if matches!(action, Action::DeleteContents { .. }) || g.is_dir() {
                measure_dir(g.path())
            } else {
                g.identity().alloc
            };
            items.push(PlanItem {
                path: g.path().as_str().to_owned(),
                action,
                expected: *g.identity(),
                alloc,
                requires_closed,
                reboot_ok,
                source,
                // 実行直前の再検証でも同じ許可を使えるよう、当てはまった許可フォルダだけを持たせる
                dup_allowed: dup_allowed
                    .iter()
                    .filter(|a| sweeper_guard::dup_allowed(g.path(), std::slice::from_ref(a)))
                    .map(|a| a.as_str().to_owned())
                    .collect(),
            });
        }
        Verdict::Deny(r) => rejected.push(Rejected {
            path: path.to_owned(),
            reason: r.to_string(),
        }),
    }
}

fn measure_dir(p: &NormalizedPath) -> u64 {
    let scan = sweeper_scan::Scan::new(p.clone());
    scan.run().totals.alloc
}

fn top_level_children(path: &str, cutoff: Option<i64>) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    rd.flatten()
        .filter(|e| {
            use std::os::windows::fs::MetadataExt;
            let Some(c) = cutoff else {
                return true;
            };
            let Ok(m) = std::fs::symlink_metadata(e.path()) else {
                return false;
            };
            if (m.last_write_time() as i64) > c {
                return false;
            }
            // フォルダは配下のファイルが 1 つでも新しければ丸ごとは隔離しない
            // （既存ファイルの更新では親フォルダの更新日時は変わらないため。レビュー指摘）
            if m.is_dir() && m.file_attributes() & 0x400 == 0 {
                return newest_modified(&e.path()).is_none_or(|t| t <= c);
            }
            true
        })
        .map(|e| e.path().display().to_string())
        .collect()
}

/// 配下で最も新しい更新日時（FILETIME）。リンクは辿らない。
fn newest_modified(dir: &std::path::Path) -> Option<i64> {
    let p = NormalizedPath::new(&dir.to_string_lossy()).ok()?;
    let scan = sweeper_scan::Scan::new(p);
    scan.run();
    let ix = scan.index().read().ok()?;
    (1..ix.len() as u32).map(|i| ix.modified(i)).max()
}

fn cutoff_filetime(hours: u32) -> Option<i64> {
    if hours == 0 {
        return None;
    }
    let ms = crate::index_store::now_ms();
    Some(ms * 10_000 + 116_444_736_000_000_000 - i64::from(hours) * 36_000_000_000)
}

/// 実行中のイベント。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum RunEvent {
    Item(ItemProgress),
    Finished { summary: RunSummary },
    Failed { message: String },
}

/// 実行計画を実行する。
#[tauri::command]
pub fn execute_plan(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    plan_id: u32,
    on_event: Channel<RunEvent>,
) -> Result<(), CommandError> {
    // 計画を取り出す前に確かめる（弾いたときに計画を失わないように）
    let running = RunningGuard::try_begin(&state.cleanup.running).ok_or_else(|| {
        CommandError::InvalidInput(
            "片付けを実行中です（終わってからもう一度実行してください）".into(),
        )
    })?;
    let items = state
        .cleanup
        .plans
        .lock()
        .expect("ロック")
        .remove(&plan_id)
        .ok_or_else(|| {
            CommandError::InvalidInput("実行計画が見つかりません（作り直してください）".into())
        })?;
    state
        .cleanup
        .cancel
        .store(false, std::sync::atomic::Ordering::Relaxed);
    let guard = state.guards.guard.read().expect("ロック").clone();
    // State は 'static ではないので、スレッドでは AppHandle から取り直す
    std::thread::Builder::new()
        .name(format!("cleanup-{plan_id}"))
        .spawn(move || {
            let _running = running;
            let st = app.state::<AppState>();
            let journal = st.cleanup.journal.lock().expect("ロック");
            let mut done_paths: Vec<(String, Action)> = Vec::new();
            let result = execute(
                &items,
                &guard,
                &journal,
                &st.cleanup.store,
                &st.cleanup.cancel,
                |p| {
                    use sweeper_actions::executor::Outcome;
                    match &p.outcome {
                        // 一部が残った削除は、ノードを外さず残ったものを測り直す（レビュー指摘）
                        Outcome::Done { report, .. }
                            if report.skipped > 0 && items[p.index].action == Action::Delete =>
                        {
                            done_paths
                                .push((p.path.clone(), Action::DeleteContents { cutoff: None }));
                        }
                        Outcome::Done { .. } | Outcome::Quarantined { .. } => {
                            done_paths.push((p.path.clone(), items[p.index].action));
                        }
                        _ => {}
                    }
                    let _ = on_event.send(RunEvent::Item(p));
                },
            );
            drop(journal);
            // 再スキャンせず、実行結果でインデックスを更新する（PLAN.md「削除後のインデックス即時更新」）
            st.scans.apply_cleanup(&done_paths);
            match result {
                Ok(summary) => {
                    let _ = on_event.send(RunEvent::Finished { summary });
                }
                Err(e) => {
                    let _ = on_event.send(RunEvent::Failed {
                        message: e.to_string(),
                    });
                }
            }
        })
        .map_err(|e| CommandError::Internal(e.to_string()))?;
    Ok(())
}

/// 片付けを実行中か（画面を開き直したときに、実行中の表示を戻すため）。
#[tauri::command]
pub fn cleanup_running(state: State<'_, AppState>) -> bool {
    state.cleanup.is_running()
}

#[tauri::command]
pub fn cancel_cleanup(state: State<'_, AppState>) {
    state.cleanup.request_cancel();
}

// ---- 履歴・隔離 ----

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuarantineRow {
    pub entry_id: i64,
    pub original: String,
    pub is_dir: bool,
    pub alloc: u64,
    pub quarantined_at: i64,
    /// 完全削除まで（日、切り上げ）
    pub days_left: i64,
}

#[tauri::command]
pub fn list_operations(
    state: State<'_, AppState>,
    limit: u32,
) -> Result<Vec<sweeper_journal::Operation>, CommandError> {
    let j = state.cleanup.journal.lock().expect("ロック");
    j.recent_operations(limit.min(500)).map_err(internal)
}

#[tauri::command]
pub fn operation_entries(
    state: State<'_, AppState>,
    operation_id: String,
) -> Result<Vec<sweeper_journal::Entry>, CommandError> {
    let j = state.cleanup.journal.lock().expect("ロック");
    j.entries(&sweeper_journal::OperationId(operation_id))
        .map_err(internal)
}

#[tauri::command]
pub fn list_quarantine(state: State<'_, AppState>) -> Result<Vec<QuarantineRow>, CommandError> {
    let days = i64::from(state.settings.read().expect("ロック").quarantine_days);
    let j = state.cleanup.journal.lock().expect("ロック");
    quarantine_rows(&j, days, crate::index_store::now_ms())
}

fn quarantine_rows(j: &Journal, days: i64, now: i64) -> Result<Vec<QuarantineRow>, CommandError> {
    Ok(j.entries_with(Method::Quarantine, EntryResult::Done)
        .map_err(internal)?
        .into_iter()
        .filter_map(|e| {
            let info: RestoreInfo = serde_json::from_str(e.restore_info.as_deref()?).ok()?;
            let left_ms = info.quarantined_at + days * 86_400_000 - now;
            Some(QuarantineRow {
                entry_id: e.id,
                original: info.original,
                is_dir: info.is_dir,
                alloc: info.alloc,
                quarantined_at: info.quarantined_at,
                days_left: (left_ms.max(0) + 86_399_999) / 86_400_000,
            })
        })
        .collect())
}

/// 隔離から戻す。元の場所に同名があれば失敗（上書きしない）。
#[tauri::command(async)]
pub fn restore_quarantined(state: State<'_, AppState>, entry_id: i64) -> Result<(), CommandError> {
    let j = state.cleanup.journal.lock().expect("ロック");
    let e = j
        .entry(entry_id)
        .map_err(internal)?
        .filter(|e| e.method == Method::Quarantine && e.result == EntryResult::Done)
        .ok_or_else(|| CommandError::InvalidInput("隔離中の項目ではありません".into()))?;
    let info: RestoreInfo = serde_json::from_str(e.restore_info.as_deref().unwrap_or_default())
        .map_err(|e| CommandError::Internal(e.to_string()))?;
    let op = j
        .begin_operation(OperationKind::Restore)
        .map_err(internal)?;
    let re = j
        .add_entry(
            &op,
            &NewEntry {
                target: &info.original,
                target_kind: if info.is_dir {
                    TargetKind::Dir
                } else {
                    TargetKind::File
                },
                method: Method::Quarantine,
                size_bytes: Some(info.size),
                alloc_bytes: Some(info.alloc),
                file_id: e.file_id.as_deref(),
            },
        )
        .map_err(internal)?;
    match state.cleanup.store.restore(&info) {
        Ok(()) => {
            j.set_entry_result(entry_id, EntryResult::Restored, None, None)
                .map_err(internal)?;
            j.set_entry_result(re, EntryResult::Done, None, None)
                .map_err(internal)?;
            j.finish_operation(&op, OperationStatus::Completed, None)
                .map_err(internal)?;
            Ok(())
        }
        Err(err) => {
            j.set_entry_result(re, EntryResult::Failed, Some(&err.to_string()), None)
                .map_err(internal)?;
            j.finish_operation(&op, OperationStatus::Failed, None)
                .map_err(internal)?;
            Err(CommandError::InvalidInput(err.to_string()))
        }
    }
}

/// 隔離中のものを今すぐ完全に削除する（`entry_id` が None ならすべて）。
#[tauri::command(async)]
pub fn purge_quarantined(
    state: State<'_, AppState>,
    entry_id: Option<i64>,
) -> Result<u64, CommandError> {
    let j = state.cleanup.journal.lock().expect("ロック");
    let targets: Vec<i64> = match entry_id {
        Some(id) => vec![id],
        None => j
            .entries_with(Method::Quarantine, EntryResult::Done)
            .map_err(internal)?
            .iter()
            .map(|e| e.id)
            .collect(),
    };
    let originals: Vec<String> = targets
        .iter()
        .filter_map(|id| j.entry(*id).ok().flatten()?.restore_info)
        .filter_map(|r| {
            serde_json::from_str::<RestoreInfo>(&r)
                .ok()
                .map(|i| i.stored)
        })
        .collect();
    let (_, freed) = purge_where(&j, &state.cleanup.store, |info| {
        originals.contains(&info.stored)
    })
    .map_err(internal)?;
    Ok(freed)
}

fn internal(e: impl std::fmt::Display) -> CommandError {
    CommandError::Internal(e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use sweeper_guard::{Guard, ProtectionSet};

    #[test]
    fn running_guard_allows_only_one_run_and_releases_on_drop() {
        let flag = Arc::new(AtomicBool::new(false));
        let first = RunningGuard::try_begin(&flag).expect("最初は取れる");
        assert!(
            RunningGuard::try_begin(&flag).is_none(),
            "実行中は二つ目を弾く"
        );
        drop(first);
        assert!(
            RunningGuard::try_begin(&flag).is_some(),
            "終われば次を受け付ける"
        );
    }

    #[test]
    fn running_guard_releases_when_thread_panics() {
        let flag = Arc::new(AtomicBool::new(false));
        let g = RunningGuard::try_begin(&flag).unwrap();
        let r = std::thread::spawn(move || {
            let _g = g;
            panic!("途中で落ちた");
        })
        .join();
        assert!(r.is_err());
        assert!(!flag.load(std::sync::atomic::Ordering::Acquire));
    }

    #[test]
    fn cart_entries_accept_camel_case_fields_from_ui() {
        // 画面（api.ts の CartEntry）が送る形そのまま
        let json = r#"[
            {"kind":"rule","ruleId":"temp.user","path":"C:\\t\\a"},
            {"kind":"manual","scanId":3,"nodeId":42},
            {"kind":"leftover","path":"C:\\l"},
            {"kind":"dev","path":"C:\\d"},
            {"kind":"duplicate","hash":"ab","path":"C:\\x"}
        ]"#;
        let v: Vec<CartEntry> = serde_json::from_str(json).unwrap();
        assert!(matches!(&v[0], CartEntry::Rule { rule_id, .. } if rule_id == "temp.user"));
        assert!(matches!(
            v[1],
            CartEntry::Manual {
                scan_id: 3,
                node_id: 42
            }
        ));
        assert_eq!(v.len(), 5);
    }

    #[test]
    fn purge_where_respects_predicate_and_journals() {
        let d = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(d.path()).unwrap();
        let root = PathBuf::from(root.to_str().unwrap().trim_start_matches(r"\\?\"));
        let st = CleanupState::in_memory(root.join("q"));
        let guard = Guard::new(ProtectionSet::default());
        let f1 = root.join("old.bin");
        let f2 = root.join("new.bin");
        std::fs::write(&f1, b"1").unwrap();
        std::fs::write(&f2, b"2").unwrap();
        let mk = |p: &std::path::Path| match guard.check(p.to_str().unwrap()) {
            Verdict::Allow(g) => PlanItem {
                path: g.path().as_str().to_owned(),
                action: Action::Quarantine,
                expected: *g.identity(),
                alloc: 4096,
                requires_closed: vec![],
                reboot_ok: false,
                source: "t".into(),
                dup_allowed: vec![],
            },
            Verdict::Deny(r) => panic!("{r}"),
        };
        let j = st.journal.lock().unwrap();
        execute(
            &[mk(&f1), mk(&f2)],
            &guard,
            &j,
            &st.store,
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
        let rows = quarantine_rows(&j, 7, crate::index_store::now_ms()).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|r| r.days_left == 7));
        let target = rows
            .iter()
            .find(|r| r.original.ends_with("old.bin"))
            .unwrap()
            .original
            .clone();
        let (n, _) = purge_where(&j, &st.store, |i| i.original == target).unwrap();
        assert_eq!(n, 1);
        let rows = quarantine_rows(&j, 7, crate::index_store::now_ms()).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].original.ends_with("new.bin"));
        // 期限の計算：8 日後なら残り 0 日
        let later = crate::index_store::now_ms() + 8 * 86_400_000;
        assert_eq!(quarantine_rows(&j, 7, later).unwrap()[0].days_left, 0);
    }
}

#[cfg(test)]
mod cutoff_tests {
    use super::*;

    #[test]
    fn old_folder_with_a_new_file_is_not_quarantined_whole() {
        let d = tempfile::tempdir().unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(10 * 86400);
        let mk_old = |p: &std::path::Path| {
            std::fs::File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_modified(old)
                .unwrap();
        };
        let a = d.path().join("old-dir");
        std::fs::create_dir(&a).unwrap();
        std::fs::write(a.join("old.tmp"), b"x").unwrap();
        mk_old(&a.join("old.tmp"));
        let b = d.path().join("mixed-dir");
        std::fs::create_dir(&b).unwrap();
        std::fs::write(b.join("fresh.tmp"), b"y").unwrap();
        std::fs::write(d.path().join("old.file"), b"z").unwrap();
        mk_old(&d.path().join("old.file"));
        // フォルダ自体の更新日時も古くする
        for dir in [&a, &b] {
            let f = std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(0x0200_0000)
                .open(dir)
                .unwrap();
            f.set_modified(old).unwrap();
        }
        let got = top_level_children(&d.path().to_string_lossy(), cutoff_filetime(24));
        assert!(got.iter().any(|p| p.ends_with("old-dir")));
        assert!(got.iter().any(|p| p.ends_with("old.file")));
        assert!(!got.iter().any(|p| p.ends_with("mixed-dir")), "{got:?}");
    }

    use std::os::windows::fs::OpenOptionsExt;
}

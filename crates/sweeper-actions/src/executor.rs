//! 実行計画（CleanupPlan）の実行。1 件ずつ再検証し、結果をジャーナルに残す。

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use sweeper_guard::{FileIdentity, Guard, Verdict};
use sweeper_journal::{
    EntryResult, Journal, Method, NewEntry, OperationKind, OperationStatus, TargetKind,
};

use crate::processes::{running_among, running_process_names};
use crate::quarantine::QuarantineStore;
use crate::{
    Changed, DeleteReport, delete, delete_contents, delete_on_reboot, file_id_hex, verify_identity,
};

/// 1 件の処理方法。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Action {
    /// それ自体を消す
    Delete,
    /// 中身を消す（`cutoff` より新しいファイルは残す）
    DeleteContents { cutoff: Option<i64> },
    /// 隔離する
    Quarantine,
}

/// 計画の 1 件（計画時に Guard::check を通して同一性を記録したもの）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanItem {
    pub path: String,
    pub action: Action,
    pub expected: FileIdentity,
    pub alloc: u64,
    #[serde(default)]
    pub requires_closed: Vec<String>,
    /// 使用中なら再起動時の削除を予約してよい（キャッシュ系のみ）
    #[serde(default)]
    pub reboot_ok: bool,
    /// どのルール（または手動）から来たか
    #[serde(default)]
    pub source: String,
    /// 重複ファイルの削除を許可したフォルダのうち、この項目が入っているもの（ADR-0010）。
    /// 計画時に許可されたものだけを持ち、実行直前の再検証も同じ条件で行う。隔離のときだけ効く
    #[serde(default)]
    pub dup_allowed: Vec<String>,
}

impl PlanItem {
    /// 実行直前の再検証。重複の許可は隔離のときだけ使う（完全削除には効かせない）。
    fn recheck(&self, guard: &Guard) -> Verdict {
        let allowed: Vec<sweeper_core::NormalizedPath> =
            if matches!(self.action, Action::Quarantine) {
                self.dup_allowed
                    .iter()
                    .filter_map(|s| sweeper_core::NormalizedPath::new(s).ok())
                    .collect()
            } else {
                Vec::new()
            };
        guard.check_duplicate(&self.path, &allowed)
    }
}

/// 1 件の結果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum Outcome {
    Done {
        freed: u64,
        report: DeleteReport,
    },
    Quarantined {
        bytes: u64,
    },
    /// 再起動時の削除を予約した
    Scheduled,
    Skipped {
        reason: Skip,
    },
    Failed {
        message: String,
    },
}

/// 飛ばした理由（画面に出す）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum Skip {
    /// 保護ガードが拒否した
    Denied {
        reason: String,
    },
    /// 計画後に変わった
    Changed {
        what: Changed,
    },
    /// 終了が必要なアプリが起動中
    AppRunning {
        apps: Vec<String>,
    },
    /// 中身がすべて使用中・新しすぎるなどで何も消えなかった
    NothingRemoved,
    Cancelled,
}

/// 実行中の進捗。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemProgress {
    pub index: usize,
    pub total: usize,
    pub path: String,
    pub outcome: Outcome,
}

/// 実行の要約。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub operation_id: String,
    pub done: usize,
    pub quarantined: usize,
    pub scheduled: usize,
    pub skipped: usize,
    pub failed: usize,
    pub freed: u64,
    pub quarantined_bytes: u64,
}

/// 計画を実行する。
pub fn execute(
    items: &[PlanItem],
    guard: &Guard,
    journal: &Journal,
    store: &QuarantineStore,
    cancel: &AtomicBool,
    mut on_item: impl FnMut(ItemProgress),
) -> Result<RunSummary, sweeper_journal::JournalError> {
    let op = journal.begin_operation(OperationKind::Cleanup)?;
    let running = running_process_names();
    let mut sum = RunSummary {
        operation_id: op.0.clone(),
        ..Default::default()
    };
    for (index, item) in items.iter().enumerate() {
        let outcome = if cancel.load(Ordering::Relaxed) {
            Outcome::Skipped {
                reason: Skip::Cancelled,
            }
        } else {
            run_one(item, guard, journal, store, &op, &running)?
        };
        match &outcome {
            Outcome::Done { freed, .. } => {
                sum.done += 1;
                sum.freed += freed;
            }
            Outcome::Quarantined { bytes } => {
                sum.quarantined += 1;
                sum.quarantined_bytes += bytes;
            }
            Outcome::Scheduled => sum.scheduled += 1,
            Outcome::Skipped { .. } => sum.skipped += 1,
            Outcome::Failed { .. } => sum.failed += 1,
        }
        on_item(ItemProgress {
            index,
            total: items.len(),
            path: item.path.clone(),
            outcome,
        });
    }
    let status = if cancel.load(Ordering::Relaxed) {
        OperationStatus::Cancelled
    } else if sum.skipped + sum.failed == 0 {
        OperationStatus::Completed
    } else if sum.done + sum.quarantined + sum.scheduled == 0 {
        OperationStatus::Failed
    } else {
        OperationStatus::Partial
    };
    journal.finish_operation(&op, status, serde_json::to_string(&sum).ok().as_deref())?;
    Ok(sum)
}

fn run_one(
    item: &PlanItem,
    guard: &Guard,
    journal: &Journal,
    store: &QuarantineStore,
    op: &sweeper_journal::OperationId,
    running: &std::collections::HashSet<String>,
) -> Result<Outcome, sweeper_journal::JournalError> {
    let is_dir = item.expected.attributes & 0x10 != 0;
    let method = match item.action {
        Action::Quarantine => Method::Quarantine,
        _ => Method::Delete,
    };
    let fid = file_id_hex(item.expected.file_id);
    let entry = journal.add_entry(
        op,
        &NewEntry {
            target: &item.path,
            target_kind: if is_dir {
                TargetKind::Dir
            } else {
                TargetKind::File
            },
            method,
            size_bytes: Some(item.expected.size),
            alloc_bytes: Some(item.alloc),
            file_id: Some(&fid),
        },
    )?;
    let skip = |reason: Skip| -> Result<Outcome, sweeper_journal::JournalError> {
        journal.set_entry_result(
            entry,
            EntryResult::Skipped,
            Some(&serde_json::to_string(&reason).unwrap_or_default()),
            None,
        )?;
        Ok(Outcome::Skipped { reason })
    };

    let apps = running_among(&item.requires_closed, running);
    if !apps.is_empty() {
        return skip(Skip::AppRunning { apps });
    }
    // 実行直前の再検証：ガードをもう一度通し、同一性を比べる
    let g = match item.recheck(guard) {
        Verdict::Allow(g) => g,
        Verdict::Deny(r) => {
            return skip(Skip::Denied {
                reason: r.to_string(),
            });
        }
    };
    if let Err(what) = verify_identity(&item.expected, g.identity()) {
        return skip(Skip::Changed { what });
    }

    match item.action {
        Action::Quarantine => {
            // 動かす前に戻し方を記録する（移動の途中で電源が落ちても隔離先が分かる）
            let info = match store.prepare(&g, &op.0, entry) {
                Ok(i) => i,
                Err(e) => {
                    journal.set_entry_result(
                        entry,
                        EntryResult::Failed,
                        Some(&e.to_string()),
                        None,
                    )?;
                    return Ok(Outcome::Failed {
                        message: e.to_string(),
                    });
                }
            };
            let json = serde_json::to_string(&info).unwrap_or_default();
            journal.set_entry_result(entry, EntryResult::Pending, None, Some(&json))?;
            match store.commit(&g, &info) {
                Ok(()) => {
                    journal.set_entry_result(entry, EntryResult::Done, None, None)?;
                    Ok(Outcome::Quarantined { bytes: item.alloc })
                }
                Err(e) => {
                    journal.set_entry_result(
                        entry,
                        EntryResult::Failed,
                        Some(&e.to_string()),
                        None,
                    )?;
                    Ok(Outcome::Failed {
                        message: e.to_string(),
                    })
                }
            }
        }
        Action::Delete | Action::DeleteContents { .. } => {
            let report = match item.action {
                Action::DeleteContents { cutoff } => delete_contents(&g, cutoff, guard),
                _ => delete(&g, guard),
            };
            if report.files + report.dirs == 0 && report.skipped > 0 {
                // 使用中で何も消せなかったキャッシュは、許されていれば再起動時の削除を予約する
                if item.reboot_ok
                    && matches!(item.action, Action::Delete)
                    && !g.is_dir()
                    && delete_on_reboot(&g).is_ok()
                {
                    journal.set_entry_result(
                        entry,
                        EntryResult::Done,
                        Some("再起動時に削除"),
                        None,
                    )?;
                    return Ok(Outcome::Scheduled);
                }
                return skip(Skip::NothingRemoved);
            }
            let note =
                (report.skipped > 0).then(|| format!("{} 件は使用中などで残した", report.skipped));
            journal.set_entry_result(entry, EntryResult::Done, note.as_deref(), None)?;
            Ok(Outcome::Done {
                freed: report.freed,
                report,
            })
        }
    }
}

/// 起動時の復帰：結果が出ないまま残った記録を、実際の状態に合わせて確定する。
pub fn recover(
    journal: &Journal,
    store: &QuarantineStore,
) -> Result<usize, sweeper_journal::JournalError> {
    let pending = journal.pending_entries()?;
    let n = pending.len();
    for e in pending {
        let exists = std::fs::symlink_metadata(&e.target).is_ok();
        let stored = e
            .restore_info
            .as_deref()
            .and_then(|j| serde_json::from_str::<crate::RestoreInfo>(j).ok())
            .is_some_and(|i| store.is_stored(&i));
        let not_a_path = matches!(
            e.method,
            Method::Setting | Method::Command | Method::Handler | Method::Uninstall
        );
        let (result, reason) = match (e.method, exists, stored) {
            // システム操作・コマンド・アンインストールの途中で止まった：結果は分からない
            _ if not_a_path => (
                EntryResult::Failed,
                "中断（結果不明。状態を確認してください）",
            ),
            // 隔離先に移っている＝隔離は完了していた
            (Method::Quarantine, false, true) => (EntryResult::Done, "中断後に確認：隔離済み"),
            // フォルダの削除は中身から順に消すので、残っていても途中まで消えていることがある
            (Method::Delete, true, _) if e.target_kind == TargetKind::Dir => (
                EntryResult::Skipped,
                "中断（フォルダの一部は削除済みの可能性あり。残りは元の場所にある）",
            ),
            // 元の場所に残っている＝処理前に止まった
            (_, true, _) => (EntryResult::Skipped, "中断（処理前に停止）"),
            (Method::Quarantine, false, false) => (
                EntryResult::Failed,
                "中断（元の場所にも隔離先にも見当たらない）",
            ),
            (_, false, _) => (EntryResult::Done, "中断後に確認：削除済み"),
        };
        journal.set_entry_result(e.id, result, Some(reason), None)?;
    }
    for op in journal.unfinished_operations()? {
        journal.finish_operation(
            &op.id,
            OperationStatus::Partial,
            Some(r#"{"interrupted":true}"#),
        )?;
    }
    Ok(n)
}

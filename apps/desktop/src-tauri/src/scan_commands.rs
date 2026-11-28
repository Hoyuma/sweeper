//! スキャンと容量の内訳の command。画面はノード番号で指示し、パスは Rust 側で解決する。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use sweeper_core::NormalizedPath;
use sweeper_index::{Breadcrumb, ChildRow, ExtensionRow, NodeId, Page, SortKey};
use sweeper_scan::{Progress, Scan, ScanState, Summary, VolumeInfo, list_volumes};
use tauri::State;
use tauri::ipc::Channel;

use crate::AppState;
use crate::error::CommandError;

/// 1 ページの上限（画面がどれだけ要求しても超えない）。
const MAX_PAGE: usize = 5_000;

/// 実行中・完了済みのスキャン。
#[derive(Default)]
pub struct ScanRegistry {
    next: AtomicU32,
    scans: Mutex<HashMap<u32, Entry>>,
}

struct Entry {
    scan: Arc<Scan>,
    volume: Option<VolumeInfo>,
}

impl ScanRegistry {
    pub fn get(&self, id: u32) -> Result<Arc<Scan>, CommandError> {
        self.scans
            .lock()
            .expect("ロック")
            .get(&id)
            .map(|e| e.scan.clone())
            .ok_or(CommandError::UnknownScan(id))
    }

    /// 同じルートの古いスキャンは止めて捨てる（メモリを抱え込まない）。
    fn insert(&self, scan: Arc<Scan>, volume: Option<VolumeInfo>) -> u32 {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let mut map = self.scans.lock().expect("ロック");
        let root = scan.index().read().expect("ロック").root_path().clone();
        map.retain(|_, e| {
            let same = *e.scan.index().read().expect("ロック").root_path() == root;
            if same {
                e.scan.cancel();
            }
            !same
        });
        map.insert(id, Entry { scan, volume });
        id
    }
}

/// スキャン中に画面へ流すイベント。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ScanEvent {
    Progress(Progress),
    Finished {
        summary: Summary,
        /// ボリューム使用量 − 集計値（MFT・ページファイル・読めない領域など。ADR-0002）
        unaccounted: Option<u64>,
    },
}

#[tauri::command]
pub fn get_volumes() -> Vec<VolumeInfo> {
    list_volumes()
}

#[tauri::command]
pub fn start_scan(
    state: State<'_, AppState>,
    root: String,
    on_event: Channel<ScanEvent>,
) -> Result<u32, CommandError> {
    let root = NormalizedPath::new(&root).map_err(|e| CommandError::InvalidInput(e.to_string()))?;
    // 今はドライブ単位のスキャンだけを受け付ける
    let volume = list_volumes()
        .into_iter()
        .find(|v| NormalizedPath::new(&v.root).is_ok_and(|r| r == root))
        .ok_or_else(|| {
            CommandError::InvalidInput(format!("スキャンできないドライブです: {root}"))
        })?;
    let scan = Scan::new(root);
    let id = state.scans.insert(scan.clone(), Some(volume.clone()));

    std::thread::Builder::new()
        .name(format!("scan-{id}"))
        .spawn(move || run_scan(&scan, Some(&volume), &on_event))
        .map_err(|e| CommandError::Internal(e.to_string()))?;
    Ok(id)
}

fn run_scan(scan: &Arc<Scan>, volume: Option<&VolumeInfo>, ch: &Channel<ScanEvent>) {
    let worker = {
        let scan = scan.clone();
        std::thread::spawn(move || scan.run())
    };
    // 100ms ごとに進捗を流す。画面が閉じて送れなくなったらキャンセルする
    while !worker.is_finished() {
        if ch.send(ScanEvent::Progress(scan.progress())).is_err() {
            scan.cancel();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let summary = worker.join().unwrap_or_else(|_| Summary {
        state: ScanState::Failed,
        totals: Default::default(),
        errors: 0,
        elapsed_ms: 0,
    });
    let unaccounted = volume
        .filter(|_| summary.state == ScanState::Done)
        .map(|v| v.used().saturating_sub(summary.totals.alloc));
    let _ = ch.send(ScanEvent::Finished {
        summary,
        unaccounted,
    });
}

#[tauri::command]
pub fn cancel_scan(state: State<'_, AppState>, scan_id: u32) -> Result<(), CommandError> {
    state.scans.get(scan_id)?.cancel();
    Ok(())
}

#[tauri::command]
pub fn list_children(
    state: State<'_, AppState>,
    scan_id: u32,
    node_id: NodeId,
    sort: SortKey,
    desc: bool,
    offset: usize,
    limit: usize,
) -> Result<Page<ChildRow>, CommandError> {
    let scan = state.scans.get(scan_id)?;
    let ix = scan.index().read().expect("ロック");
    Ok(ix.query_children(node_id, sort, desc, offset, limit.min(MAX_PAGE)))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeDetail {
    pub row: ChildRow,
    pub path: String,
    pub breadcrumbs: Vec<Breadcrumb>,
}

#[tauri::command]
pub fn get_node(
    state: State<'_, AppState>,
    scan_id: u32,
    node_id: NodeId,
) -> Result<NodeDetail, CommandError> {
    let scan = state.scans.get(scan_id)?;
    let ix = scan.index().read().expect("ロック");
    if !ix.contains(node_id) {
        return Err(CommandError::UnknownNode(node_id));
    }
    Ok(NodeDetail {
        row: ix.row(node_id),
        path: ix.path(node_id).as_str().to_owned(),
        breadcrumbs: ix.breadcrumbs(node_id),
    })
}

#[tauri::command]
pub fn search_nodes(
    state: State<'_, AppState>,
    scan_id: u32,
    under: NodeId,
    query: String,
    limit: usize,
) -> Result<Page<ChildRow>, CommandError> {
    let scan = state.scans.get(scan_id)?;
    let ix = scan.index().read().expect("ロック");
    Ok(ix.search(under, query.trim(), limit.min(MAX_PAGE)))
}

#[tauri::command]
pub fn extension_summary(
    state: State<'_, AppState>,
    scan_id: u32,
    under: NodeId,
    limit: usize,
) -> Result<Vec<ExtensionRow>, CommandError> {
    let scan = state.scans.get(scan_id)?;
    let ix = scan.index().read().expect("ロック");
    Ok(ix.extension_summary(under, limit.min(500)))
}

#[tauri::command]
pub fn get_scan_volume(
    state: State<'_, AppState>,
    scan_id: u32,
) -> Result<Option<VolumeInfo>, CommandError> {
    let map = state.scans.scans.lock().expect("ロック");
    map.get(&scan_id)
        .map(|e| e.volume.clone())
        .ok_or(CommandError::UnknownScan(scan_id))
}

/// エクスプローラーで開く（ファイルなら選択状態で親フォルダを開く）。
#[tauri::command]
pub fn open_in_explorer(
    state: State<'_, AppState>,
    scan_id: u32,
    node_id: NodeId,
) -> Result<(), CommandError> {
    let scan = state.scans.get(scan_id)?;
    let path = {
        let ix = scan.index().read().expect("ロック");
        if !ix.contains(node_id) {
            return Err(CommandError::UnknownNode(node_id));
        }
        ix.path(node_id)
    };
    explorer_select(&path)
}

/// `explorer.exe /select,"<path>"`。Windows のパスに `"` は含まれないので引用で安全に渡せる。
pub fn explorer_select(path: &NormalizedPath) -> Result<(), CommandError> {
    use std::os::windows::process::CommandExt;
    let arg = explorer_arg(path);
    std::process::Command::new("explorer.exe")
        .raw_arg(arg)
        .spawn()
        .map(|_| ())
        .map_err(|e| CommandError::Internal(e.to_string()))
}

fn explorer_arg(path: &NormalizedPath) -> String {
    format!("/select,\"{}\"", path.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_argument_is_quoted() {
        let p = NormalizedPath::new(r"C:\Program Files\a b").unwrap();
        assert_eq!(explorer_arg(&p), r#"/select,"C:\Program Files\a b""#);
    }

    #[test]
    fn registry_replaces_scan_of_same_root() {
        let reg = ScanRegistry::default();
        let a = Scan::new(NormalizedPath::new(r"C:\").unwrap());
        let id_a = reg.insert(a.clone(), None);
        let id_b = reg.insert(Scan::new(NormalizedPath::new(r"c:\").unwrap()), None);
        assert_ne!(id_a, id_b);
        assert!(reg.get(id_a).is_err());
        assert!(reg.get(id_b).is_ok());
        assert!(a.is_cancelled());
        let id_c = reg.insert(Scan::new(NormalizedPath::new(r"D:\").unwrap()), None);
        assert!(reg.get(id_b).is_ok() && reg.get(id_c).is_ok());
    }

    #[test]
    fn events_serialize_with_kind_tag() {
        let e = ScanEvent::Finished {
            summary: Summary {
                state: ScanState::Done,
                totals: Default::default(),
                errors: 0,
                elapsed_ms: 5,
            },
            unaccounted: Some(1),
        };
        let v = serde_json::to_value(e).unwrap();
        assert_eq!(v["kind"], "finished");
        assert_eq!(v["summary"]["state"], "done");
        assert_eq!(v["unaccounted"], 1);
    }
}

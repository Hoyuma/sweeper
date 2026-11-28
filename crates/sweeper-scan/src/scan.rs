//! 並列の通常走査。ディレクトリ単位で rayon のタスクにし、結果を共有インデックスへ追加する。
//!
//! - リンク（ジャンクション・シンボリックリンク）は辿らない
//! - 開くとダウンロードが始まるクラウドフォルダは中を読まない
//! - ハードリンクは File ID で 1 回だけ数える
//! - キャンセルはディレクトリ単位で確認する

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use sweeper_core::NormalizedPath;
use sweeper_index::{Entry, Index, NodeId, ROOT, Totals, flags};

use crate::dir::{self, Buffer, ListMode, RawEntry};

/// 共有インデックス。スキャン中も読み取りクエリに答えられる。
pub type SharedIndex = Arc<RwLock<Index>>;

/// スキャンの状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanState {
    Running,
    Done,
    Cancelled,
    Failed,
}

/// 進捗のスナップショット（100ms ごとに画面へ流す）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub files: u64,
    pub dirs: u64,
    /// 割当サイズの合計
    pub bytes: u64,
    pub errors: u32,
    pub elapsed_ms: u64,
}

/// 完了時の要約。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub state: ScanState,
    pub method: ScanMethod,
    pub totals: Totals,
    pub errors: u32,
    pub elapsed_ms: u64,
}

/// 読み取り方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanMethod {
    /// 通常走査（ディレクトリ一覧）
    Walk,
    /// MFT 直読み
    Mft,
}

/// スキャン 1 回分。
pub struct Scan {
    index: SharedIndex,
    cancel: AtomicBool,
    files: AtomicU64,
    dirs: AtomicU64,
    bytes: AtomicU64,
    errors: AtomicU32,
    started: Instant,
    seen: Mutex<HashSet<u128>>,
    /// テスト用：最初から File ID なしで読む
    force_full: bool,
}

impl Scan {
    pub fn new(root: NormalizedPath) -> Arc<Self> {
        Arc::new(Self {
            index: Arc::new(RwLock::new(Index::new(root))),
            cancel: AtomicBool::new(false),
            files: AtomicU64::new(0),
            dirs: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            errors: AtomicU32::new(0),
            started: Instant::now(),
            seen: Mutex::new(HashSet::new()),
            force_full: false,
        })
    }

    /// 保存済みのインデックスから作る（走査はしない）。
    pub fn from_index(index: Index) -> Arc<Self> {
        let t = index.totals();
        let s = Self::new(index.root_path().clone());
        *s.index.write().expect("ロック") = index;
        s.files.store(u64::from(t.files), Ordering::Relaxed);
        s.dirs.store(u64::from(t.dirs), Ordering::Relaxed);
        s.bytes.store(t.alloc, Ordering::Relaxed);
        s
    }

    #[cfg(test)]
    fn new_full(root: NormalizedPath) -> Arc<Self> {
        let mut s = Arc::into_inner(Self::new(root)).expect("作った直後");
        s.force_full = true;
        Arc::new(s)
    }

    /// インデックス（読み取り用）。
    pub fn index(&self) -> &SharedIndex {
        &self.index
    }

    /// キャンセルを要求する。
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn progress(&self) -> Progress {
        Progress {
            files: self.files.load(Ordering::Relaxed),
            dirs: self.dirs.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
            elapsed_ms: elapsed_ms(self.started.elapsed()),
        }
    }

    /// `prefer_mft` なら MFT 直読みを試し、失敗したら通常走査に切り替える。
    pub fn run_auto(&self, prefer_mft: bool) -> Summary {
        if !prefer_mft {
            return self.run();
        }
        let root = self.index.read().expect("ロック").root_path().clone();
        let progress = crate::mft::MftProgress {
            records: &self.files,
            cancel: &self.cancel,
        };
        match crate::mft::scan_volume(&root, &progress) {
            Ok(built) => {
                let totals = built.totals();
                *self.index.write().expect("ロック") = built;
                self.files.store(u64::from(totals.files), Ordering::Relaxed);
                self.dirs.store(u64::from(totals.dirs), Ordering::Relaxed);
                self.bytes.store(totals.alloc, Ordering::Relaxed);
                let summary = Summary {
                    state: ScanState::Done,
                    method: ScanMethod::Mft,
                    totals,
                    errors: 0,
                    elapsed_ms: elapsed_ms(self.started.elapsed()),
                };
                tracing::info!(?summary, root = %root, "MFT スキャン終了");
                summary
            }
            Err(crate::mft::MftError::Cancelled) => Summary {
                state: ScanState::Cancelled,
                method: ScanMethod::Mft,
                totals: Default::default(),
                errors: 0,
                elapsed_ms: elapsed_ms(self.started.elapsed()),
            },
            Err(e) => {
                tracing::warn!(error = %e, root = %root, "MFT を読めないので通常走査に切り替える");
                self.files.store(0, Ordering::Relaxed);
                self.run()
            }
        }
    }

    /// 通常走査を実行する（呼び出したスレッドをブロックする）。
    pub fn run(&self) -> Summary {
        let root = self.index.read().expect("ロック").root_path().clone();
        let mode = if self.force_full {
            ListMode::Full
        } else {
            ListMode::IdExtd
        };
        let root_ok = std::sync::atomic::AtomicBool::new(true);
        rayon::scope(|s| {
            let ok = self.visit(s, ROOT, root.clone(), mode);
            root_ok.store(ok, Ordering::Relaxed);
        });
        let state = if !root_ok.load(Ordering::Relaxed) {
            ScanState::Failed
        } else if self.is_cancelled() {
            ScanState::Cancelled
        } else {
            ScanState::Done
        };
        // 重複排除の表はもう不要
        self.seen.lock().expect("ロック").clear();
        let totals = self.index.read().expect("ロック").totals();
        let summary = Summary {
            state,
            method: ScanMethod::Walk,
            totals,
            errors: self.errors.load(Ordering::Relaxed),
            elapsed_ms: elapsed_ms(self.started.elapsed()),
        };
        tracing::info!(?summary, root = %root, "スキャン終了");
        summary
    }

    /// 1 ディレクトリを読み、サブディレクトリをタスクとして積む。読めたら true。
    fn visit<'s>(
        &'s self,
        s: &rayon::Scope<'s>,
        id: NodeId,
        path: NormalizedPath,
        mut mode: ListMode,
    ) -> bool {
        if self.is_cancelled() {
            return true;
        }
        let entries = BUF.with(|b| dir::list(&path.to_verbatim(), &mut mode, &mut b.borrow_mut()));
        let entries = match entries {
            Ok(v) => v,
            Err(e) => {
                tracing::debug!(%path, error = %e, "ディレクトリを読めない");
                self.errors.fetch_add(1, Ordering::Relaxed);
                self.index
                    .write()
                    .expect("ロック")
                    .set_flags(id, flags::UNREADABLE);
                return false;
            }
        };

        let mut subdirs = Vec::new();
        {
            let mut ix = self.index.write().expect("ロック");
            let mut seen = self.seen.lock().expect("ロック");
            for e in &entries {
                let f = entry_flags(e, &mut seen);
                let child = ix.add(
                    id,
                    &Entry {
                        name: &e.name,
                        flags: f,
                        size: e.size,
                        alloc: e.alloc,
                        modified: e.modified,
                        frn: e.file_id as u64,
                    },
                );
                if e.is_dir() {
                    self.dirs.fetch_add(1, Ordering::Relaxed);
                    if f & (flags::LINK | flags::SKIPPED) == 0 {
                        subdirs.push((child, e.name.clone()));
                    }
                } else if f & flags::HARDLINK_DUP == 0 {
                    self.files.fetch_add(1, Ordering::Relaxed);
                    self.bytes.fetch_add(e.alloc, Ordering::Relaxed);
                }
            }
        }

        for (child, name) in subdirs {
            let Ok(child_path) = path.join(&name) else {
                continue;
            };
            s.spawn(move |s| {
                self.visit(s, child, child_path, mode);
            });
        }
        true
    }
}

thread_local! {
    static BUF: std::cell::RefCell<Buffer> = std::cell::RefCell::new(Buffer::default());
}

/// 列挙結果からノードの属性を決める。
fn entry_flags(e: &RawEntry, seen: &mut HashSet<u128>) -> u16 {
    let mut f = 0;
    if e.is_dir() {
        f |= flags::DIR;
        if e.is_link() {
            f |= flags::LINK;
        } else if e.is_recall_on_open() {
            f |= flags::SKIPPED;
        }
    } else {
        if e.is_link() {
            f |= flags::LINK;
        }
        if e.is_placeholder() {
            f |= flags::PLACEHOLDER;
        }
        if e.file_id != 0 && !seen.insert(e.file_id) {
            f |= flags::HARDLINK_DUP;
        }
    }
    f
}

fn elapsed_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sweeper_fixtures::{Options, generate};

    fn norm(p: &std::path::Path) -> NormalizedPath {
        NormalizedPath::new(p.to_str().unwrap()).unwrap()
    }

    fn find(ix: &Index, path: &[&str]) -> NodeId {
        let mut cur = ROOT;
        for name in path {
            cur = ix
                .children(cur)
                .find(|&c| ix.name(c).eq_ignore_ascii_case(name))
                .unwrap_or_else(|| panic!("{name} が見つからない"));
        }
        cur
    }

    #[test]
    fn scan_matches_fixture_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("tree");
        let m = generate(
            &out,
            &Options {
                bulk_files: 500,
                ..Default::default()
            },
        )
        .unwrap();

        for full in [false, true] {
            let scan = if full {
                Scan::new_full(norm(&out))
            } else {
                Scan::new(norm(&out))
            };
            let summary = scan.run();
            assert_eq!(summary.state, ScanState::Done);
            assert_eq!(summary.errors, 0);
            let ix = scan.index().read().unwrap();
            let manifest_json = std::fs::metadata(out.join("manifest.json")).unwrap().len();

            // ジャンクションは 1 ディレクトリとして数え、中は辿らない
            assert_eq!(summary.totals.dirs as usize, m.dirs + m.junctions.len());
            let j = find(&ix, &["Users", "Alice", "AppData", "Local", "DocsJunction"]);
            assert_ne!(ix.flags(j) & flags::LINK, 0);
            assert_eq!(ix.children(j).count(), 0);

            if full {
                // File ID が無いとハードリンクは 2 回数える（FAT 系では起きない）
                assert_eq!(summary.totals.files as usize, m.files + 2);
                assert_eq!(summary.totals.size, m.total_bytes + manifest_json + 700_000);
            } else {
                // manifest.json の 1 件を足し、ハードリンクの 2 本目は数えない
                assert_eq!(summary.totals.files as usize, m.files + 1);
                assert_eq!(summary.totals.size, m.total_bytes + manifest_json);
                let link = find(
                    &ix,
                    &["Users", "Alice", "AppData", "Roaming", "shared-link.bin"],
                );
                let orig = find(&ix, &["Users", "Alice", "AppData", "Local", "shared.bin"]);
                // どちらが先に数えられるかは並列の順序次第。片方だけが重複扱い
                let dup = |id| ix.flags(id) & flags::HARDLINK_DUP != 0;
                assert!(dup(link) ^ dup(orig));
            }
            assert!(summary.totals.alloc > 0);
            let p = scan.progress();
            assert_eq!(p.files, u64::from(summary.totals.files));
        }
    }

    #[test]
    fn unreadable_root_fails() {
        let dir = tempfile::tempdir().unwrap();
        let scan = Scan::new(norm(&dir.path().join("missing")));
        let s = scan.run();
        assert_eq!(s.state, ScanState::Failed);
        assert_eq!(s.errors, 1);
    }

    #[test]
    fn cancel_before_run_stops_immediately() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        let scan = Scan::new(norm(dir.path()));
        scan.cancel();
        let s = scan.run();
        assert_eq!(s.state, ScanState::Cancelled);
        assert_eq!(s.totals.dirs, 0);
    }

    #[test]
    fn index_is_queryable_while_scanning() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("t");
        generate(
            &out,
            &Options {
                bulk_files: 2000,
                junction: false,
                ..Default::default()
            },
        )
        .unwrap();
        let scan = Scan::new(norm(&out));
        let s2 = scan.clone();
        let h = std::thread::spawn(move || s2.run());
        // 走査中に読んでもパニックせず、合計は単調に増える
        let mut last = 0;
        while !h.is_finished() {
            let t = scan.index().read().unwrap().totals().files;
            assert!(t >= last);
            last = t;
        }
        assert_eq!(h.join().unwrap().state, ScanState::Done);
    }

    #[test]
    fn placeholder_and_recall_flags() {
        let mut seen = HashSet::new();
        let base = RawEntry {
            name: "x".into(),
            attributes: 0,
            reparse_tag: 0,
            size: 10,
            alloc: 0,
            modified: 0,
            file_id: 7,
        };
        let cloud_file = RawEntry {
            attributes: dir::ATTR_RECALL_ON_DATA_ACCESS,
            ..base.clone()
        };
        assert_ne!(entry_flags(&cloud_file, &mut seen) & flags::PLACEHOLDER, 0);
        let cloud_dir = RawEntry {
            attributes: dir::ATTR_DIRECTORY | dir::ATTR_RECALL_ON_OPEN,
            ..base.clone()
        };
        assert_ne!(entry_flags(&cloud_dir, &mut seen) & flags::SKIPPED, 0);
        // 同じ File ID の 2 本目は重複
        let mut seen = HashSet::new();
        assert_eq!(entry_flags(&base, &mut seen) & flags::HARDLINK_DUP, 0);
        assert_ne!(entry_flags(&base, &mut seen) & flags::HARDLINK_DUP, 0);
    }
}

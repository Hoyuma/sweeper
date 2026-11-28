//! 重複ファイル検出（PLAN.md「重複ファイル検出」）。ファイルは読むだけで、何も変更しない。
//!
//! 1. インデックスから同じサイズのファイルを候補化（既定 1MB 以上。ハードリンクの 2 本目・クラウドの
//!    プレースホルダー（開くとダウンロードが始まる）・リンク・システム領域は除外）
//! 2. 先頭と末尾の 64KB を xxh3 で比べて絞る
//! 3. 残ったものだけ全体を BLAKE3 でハッシュ（SSD は並列 8、HDD は 1）。結果は File ID＋サイズ＋更新日時を
//!    キーに SQLite へ保存し、次回は変わったものだけ計算する
//!
//! 選択（[`select`]）は「グループ内の全部を選ぶことはできない（必ず 1 つ残す）」を型と関数で保証する。

pub mod cache;
pub mod select;

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rayon::prelude::*;
use serde::Serialize;
use sweeper_core::NormalizedPath;
use sweeper_guard::Guard;
use sweeper_index::{Index, NodeId, flags};

pub use cache::HashCache;
pub use select::{Strategy, auto_select, validate_selection};

/// 先頭・末尾で比べる量。
const EDGE: usize = 64 * 1024;

/// 1 ファイル。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DupFile {
    pub path: String,
    /// UNIX ミリ秒
    pub modified: Option<i64>,
    /// 保護フォルダ（個人フォルダ・同期フォルダ・業務フォルダなど）の中で、消せないか
    pub protected: bool,
    /// 保護フォルダの中だが、重複の削除を許可したフォルダなので消せる（ADR-0010）
    pub allowed: bool,
    /// 「ダウンロード」フォルダの中か
    pub in_downloads: bool,
}

/// 同じ中身のファイルのグループ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DupGroup {
    /// BLAKE3（16 進）
    pub hash: String,
    pub size: u64,
    pub files: Vec<DupFile>,
    /// 1 つを残したときに空く量
    pub wasted: u64,
}

/// 検出の設定。
#[derive(Debug, Clone)]
pub struct Options {
    pub min_size: u64,
    /// 全体ハッシュの並列数（SSD 8・HDD 1）
    pub threads: usize,
    /// 「ダウンロード」フォルダ（自動選択の軸に使う）
    pub downloads: Option<NormalizedPath>,
    /// 重複の削除を許可したフォルダ（保護フォルダ内でも消せる。ADR-0010）
    pub allowed: Vec<NormalizedPath>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            min_size: 1024 * 1024,
            threads: 8,
            downloads: None,
            allowed: Vec::new(),
        }
    }
}

/// 進捗（画面に流す）。
#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub stage: u8,
    pub candidates: u64,
    pub hashed: u64,
    pub hashed_bytes: u64,
}

pub struct Counters {
    pub stage: AtomicU64,
    pub candidates: AtomicU64,
    pub hashed: AtomicU64,
    pub hashed_bytes: AtomicU64,
    pub cancel: AtomicBool,
}

impl Default for Counters {
    fn default() -> Self {
        Self {
            stage: AtomicU64::new(0),
            candidates: AtomicU64::new(0),
            hashed: AtomicU64::new(0),
            hashed_bytes: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
        }
    }
}

impl Counters {
    pub fn snapshot(&self) -> Progress {
        Progress {
            stage: self.stage.load(Ordering::Relaxed) as u8,
            candidates: self.candidates.load(Ordering::Relaxed),
            hashed: self.hashed.load(Ordering::Relaxed),
            hashed_bytes: self.hashed_bytes.load(Ordering::Relaxed),
        }
    }
}

/// 候補 1 件。
#[derive(Debug, Clone)]
struct Candidate {
    path: NormalizedPath,
    size: u64,
    modified: i64,
    frn: u64,
}

/// 1. サイズで候補化。
fn candidates(ix: &Index, guard: &Guard, min_size: u64) -> HashMap<u64, Vec<Candidate>> {
    let mut by_size: HashMap<u64, Vec<(NodeId, u64)>> = HashMap::new();
    for id in ix.descendants(sweeper_index::ROOT) {
        let f = ix.flags(id);
        if f & (flags::DIR | flags::HARDLINK_DUP | flags::PLACEHOLDER | flags::LINK) != 0 {
            continue;
        }
        let size = ix.totals_of(id).size;
        if size >= min_size {
            by_size.entry(size).or_default().push((id, size));
        }
    }
    by_size.retain(|_, v| v.len() >= 2);
    let mut out = HashMap::new();
    for (size, ids) in by_size {
        let list: Vec<Candidate> = ids
            .into_iter()
            .filter_map(|(id, _)| {
                let path = ix.path(id);
                // システム領域（Windows・Program Files など外せない保護）は対象外。個人フォルダは「残す側」として含める
                if let Err(sweeper_guard::DenyReason::Protected(p)) = guard.check_lexical(&path)
                    && p.kind.is_absolute()
                {
                    return None;
                }
                Some(Candidate {
                    path,
                    size,
                    modified: ix.modified(id),
                    frn: ix.frn(id),
                })
            })
            .collect();
        if list.len() >= 2 {
            out.insert(size, list);
        }
    }
    out
}

/// 2. 先頭と末尾の 64KB の xxh3。
fn edge_hash(path: &NormalizedPath, size: u64) -> std::io::Result<u64> {
    let mut f = open_sequential(path)?;
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    let mut buf = vec![0u8; EDGE];
    let n = read_up_to(&mut f, &mut buf)?;
    h.update(&buf[..n]);
    if size > (EDGE * 2) as u64 {
        f.seek(SeekFrom::End(-(EDGE as i64)))?;
        let n = read_up_to(&mut f, &mut buf)?;
        h.update(&buf[..n]);
    }
    Ok(h.digest())
}

/// 3. 全体の BLAKE3。
fn full_hash(path: &NormalizedPath, counters: &Counters) -> std::io::Result<String> {
    let mut f = open_sequential(path)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        if counters.cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("キャンセル"));
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        counters.hashed_bytes.fetch_add(n as u64, Ordering::Relaxed);
    }
    Ok(h.finalize().to_hex().to_string())
}

/// 今のサイズと更新日時（FILETIME）。中身は開かない。
fn live_meta(path: &NormalizedPath) -> Option<(u64, i64)> {
    use std::os::windows::fs::MetadataExt;
    let m = std::fs::metadata(path.to_verbatim()).ok()?;
    Some((m.len(), m.last_write_time() as i64))
}

fn read_up_to(f: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = f.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

/// 読み取り専用・順次読み・他のプロセスの書き込みや削除を妨げない。
fn open_sequential(path: &NormalizedPath) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x7)
        .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN)
        .open(path.to_verbatim())
}

/// 重複を探す。
pub fn find(
    ix: &Index,
    guard: &Guard,
    cache: Option<&HashCache>,
    volume_serial: u32,
    opts: &Options,
    counters: &Counters,
) -> Vec<DupGroup> {
    counters.stage.store(1, Ordering::Relaxed);
    let by_size = candidates(ix, guard, opts.min_size);
    counters.candidates.store(
        by_size.values().map(|v| v.len() as u64).sum(),
        Ordering::Relaxed,
    );

    // 2. 先頭・末尾で絞る
    counters.stage.store(2, Ordering::Relaxed);
    let narrowed: Vec<Vec<Candidate>> = by_size
        .into_par_iter()
        .flat_map(|(size, list)| {
            let mut by_edge: HashMap<u64, Vec<Candidate>> = HashMap::new();
            for c in list {
                if counters.cancel.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok(h) = edge_hash(&c.path, size) {
                    by_edge.entry(h).or_default().push(c);
                }
            }
            by_edge
                .into_values()
                .filter(|v| v.len() >= 2)
                .collect::<Vec<_>>()
        })
        .collect();

    // 3. 全体ハッシュ（キャッシュ優先）
    counters.stage.store(3, Ordering::Relaxed);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(opts.threads.max(1))
        .build()
        .expect("スレッドプール");
    let all: Vec<Candidate> = narrowed.into_iter().flatten().collect();
    let hashed: Vec<(String, Candidate)> = pool.install(|| {
        all.into_par_iter()
            .filter_map(|c| {
                // キャッシュはインデックスの値ではなく、今のファイルのサイズと更新日時で引く（レビュー指摘）。
                // サイズがグループと違う（スキャン後に変わった）ものは候補から外す
                let (size, modified) = live_meta(&c.path)?;
                if size != c.size {
                    return None;
                }
                let key = cache::Key {
                    volume: volume_serial,
                    frn: c.frn,
                    size,
                    modified,
                };
                let cached = (c.frn != 0)
                    .then(|| cache.and_then(|k| k.get(&key)))
                    .flatten();
                let h = match cached {
                    Some(h) => h,
                    None => {
                        let h = full_hash(&c.path, counters).ok()?;
                        // 計算中に変わったものは結果を信用しない（保存もしない）
                        if live_meta(&c.path)? != (size, modified) {
                            return None;
                        }
                        if c.frn != 0
                            && let Some(k) = cache
                        {
                            k.put(&key, &h);
                        }
                        h
                    }
                };
                counters.hashed.fetch_add(1, Ordering::Relaxed);
                Some((h, c))
            })
            .collect()
    });

    let mut groups: HashMap<(String, u64), Vec<Candidate>> = HashMap::new();
    for (h, c) in hashed {
        groups.entry((h, c.size)).or_default().push(c);
    }
    let mut out: Vec<DupGroup> = groups
        .into_iter()
        .filter(|(_, v)| v.len() >= 2)
        .map(|((hash, size), list)| {
            let mut files: Vec<DupFile> = list
                .into_iter()
                .map(|c| {
                    let (protected, allowed) = protection_state(guard, &c.path, &opts.allowed);
                    DupFile {
                        protected,
                        allowed,
                        in_downloads: opts
                            .downloads
                            .as_ref()
                            .is_some_and(|d| c.path.starts_with(d)),
                        modified: sweeper_index::filetime_to_unix_ms(c.modified),
                        path: c.path.as_str().to_owned(),
                    }
                })
                .collect();
            files.sort_by(|a, b| a.path.cmp(&b.path));
            let wasted = size * (files.len() as u64 - 1);
            DupGroup {
                hash,
                size,
                files,
                wasted,
            }
        })
        .collect();
    out.sort_by(|a, b| b.wasted.cmp(&a.wasted).then_with(|| a.hash.cmp(&b.hash)));
    counters.stage.store(4, Ordering::Relaxed);
    out
}

/// 保護の状態 `(protected, allowed)`。許可フォルダの中でも、実行計画と同じ
/// [`Guard::check_duplicate`]（Git リポジトリ・ジャンクションの判定を含む）が通すものだけを「許可済み」とする
/// （レビュー指摘：画面で許可済みと出たのに計画で拒否されないように）。
fn protection_state(
    guard: &Guard,
    path: &NormalizedPath,
    allowed: &[NormalizedPath],
) -> (bool, bool) {
    if guard.check_lexical(path).is_ok() {
        return (false, false);
    }
    let ok = sweeper_guard::dup_allowed(path, allowed)
        && guard.check_duplicate(path.as_str(), allowed).allowed();
    (!ok, ok)
}

/// 許可フォルダが変わったあと、既に見つけたグループの保護の状態を付け直す（ハッシュは計算し直さない）。
pub fn refresh_allowed(groups: &mut [DupGroup], guard: &Guard, allowed: &[NormalizedPath]) {
    for f in groups.iter_mut().flat_map(|g| g.files.iter_mut()) {
        let Ok(p) = NormalizedPath::new(&f.path) else {
            continue;
        };
        (f.protected, f.allowed) = protection_state(guard, &p, allowed);
    }
}

/// ボリュームが回転ディスク（シーク遅延あり）か。分からなければ `None`。
pub fn has_seek_penalty(drive_letter: char) -> Option<bool> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
        STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty,
    };
    // アクセス権 0 で開く（管理者でなくても問い合わせだけはできる）
    let vol = std::fs::OpenOptions::new()
        .access_mode(0)
        .share_mode(0x7)
        .open(format!(r"\\.\{drive_letter}:"))
        .ok()?;
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut out = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut ret = 0u32;
    // SAFETY: 入力・出力はそれぞれの構造体 1 個分で、サイズを正しく渡している。読み取りのみの問い合わせ。
    unsafe {
        DeviceIoControl(
            HANDLE(vol.as_raw_handle()),
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(std::ptr::from_ref(&query).cast()),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(std::ptr::from_mut(&mut out).cast()),
            size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            Some(&mut ret),
            None,
        )
        .ok()?
    };
    Some(out.IncursSeekPenalty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use sweeper_guard::{ProtectKind, ProtectionSet};

    fn scan(dir: &std::path::Path) -> Index {
        // テストでは sweeper-scan に依存せず、ここで小さなインデックスを組む
        let root = NormalizedPath::new(dir.to_str().unwrap()).unwrap();
        let mut ix = Index::new(root);
        fn walk(ix: &mut Index, parent: NodeId, dir: &std::path::Path) {
            for e in fs::read_dir(dir).unwrap().flatten() {
                let m = e.metadata().unwrap();
                let name = e.file_name().to_string_lossy().into_owned();
                use std::os::windows::fs::MetadataExt;
                let id = ix.add(
                    parent,
                    &sweeper_index::Entry {
                        name: &name,
                        flags: if m.is_dir() { flags::DIR } else { 0 },
                        size: m.len(),
                        alloc: m.len(),
                        modified: m.last_write_time() as i64,
                        frn: 0,
                    },
                );
                if m.is_dir() {
                    walk(ix, id, &e.path());
                }
            }
        }
        walk(&mut ix, sweeper_index::ROOT, dir);
        ix
    }

    fn real(p: &std::path::Path) -> std::path::PathBuf {
        let c = fs::canonicalize(p).unwrap();
        std::path::PathBuf::from(c.to_str().unwrap().trim_start_matches(r"\\?\"))
    }

    #[test]
    fn finds_groups_and_ignores_same_size_different_content() {
        let d = tempfile::tempdir().unwrap();
        let root = real(d.path());
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        fs::create_dir_all(root.join("Docs")).unwrap();
        fs::create_dir_all(root.join("Downloads")).unwrap();
        fs::write(root.join("Docs").join("a.bin"), &data).unwrap();
        fs::write(root.join("Downloads").join("a (1).bin"), &data).unwrap();
        fs::write(root.join("Downloads").join("a (2).bin"), &data).unwrap();
        // 同じサイズで中身が違う（先頭・末尾は同じで真ん中だけ違う）
        let mut other = data.clone();
        other[150_000] ^= 0xFF;
        fs::write(root.join("other.bin"), &other).unwrap();
        // 小さすぎるもの
        fs::write(root.join("small1"), b"same").unwrap();
        fs::write(root.join("small2"), b"same").unwrap();

        let ix = scan(&root);
        let guard = Guard::new(ProtectionSet {
            default_dirs: vec![(
                NormalizedPath::new(root.join("Docs").to_str().unwrap()).unwrap(),
                ProtectKind::KnownFolder,
            )],
            ..Default::default()
        });
        let opts = Options {
            min_size: 1000,
            threads: 2,
            downloads: Some(NormalizedPath::new(root.join("Downloads").to_str().unwrap()).unwrap()),
            allowed: vec![],
        };
        let groups = find(&ix, &guard, None, 0, &opts, &Counters::default());
        assert_eq!(groups.len(), 1);
        let g = &groups[0];
        assert_eq!(g.files.len(), 3);
        assert_eq!(g.wasted, 600_000);
        assert_eq!(g.hash, blake3::hash(&data).to_hex().to_string());
        assert_eq!(g.files.iter().filter(|f| f.protected).count(), 1);
        assert!(g.files.iter().all(|f| !f.allowed));
        assert_eq!(g.files.iter().filter(|f| f.in_downloads).count(), 2);

        // Docs を「重複の削除を許可」すると、保護ではなく許可済みとして返る
        let opts = Options {
            allowed: vec![NormalizedPath::new(root.join("Docs").to_str().unwrap()).unwrap()],
            ..opts
        };
        let groups = find(&ix, &guard, None, 0, &opts, &Counters::default());
        let docs = groups[0]
            .files
            .iter()
            .find(|f| f.path.contains("Docs"))
            .unwrap();
        assert!(!docs.protected && docs.allowed);

        // 許可フォルダ内でも Git リポジトリの中は保護のまま（計画と同じ判定）
        let repo = root.join("Docs").join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join("a.bin"), &data).unwrap();
        let mut groups = groups;
        groups[0].files.push(DupFile {
            path: NormalizedPath::new(repo.join("a.bin").to_str().unwrap())
                .unwrap()
                .as_str()
                .to_owned(),
            modified: None,
            protected: false,
            allowed: true,
            in_downloads: false,
        });
        refresh_allowed(&mut groups, &guard, &opts.allowed);
        let in_repo = groups[0].files.last().unwrap();
        assert!(in_repo.protected && !in_repo.allowed);
        let docs = groups[0]
            .files
            .iter()
            .find(|f| f.path.contains("Docs") && !f.path.contains("repo"))
            .unwrap();
        assert!(!docs.protected && docs.allowed);
        // 許可を外すと保護に戻る
        refresh_allowed(&mut groups, &guard, &[]);
        assert!(groups[0].files.iter().all(|f| !f.allowed));
    }

    #[test]
    fn stale_cache_entries_are_not_used_after_edits() {
        // レビュー指摘：同じ長さのまま真ん中だけ変えたファイルに、古いハッシュを使わない
        let d = tempfile::tempdir().unwrap();
        let root = real(d.path());
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(root.join("a.bin"), &data).unwrap();
        fs::write(root.join("b.bin"), &data).unwrap();
        let guard = Guard::new(ProtectionSet::default());
        let opts = Options {
            min_size: 1000,
            threads: 1,
            downloads: None,
            allowed: vec![],
        };
        let cache = HashCache::open_in_memory().unwrap();
        // frn を入れたインデックス（キャッシュが効くように）
        let mut ix = scan(&root);
        for (i, id) in ix
            .children(sweeper_index::ROOT)
            .collect::<Vec<_>>()
            .into_iter()
            .enumerate()
        {
            ix.set_frn(id, 100 + i as u64);
        }
        assert_eq!(
            find(&ix, &guard, Some(&cache), 1, &opts, &Counters::default()).len(),
            1
        );
        // 同じ長さで真ん中だけ変える（更新日時は変わる）
        let mut other = data.clone();
        other[150_000] ^= 0xFF;
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(root.join("b.bin"), &other).unwrap();
        // インデックスは古いまま（スキャンし直していない）でも、重複とは言わない
        assert!(find(&ix, &guard, Some(&cache), 1, &opts, &Counters::default()).is_empty());
    }

    #[test]
    fn seek_penalty_query_is_safe_and_reports_unknown_as_none() {
        // C: の結果は環境次第（SSD なら Some(false)）。CI の仮想ディスクは問い合わせに答えず None のこともある
        // （呼び出し元は None を「分からない」として扱う）。落ちずに返ってくること
        let _ = has_seek_penalty('C');
        // 開けないボリュームは None
        assert_eq!(has_seek_penalty('?'), None);
    }
}

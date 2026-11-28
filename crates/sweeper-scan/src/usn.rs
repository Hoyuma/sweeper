//! USN ジャーナルによる差分更新（PLAN.md「インデックスと差分更新」）。管理者権限が必要。
//!
//! 保存したインデックスの `next_usn` 以降の変更を `FSCTL_READ_USN_JOURNAL` で読み、
//! ファイル参照番号ごとに最後の状態へまとめてから適用する。サイズは USN レコードに無いので、
//! 変更のあったファイルだけ `OpenFileById`（属性の読み取りのみ。中身は開かない）で取り直す。
//!
//! 次の場合は差分をあきらめてフルスキャンにする：ジャーナルが作り直された・一周した、
//! ハードリンクの増減があった、変更が多すぎる。

use std::collections::HashMap;
use std::os::windows::io::AsRawHandle;

use sweeper_core::NormalizedPath;
use sweeper_index::{Entry, Index, IndexMeta, ROOT, flags};
use windows::Win32::Foundation::{CloseHandle, ERROR_JOURNAL_ENTRY_DELETED, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0, FILE_ID_INFO, FILE_READ_ATTRIBUTES,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO, FileBasicInfo,
    FileIdInfo, FileIdType, FileStandardInfo, GetFileInformationByHandleEx, OPEN_EXISTING,
    OpenFileById,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_USN_JOURNAL, READ_USN_JOURNAL_DATA_V0, USN_JOURNAL_DATA_V0,
    USN_REASON_FILE_DELETE, USN_REASON_HARD_LINK_CHANGE,
};
use windows::core::HSTRING;

use crate::dir::{ATTR_DIRECTORY, ATTR_OFFLINE, ATTR_RECALL_ON_DATA_ACCESS, ATTR_REPARSE_POINT};

/// これより多い変更はフルスキャンの方が速い。
const MAX_CHANGES: usize = 300_000;

#[derive(Debug, thiserror::Error)]
pub enum UsnError {
    #[error("ボリュームを開けません: {0}")]
    Open(std::io::Error),
    #[error("USN ジャーナルを読めません: {0}")]
    Journal(windows::core::Error),
}

/// ジャーナルの現在位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JournalState {
    pub journal_id: u64,
    pub next_usn: i64,
}

/// 差分適用の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 適用した（変更のあったファイル参照番号の数）
    Applied { changes: usize, state: JournalState },
    /// フルスキャンが必要
    NeedsFullScan(&'static str),
}

/// 1 つのファイル参照番号について、まとめた最終状態。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub frn: u64,
    pub parent: u64,
    pub name: String,
    pub attributes: u32,
    pub reasons: u32,
    pub deleted: bool,
}

/// 生の USN レコード（解析済み）。
#[derive(Debug, Clone)]
pub struct UsnRecord {
    pub frn: u64,
    pub parent: u64,
    pub reason: u32,
    pub attributes: u32,
    pub name: String,
}

/// レコード列をファイル参照番号ごとの最終状態へまとめる（最初に現れた順を保つ）。
pub fn collapse(records: impl IntoIterator<Item = UsnRecord>) -> Vec<Change> {
    let mut order: Vec<u64> = Vec::new();
    let mut map: HashMap<u64, Change> = HashMap::new();
    for r in records {
        let c = map.entry(r.frn).or_insert_with(|| {
            order.push(r.frn);
            Change {
                frn: r.frn,
                parent: r.parent,
                name: r.name.clone(),
                attributes: r.attributes,
                reasons: 0,
                deleted: false,
            }
        });
        c.parent = r.parent;
        c.name = r.name;
        c.attributes = r.attributes;
        c.reasons |= r.reason;
        // 削除のあとに同じ番号が再利用されることはまれ。最後のレコードで決める
        c.deleted = r.reason & USN_REASON_FILE_DELETE != 0;
    }
    order.into_iter().filter_map(|f| map.remove(&f)).collect()
}

/// ドロップで閉じるハンドル。
struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: 自分が開いた有効なハンドルを 1 度だけ閉じる。
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn open_volume(letter: char) -> Result<std::fs::File, UsnError> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x7)
        .open(format!(r"\\.\{letter}:"))
        .map_err(UsnError::Open)
}

fn drive_letter(root: &NormalizedPath) -> Option<char> {
    root.root().chars().next().filter(char::is_ascii_alphabetic)
}

/// ジャーナルの現在位置を問い合わせる。ジャーナルが無効なら `None`。
pub fn query_journal(root: &NormalizedPath) -> Result<Option<JournalState>, UsnError> {
    let Some(letter) = drive_letter(root) else {
        return Ok(None);
    };
    let vol = open_volume(letter)?;
    let mut data = USN_JOURNAL_DATA_V0::default();
    let mut ret = 0u32;
    // SAFETY: 出力先は USN_JOURNAL_DATA_V0 1 個分で、サイズを正しく渡している。読み取り専用の問い合わせ。
    let r = unsafe {
        DeviceIoControl(
            HANDLE(vol.as_raw_handle()),
            FSCTL_QUERY_USN_JOURNAL,
            None,
            0,
            Some(std::ptr::from_mut(&mut data).cast()),
            size_of::<USN_JOURNAL_DATA_V0>() as u32,
            Some(&mut ret),
            None,
        )
    };
    match r {
        Ok(()) => Ok(Some(JournalState {
            journal_id: data.UsnJournalID,
            next_usn: data.NextUsn,
        })),
        Err(_) => Ok(None),
    }
}

/// `since` 以降の変更を `index` に適用する。
pub fn apply_changes(index: &mut Index, since: &IndexMeta) -> Result<Outcome, UsnError> {
    let root = index.root_path().clone();
    let Some(now) = query_journal(&root)? else {
        return Ok(Outcome::NeedsFullScan("USN ジャーナルが無効"));
    };
    if since.journal_id == 0 || now.journal_id != since.journal_id {
        return Ok(Outcome::NeedsFullScan("USN ジャーナルが作り直された"));
    }
    let letter = drive_letter(&root).expect("query_journal が成功したならドライブ");
    let vol = open_volume(letter)?;
    let records = match read_records(&vol, since.next_usn, now) {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(Outcome::NeedsFullScan("USN ジャーナルが一周した")),
        Err(e) => return Err(e),
    };
    let changes = collapse(records);
    if changes.len() > MAX_CHANGES {
        return Ok(Outcome::NeedsFullScan("変更が多すぎる"));
    }
    if changes
        .iter()
        .any(|c| c.reasons & USN_REASON_HARD_LINK_CHANGE != 0)
    {
        return Ok(Outcome::NeedsFullScan("ハードリンクの増減"));
    }

    let root_dir = open_dir(&root)?;
    if index.frn(ROOT) == 0
        && let Some(frn) = file_id(&root_dir)
    {
        index.set_frn(ROOT, frn);
    }
    let n = changes.len();
    if let Err(reason) =
        apply_in_dependency_order(changes, |c, last| apply_one(index, &root_dir, c, last))
    {
        return Ok(Outcome::NeedsFullScan(reason));
    }
    Ok(Outcome::Applied {
        changes: n,
        state: now,
    })
}

/// 1 件の適用結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Applied {
    Done,
    /// 親がまだインデックスに無い（後の変更で作られるかもしれない）
    ParentMissing,
}

/// 親が後から作られる変更（新しいフォルダへの移動など）を後回しにしながら、進まなくなるまで繰り返す。
/// 最後まで親が見つからないものは `last = true` でもう一度呼ぶ（スキャン範囲の外として扱う）。
fn apply_in_dependency_order(
    mut pending: Vec<Change>,
    mut apply: impl FnMut(&Change, bool) -> Result<Applied, &'static str>,
) -> Result<(), &'static str> {
    loop {
        let mut deferred = Vec::new();
        let mut progressed = false;
        for c in pending {
            match apply(&c, false)? {
                Applied::Done => progressed = true,
                Applied::ParentMissing => deferred.push(c),
            }
        }
        if deferred.is_empty() {
            return Ok(());
        }
        if !progressed {
            for c in &deferred {
                apply(c, true)?;
            }
            return Ok(());
        }
        pending = deferred;
    }
}

fn apply_one(
    index: &mut Index,
    vol_hint: &Owned,
    c: &Change,
    last: bool,
) -> Result<Applied, &'static str> {
    let existing = index.nodes_by_frn(c.frn);
    if c.deleted {
        for id in existing {
            index.remove(id);
        }
        return Ok(Applied::Done);
    }
    let Some(&parent) = index.nodes_by_frn(c.parent).first() else {
        if !last {
            return Ok(Applied::ParentMissing);
        }
        // スキャン範囲の外へ出た（または外のまま）
        for id in existing {
            index.remove(id);
        }
        return Ok(Applied::Done);
    };
    let is_dir = c.attributes & ATTR_DIRECTORY != 0;
    let stat = if is_dir {
        None
    } else {
        stat_by_id(vol_hint, c.frn)
    };
    if !is_dir && stat.is_none() {
        // 消えた・開けない：あるなら外す
        for id in existing {
            index.remove(id);
        }
        return Ok(Applied::Done);
    }
    if let Some(s) = &stat
        && s.links > 1
    {
        return Err("ハードリンクのあるファイルが変わった");
    }
    let placeholder = c.attributes & (ATTR_RECALL_ON_DATA_ACCESS | ATTR_OFFLINE) != 0;
    if let Some(&id) = existing.first() {
        index.move_node(id, parent, &c.name);
        if let Some(s) = stat {
            index.update_file(id, s.size, s.alloc, s.modified, placeholder);
        }
    } else {
        let mut f = 0u16;
        if is_dir {
            f |= flags::DIR;
        }
        if c.attributes & ATTR_REPARSE_POINT != 0 {
            // タグは USN に無い。安全側でリンク扱い（中を辿らない）
            f |= flags::LINK;
        }
        if placeholder && !is_dir {
            f |= flags::PLACEHOLDER;
        }
        let (size, alloc, modified) = stat.map_or((0, 0, 0), |s| (s.size, s.alloc, s.modified));
        index.add(
            parent,
            &Entry {
                name: &c.name,
                flags: f,
                size,
                alloc,
                modified,
                frn: c.frn,
            },
        );
    }
    Ok(Applied::Done)
}

/// `start` から `now.next_usn` まで読む。一周して読めない部分があれば `None`。
fn read_records(
    vol: &std::fs::File,
    start: i64,
    now: JournalState,
) -> Result<Option<Vec<UsnRecord>>, UsnError> {
    let mut out = Vec::new();
    let mut usn = start;
    let mut buf = vec![0u64; 64 * 1024 / 8];
    while usn < now.next_usn {
        let input = READ_USN_JOURNAL_DATA_V0 {
            StartUsn: usn,
            ReasonMask: 0xFFFF_FFFF,
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: 0,
            UsnJournalID: now.journal_id,
        };
        let mut ret = 0u32;
        // SAFETY: 入力は READ_USN_JOURNAL_DATA_V0 1 個、出力は 8 バイト境界の buf。サイズは正しく渡している。
        let r = unsafe {
            DeviceIoControl(
                HANDLE(vol.as_raw_handle()),
                FSCTL_READ_USN_JOURNAL,
                Some(std::ptr::from_ref(&input).cast()),
                size_of::<READ_USN_JOURNAL_DATA_V0>() as u32,
                Some(buf.as_mut_ptr().cast()),
                (buf.len() * 8) as u32,
                Some(&mut ret),
                None,
            )
        };
        if let Err(e) = r {
            if e.code() == ERROR_JOURNAL_ENTRY_DELETED.to_hresult() {
                return Ok(None);
            }
            return Err(UsnError::Journal(e));
        }
        let bytes = ret as usize;
        // SAFETY: buf は少なくとも ret バイト書かれた u64 配列。u8 として読む。
        let raw = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), bytes) };
        if bytes < 8 {
            break;
        }
        let next = i64::from_le_bytes(raw[0..8].try_into().expect("8 バイト"));
        parse_records(&raw[8..], &mut out);
        if next <= usn {
            break;
        }
        usn = next;
    }
    Ok(Some(out))
}

/// USN_RECORD_V2 の列を読む（V3 以降や壊れたレコードは読み飛ばす）。
pub fn parse_records(mut b: &[u8], out: &mut Vec<UsnRecord>) {
    while b.len() >= 60 {
        let len = u32::from_le_bytes(b[0..4].try_into().expect("4")) as usize;
        if len < 60 || len > b.len() {
            break;
        }
        let rec = &b[..len];
        let major = u16::from_le_bytes([rec[4], rec[5]]);
        if major == 2 {
            let u64_at = |o: usize| u64::from_le_bytes(rec[o..o + 8].try_into().expect("8"));
            let u32_at = |o: usize| u32::from_le_bytes(rec[o..o + 4].try_into().expect("4"));
            let name_len = u16::from_le_bytes([rec[56], rec[57]]) as usize;
            let name_off = u16::from_le_bytes([rec[58], rec[59]]) as usize;
            if let Some(nb) = rec.get(name_off..name_off + name_len) {
                let units: Vec<u16> = nb
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_le_bytes(*c))
                    .collect();
                out.push(UsnRecord {
                    frn: u64_at(8),
                    parent: u64_at(16),
                    reason: u32_at(40),
                    attributes: u32_at(52),
                    name: String::from_utf16_lossy(&units),
                });
            }
        }
        b = &b[len..];
    }
}

fn open_dir(root: &NormalizedPath) -> Result<Owned, UsnError> {
    let wide = HSTRING::from(root.to_verbatim());
    // SAFETY: wide は NUL 終端の UTF-16。属性の読み取りだけを要求し、リンクは辿らない。
    let h = unsafe {
        CreateFileW(
            &wide,
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }
    .map_err(|e| UsnError::Open(std::io::Error::other(e)))?;
    Ok(Owned(h))
}

fn file_id(h: &Owned) -> Option<u64> {
    let mut info = FILE_ID_INFO::default();
    // SAFETY: 出力先は FILE_ID_INFO 1 個分。h は有効なハンドル。
    unsafe {
        GetFileInformationByHandleEx(
            h.0,
            FileIdInfo,
            std::ptr::from_mut(&mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
        .ok()?
    };
    Some(u64::from_le_bytes(
        info.FileId.Identifier[..8].try_into().ok()?,
    ))
}

struct Stat {
    size: u64,
    alloc: u64,
    modified: i64,
    links: u32,
}

/// ファイル参照番号で開いてサイズ等を取る（属性の読み取りのみ。クラウドの取得は起きない）。
fn stat_by_id(vol_hint: &Owned, frn: u64) -> Option<Stat> {
    let desc = FILE_ID_DESCRIPTOR {
        dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: FileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: frn as i64 },
    };
    // SAFETY: desc は有効な FILE_ID_DESCRIPTOR。vol_hint は同じボリューム上の有効なハンドル。
    let h = unsafe {
        OpenFileById(
            vol_hint.0,
            &desc,
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        )
        .ok()?
    };
    let h = Owned(h);
    let mut std_info = FILE_STANDARD_INFO::default();
    let mut basic = FILE_BASIC_INFO::default();
    // SAFETY: 出力先はそれぞれの構造体 1 個分。h は直前に開いた有効なハンドル。
    unsafe {
        GetFileInformationByHandleEx(
            h.0,
            FileStandardInfo,
            std::ptr::from_mut(&mut std_info).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
        .ok()?;
        GetFileInformationByHandleEx(
            h.0,
            FileBasicInfo,
            std::ptr::from_mut(&mut basic).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
        .ok()?;
    }
    Some(Stat {
        size: std_info.EndOfFile.max(0) as u64,
        alloc: std_info.AllocationSize.max(0) as u64,
        modified: basic.LastWriteTime,
        links: std_info.NumberOfLinks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Ioctl::{
        USN_REASON_CLOSE, USN_REASON_FILE_CREATE, USN_REASON_RENAME_NEW_NAME,
    };

    fn rec(frn: u64, parent: u64, reason: u32, name: &str) -> UsnRecord {
        UsnRecord {
            frn,
            parent,
            reason,
            attributes: 0x20,
            name: name.into(),
        }
    }

    #[test]
    fn collapse_keeps_last_state_in_first_seen_order() {
        let v = collapse([
            rec(2, 1, USN_REASON_FILE_CREATE, "a.tmp"),
            rec(3, 1, USN_REASON_FILE_CREATE, "dir"),
            rec(2, 3, USN_REASON_RENAME_NEW_NAME, "a.txt"),
            rec(4, 1, USN_REASON_FILE_CREATE, "gone"),
            rec(4, 1, USN_REASON_FILE_DELETE | USN_REASON_CLOSE, "gone"),
        ]);
        assert_eq!(v.iter().map(|c| c.frn).collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!((v[0].parent, v[0].name.as_str()), (3, "a.txt"));
        assert!(v[0].reasons & USN_REASON_FILE_CREATE != 0);
        assert!(!v[0].deleted);
        assert!(v[2].deleted);
    }

    #[test]
    fn dependent_changes_are_applied_after_their_parent() {
        // ファイル 2 が先に現れ、あとから作られるフォルダ 3 に入る（レビュー指摘のケース）
        let changes = collapse([
            rec(2, 1, USN_REASON_RENAME_NEW_NAME, "a.txt"),
            rec(3, 1, USN_REASON_FILE_CREATE, "new"),
            rec(2, 3, USN_REASON_RENAME_NEW_NAME, "a.txt"),
            rec(9, 77, USN_REASON_FILE_CREATE, "outside"),
        ]);
        let mut known: std::collections::HashSet<u64> = [1].into();
        let mut log = Vec::new();
        apply_in_dependency_order(changes, |c, last| {
            if known.contains(&c.parent) {
                known.insert(c.frn);
                log.push((c.frn, false));
                Ok(Applied::Done)
            } else if last {
                log.push((c.frn, true));
                Ok(Applied::Done)
            } else {
                Ok(Applied::ParentMissing)
            }
        })
        .unwrap();
        assert_eq!(log, vec![(3, false), (2, false), (9, true)]);
    }

    #[test]
    fn parses_v2_records_and_skips_others() {
        let mk = |major: u16, frn: u64, name: &str| {
            let n: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let len = (60 + n.len()).div_ceil(8) * 8;
            let mut r = vec![0u8; len];
            r[0..4].copy_from_slice(&(len as u32).to_le_bytes());
            r[4..6].copy_from_slice(&major.to_le_bytes());
            r[8..16].copy_from_slice(&frn.to_le_bytes());
            r[16..24].copy_from_slice(&5u64.to_le_bytes());
            r[40..44].copy_from_slice(&USN_REASON_FILE_CREATE.to_le_bytes());
            r[52..56].copy_from_slice(&0x10u32.to_le_bytes());
            r[56..58].copy_from_slice(&(n.len() as u16).to_le_bytes());
            r[58..60].copy_from_slice(&60u16.to_le_bytes());
            r[60..60 + n.len()].copy_from_slice(&n);
            r
        };
        let mut buf = mk(2, 7, "新しいフォルダー");
        buf.extend(mk(3, 8, "v3"));
        buf.extend(mk(2, 9, "x"));
        buf.extend([1, 2, 3]); // 半端なごみ
        let mut out = Vec::new();
        parse_records(&buf, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].name, "新しいフォルダー");
        assert_eq!(out[0].parent, 5);
        assert_eq!(out[1].frn, 9);
    }
}

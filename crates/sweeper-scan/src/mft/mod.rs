//! MFT 直読み（PLAN.md「読み取り方式」1）。管理者権限と NTFS が必要。
//!
//! 1. `\\.\C:` を読み取り専用で開き、`FSCTL_GET_NTFS_VOLUME_DATA` でレコード長と MFT の位置を得る
//! 2. レコード 0（$MFT 自身）のデータランから MFT 全体の位置を知り、大きなバッファで順に読む
//! 3. レコードの解析は rayon で並列化し、拡張レコードを基本レコードへ合流させる
//! 4. ルート（レコード 5）から幅優先でツリーを組み、[`Index`] を作る
//!
//! ボリュームは読むだけで、書き込みや FSCTL による変更は一切しない。

pub mod record;

use std::fs::File;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rayon::prelude::*;
use sweeper_core::NormalizedPath;
use sweeper_index::{Entry, Index, NodeId, ROOT, flags};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{FSCTL_GET_NTFS_VOLUME_DATA, NTFS_VOLUME_DATA_BUFFER};

use crate::dir::{
    ATTR_OFFLINE, ATTR_RECALL_ON_DATA_ACCESS, ATTR_REPARSE_POINT, REPARSE_NAME_SURROGATE,
};
use record::{RecordPart, apply_fixups, mft_data_runs, parse_record};

/// ルートディレクトリのレコード番号。
const ROOT_RECORD: u64 = 5;
/// 1 回に読む量。
const CHUNK: usize = 8 << 20;

#[derive(Debug, thiserror::Error)]
pub enum MftError {
    #[error("ボリュームを開けません: {0}")]
    Open(std::io::Error),
    #[error("NTFS の情報を取得できません: {0}")]
    VolumeData(windows::core::Error),
    #[error("MFT の読み取りに失敗しました: {0}")]
    Read(std::io::Error),
    #[error("MFT の形式が想定外です: {0}")]
    Format(&'static str),
    #[error("キャンセルされました")]
    Cancelled,
}

/// 進捗の数え先。
pub struct MftProgress<'a> {
    pub records: &'a AtomicU64,
    pub cancel: &'a AtomicBool,
}

/// レコード番号ごとに合流させた情報。
#[derive(Debug, Clone, Default)]
struct Merged {
    in_use: bool,
    is_dir: bool,
    sequence: u16,
    attributes: u32,
    modified: i64,
    size: u64,
    alloc: u64,
    index_alloc: u64,
    reparse_tag: Option<u32>,
}

/// ドライブ（`C:\` のような NormalizedPath）を MFT から読んでツリーを作る。
pub fn scan_volume(root: &NormalizedPath, progress: &MftProgress<'_>) -> Result<Index, MftError> {
    let letter = root
        .root()
        .chars()
        .next()
        .filter(|c| c.is_ascii_alphabetic() && root.components().next().is_none())
        .ok_or(MftError::Format("ドライブのルートではありません"))?;
    let vol = std::fs::OpenOptions::new()
        .read(true)
        // 他のプロセスの読み書きを妨げない
        .share_mode(0x7)
        .open(format!(r"\\.\{letter}:"))
        .map_err(MftError::Open)?;
    let data = volume_data(&vol)?;
    let parts = read_all_records(&vol, &data, progress)?;
    Ok(build_index(root.clone(), parts))
}

fn volume_data(vol: &File) -> Result<NTFS_VOLUME_DATA_BUFFER, MftError> {
    let mut out = NTFS_VOLUME_DATA_BUFFER::default();
    let mut returned = 0u32;
    // SAFETY: vol は開いているボリュームハンドル。出力先は NTFS_VOLUME_DATA_BUFFER 1 個分で、
    // そのサイズを正しく渡している。読み取り専用の問い合わせ。
    unsafe {
        DeviceIoControl(
            HANDLE(vol.as_raw_handle()),
            FSCTL_GET_NTFS_VOLUME_DATA,
            None,
            0,
            Some(std::ptr::from_mut(&mut out).cast()),
            size_of::<NTFS_VOLUME_DATA_BUFFER>() as u32,
            Some(&mut returned),
            None,
        )
        .map_err(MftError::VolumeData)?
    };
    Ok(out)
}

fn read_all_records(
    vol: &File,
    v: &NTFS_VOLUME_DATA_BUFFER,
    progress: &MftProgress<'_>,
) -> Result<Vec<RecordPart>, MftError> {
    let rec_size = v.BytesPerFileRecordSegment as usize;
    let cluster = u64::from(v.BytesPerCluster);
    if !(512..=65536).contains(&rec_size) || cluster == 0 || v.MftStartLcn <= 0 {
        return Err(MftError::Format("レコード長またはクラスタ長が不正"));
    }
    // レコード 0 を読み、$MFT のデータランを得る
    let mut rec0 = vec![0u8; rec_size];
    vol.seek_read(&mut rec0, v.MftStartLcn as u64 * cluster)
        .map_err(MftError::Read)?;
    if !apply_fixups(&mut rec0) {
        return Err(MftError::Format("レコード 0 のフィックスアップ不整合"));
    }
    let runs = mft_data_runs(&rec0).ok_or(MftError::Format("$MFT のデータランが無い"))?;
    let valid = u64::try_from(v.MftValidDataLength).unwrap_or(0);

    let mut parts = Vec::new();
    let mut record_no = 0u64;
    let mut done_bytes = 0u64;
    let mut buf = vec![0u8; CHUNK];
    for (lcn, clusters) in runs {
        let run_bytes = clusters * cluster;
        let Some(lcn) = lcn else {
            // スパース部分（通常ない）はレコード番号だけ進める
            record_no += run_bytes / rec_size as u64;
            done_bytes += run_bytes;
            continue;
        };
        let mut pos = 0u64;
        while pos < run_bytes && done_bytes < valid {
            if progress.cancel.load(Ordering::Relaxed) {
                return Err(MftError::Cancelled);
            }
            let want = (run_bytes - pos).min(CHUNK as u64).min(valid - done_bytes) as usize;
            let want = want / rec_size * rec_size;
            if want == 0 {
                break;
            }
            let chunk = &mut buf[..want];
            vol.seek_read(chunk, lcn as u64 * cluster + pos)
                .map_err(MftError::Read)?;
            let first = record_no;
            let mut parsed: Vec<RecordPart> = chunk
                .par_chunks_mut(rec_size)
                .enumerate()
                .filter_map(|(i, r)| {
                    if !apply_fixups(r) {
                        return None;
                    }
                    parse_record(r, first + i as u64)
                })
                .collect();
            parts.append(&mut parsed);
            let n = (want / rec_size) as u64;
            record_no += n;
            progress.records.fetch_add(n, Ordering::Relaxed);
            pos += want as u64;
            done_bytes += want as u64;
        }
    }
    // $MFT が断片化してデータランが拡張レコードに続いていると、レコード 0 だけでは全体を読めない。
    // 欠けたまま成功にせず、呼び出し側に通常走査へ切り替えさせる（レビュー指摘）
    check_coverage(done_bytes, valid, rec_size as u64)?;
    Ok(parts)
}

/// 読めた量が MFT の有効長に足りているか（端数のレコード 1 件分未満は許す）。
fn check_coverage(done: u64, valid: u64, rec_size: u64) -> Result<(), MftError> {
    if done + rec_size <= valid {
        return Err(MftError::Format(
            "$MFT のデータランが有効長に足りない（拡張レコードに続きがある）",
        ));
    }
    Ok(())
}

/// レコードの断片からツリーを組む（純粋関数。テスト対象）。
fn build_index(root: NormalizedPath, parts: Vec<RecordPart>) -> Index {
    let max = parts
        .iter()
        .map(|p| p.number.max(p.base))
        .max()
        .unwrap_or(0) as usize;
    let mut recs = vec![Merged::default(); max + 1];
    // （親, 子, 名前）
    let mut edges: Vec<(u64, u64, String)> = Vec::new();
    for p in parts {
        let m = &mut recs[p.base as usize];
        if p.base == p.number {
            m.in_use = true;
            m.is_dir = p.is_dir;
            m.sequence = p.sequence;
        }
        if let Some(si) = p.std_info {
            m.attributes = si.attributes;
            m.modified = si.modified;
        }
        if let Some((s, a)) = p.data {
            m.size += s;
            m.alloc += a;
        }
        m.size += p.ads.0;
        m.alloc += p.ads.1;
        m.index_alloc += p.index_alloc;
        if p.reparse_tag.is_some() {
            m.reparse_tag = p.reparse_tag;
        }
        for (parent, name) in p.names {
            if !(parent == ROOT_RECORD && p.base == ROOT_RECORD) {
                edges.push((parent, p.base, name));
            }
        }
    }
    edges.sort_unstable_by_key(|e| e.0);

    let mut ix = Index::new(root);
    let frn = |rec: u64, m: &Merged| (u64::from(m.sequence) << 48) | rec;
    match recs.get(ROOT_RECORD as usize) {
        Some(r) if r.in_use => ix.set_frn(ROOT, frn(ROOT_RECORD, r)),
        _ => return ix,
    }
    let mut counted = vec![false; recs.len()];
    let mut queue: std::collections::VecDeque<(u64, NodeId)> = [(ROOT_RECORD, ROOT)].into();
    let mut visited_dir = vec![false; recs.len()];
    visited_dir[ROOT_RECORD as usize] = true;
    while let Some((rec, node)) = queue.pop_front() {
        let start = edges.partition_point(|e| e.0 < rec);
        for (_, child, name) in edges[start..].iter().take_while(|e| e.0 == rec) {
            let Some(m) = recs.get(*child as usize).filter(|m| m.in_use) else {
                continue;
            };
            let mut f = 0u16;
            let is_link = m.attributes & ATTR_REPARSE_POINT != 0
                && m.reparse_tag
                    .is_none_or(|t| t == 0 || t & REPARSE_NAME_SURROGATE != 0);
            if m.is_dir {
                f |= flags::DIR;
            }
            if is_link {
                f |= flags::LINK;
            }
            if !m.is_dir {
                if m.attributes & (ATTR_RECALL_ON_DATA_ACCESS | ATTR_OFFLINE) != 0 {
                    f |= flags::PLACEHOLDER;
                }
                if counted[*child as usize] {
                    f |= flags::HARDLINK_DUP;
                }
                counted[*child as usize] = true;
            }
            let (size, alloc) = if m.is_dir {
                (0, m.index_alloc)
            } else {
                (m.size, m.alloc)
            };
            let id = ix.add(
                node,
                &Entry {
                    name,
                    flags: f,
                    size,
                    alloc,
                    modified: m.modified,
                    frn: frn(*child, m),
                },
            );
            if m.is_dir && !is_link && !visited_dir[*child as usize] {
                visited_dir[*child as usize] = true;
                queue.push_back((*child, id));
            }
        }
    }
    ix
}

#[cfg(test)]
mod tests {
    use super::record::RecordPart;
    use super::*;

    fn part(
        number: u64,
        base: u64,
        dir: bool,
        names: &[(u64, &str)],
        data: Option<(u64, u64)>,
    ) -> RecordPart {
        RecordPart {
            number,
            base,
            is_dir: dir,
            std_info: Some(record::StdInfo {
                modified: 1,
                attributes: if dir { 0x10 } else { 0x20 },
            }),
            data,
            names: names.iter().map(|(p, n)| (*p, (*n).to_owned())).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn builds_tree_from_parts() {
        let root = NormalizedPath::new(r"C:\").unwrap();
        let parts = vec![
            part(5, 5, true, &[(5, ".")], None),
            part(0, 0, false, &[(5, "$MFT")], Some((1 << 20, 1 << 20))),
            part(30, 30, true, &[(5, "Users")], None),
            part(
                31,
                31,
                false,
                &[(30, "a.txt"), (5, "link-to-a.txt")],
                Some((100, 4096)),
            ),
            // 拡張レコードの $DATA が基本レコードに合流する
            part(32, 32, false, &[(30, "big.bin")], None),
            RecordPart {
                number: 90,
                base: 32,
                data: Some((5000, 8192)),
                ..Default::default()
            },
            // 親が使われていない（削除済み）→ 孤児は出ない
            part(40, 40, false, &[(99, "orphan")], Some((1, 0))),
        ];
        let ix = build_index(root, parts);
        let t = ix.totals();
        assert_eq!(t.files, 3, "ハードリンクは 1 回だけ");
        assert_eq!(t.dirs, 1);
        assert_eq!(t.size, (1 << 20) + 100 + 5000);
        let users = ix.children(ROOT).find(|&c| ix.name(c) == "Users").unwrap();
        let big = ix
            .children(users)
            .find(|&c| ix.name(c) == "big.bin")
            .unwrap();
        assert_eq!(ix.totals_of(big).alloc, 8192);
        // ハードリンクの片方だけが重複扱い
        let dups = (0..ix.len() as u32)
            .filter(|&i| ix.flags(i) & flags::HARDLINK_DUP != 0)
            .count();
        assert_eq!(dups, 1);
    }

    #[test]
    fn links_are_not_descended_and_cycles_are_safe() {
        let root = NormalizedPath::new(r"C:\").unwrap();
        let mut junction = part(20, 20, true, &[(5, "J")], None);
        junction.std_info = Some(record::StdInfo {
            modified: 0,
            attributes: 0x10 | ATTR_REPARSE_POINT,
        });
        junction.reparse_tag = Some(0xA000_0003);
        let parts = vec![
            part(5, 5, true, &[(5, ".")], None),
            junction,
            // 壊れた MFT で J の下に子がいても辿らない
            part(21, 21, false, &[(20, "inside")], Some((1, 0))),
            // 自分を親にする壊れたディレクトリ
            part(22, 22, true, &[(5, "loop"), (22, "self")], None),
        ];
        let ix = build_index(root, parts);
        let j = ix.children(ROOT).find(|&c| ix.name(c) == "J").unwrap();
        assert_ne!(ix.flags(j) & flags::LINK, 0);
        assert_eq!(ix.children(j).count(), 0);
        assert_eq!(ix.totals().files, 0);
    }

    #[test]
    fn incomplete_runlist_is_an_error() {
        assert!(check_coverage(4096 * 100, 4096 * 100, 1024).is_ok());
        assert!(check_coverage(4096 * 100, 4096 * 100 + 512, 1024).is_ok());
        assert!(matches!(
            check_coverage(4096 * 50, 4096 * 100, 1024),
            Err(MftError::Format(_))
        ));
    }

    #[test]
    fn missing_root_gives_empty_index() {
        let ix = build_index(NormalizedPath::new(r"C:\").unwrap(), vec![]);
        assert!(ix.is_empty());
    }
}

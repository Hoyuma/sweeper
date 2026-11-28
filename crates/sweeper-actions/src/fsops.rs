//! 低レベルのファイル削除。**このモジュールの関数は GuardedPath から辿ったパスにしか使わない**
//! （呼び出し元は delete.rs / quarantine.rs だけ）。CLAUDE.md の例外として、ここでだけ削除 API を許可する。
//!
//! - リパースポイント（ジャンクション・シンボリックリンク）は辿らず、リンクそのものだけを消す
//! - 中身を消すときはディレクトリ一覧（sweeper-scan の dir::list、リンク非追従）で列挙する
//! - 使用中・アクセス拒否は失敗ではなく「飛ばした」として報告し、残りを続ける

use std::path::{Path, PathBuf};

use serde::Serialize;
use sweeper_core::NormalizedPath;
use sweeper_guard::Guard;
use sweeper_scan::dir::{self, Buffer, ListMode};

/// 飛ばした理由。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SkipReason {
    /// 他のプロセスが使用中
    InUse,
    /// アクセスが拒否された
    AccessDenied,
    /// 新しすぎる（min_age より新しい）
    TooNew,
    /// すでに無い
    Gone,
    /// 保護ガードが拒否した（配下の Git リポジトリ・保護フォルダなど）。その配下には入らない
    Protected,
    /// その他のエラー
    Error,
}

/// 削除の集計。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteReport {
    pub files: u64,
    pub dirs: u64,
    /// 解放した割当サイズ
    pub freed: u64,
    pub skipped: u64,
    /// 飛ばしたものの例（最大 20 件）
    pub skipped_examples: Vec<(String, SkipReason)>,
}

impl DeleteReport {
    fn skip(&mut self, p: &Path, r: SkipReason) {
        self.skipped += 1;
        if self.skipped_examples.len() < 20 {
            self.skipped_examples.push((p.display().to_string(), r));
        }
    }

    pub fn merge(&mut self, o: DeleteReport) {
        self.files += o.files;
        self.dirs += o.dirs;
        self.freed += o.freed;
        self.skipped += o.skipped;
        for e in o.skipped_examples {
            if self.skipped_examples.len() < 20 {
                self.skipped_examples.push(e);
            }
        }
    }
}

pub fn classify(e: &std::io::Error) -> SkipReason {
    // ERROR_SHARING_VIOLATION(32) / ERROR_LOCK_VIOLATION(33) / ERROR_USER_MAPPED_FILE(1224)
    match e.raw_os_error() {
        Some(32 | 33 | 1224) => SkipReason::InUse,
        Some(5) => SkipReason::AccessDenied,
        Some(2 | 3) => SkipReason::Gone,
        _ => SkipReason::Error,
    }
}

/// `\\?\` 付きで長いパスも扱えるようにする。
fn verbatim(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if s.starts_with(r"\\?\") {
        p.to_path_buf()
    } else if let Some(unc) = s.strip_prefix(r"\\") {
        PathBuf::from(format!(r"\\?\UNC\{unc}"))
    } else {
        PathBuf::from(format!(r"\\?\{s}"))
    }
}

/// ファイル（またはファイルのシンボリックリンク）を 1 つ消す。読み取り専用属性なら外してから消す。
#[allow(clippy::disallowed_methods)] // GuardedPath 由来のパスにだけ使う（モジュール冒頭の説明）
pub(crate) fn remove_file(p: &Path) -> std::io::Result<()> {
    let v = verbatim(p);
    match std::fs::remove_file(&v) {
        Err(e) if e.raw_os_error() == Some(5) => {
            let meta = std::fs::symlink_metadata(&v)?;
            let mut perm = meta.permissions();
            if perm.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                perm.set_readonly(false);
                std::fs::set_permissions(&v, perm)?;
                std::fs::remove_file(&v)
            } else {
                Err(e)
            }
        }
        other => other,
    }
}

/// 空のディレクトリ、またはディレクトリのリンク（ジャンクション等。リンク先は消えない）を消す。
#[allow(clippy::disallowed_methods)] // GuardedPath 由来のパスにだけ使う
pub(crate) fn remove_dir(p: &Path) -> std::io::Result<()> {
    std::fs::remove_dir(verbatim(p))
}

/// 名前を変える（同じボリューム内の移動。別ボリュームなら失敗する＝コピーはしない）。
#[allow(clippy::disallowed_methods)] // 隔離・復元でだけ使う
pub(crate) fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(verbatim(from), verbatim(to))
}

const ATTR_DIRECTORY: u32 = 0x10;
const ATTR_REPARSE_POINT: u32 = 0x400;

/// `dir` の中身を消す（`dir` 自体は残す）。`cutoff`（FILETIME）より新しいファイルは残す。
///
/// `guard` があれば配下の 1 件ずつにも保護を当てる：フォルダはガードを通し（配下の Git リポジトリや
/// 保護フォルダを見つける）、拒否されたらその配下には入らない。ファイルは字句で判定する。
/// `guard` が無いのは隔離先の中（完全削除）だけ。
pub(crate) fn delete_contents(
    dir_path: &Path,
    cutoff: Option<i64>,
    guard: Option<&Guard>,
) -> DeleteReport {
    let mut report = DeleteReport::default();
    let mut mode = ListMode::IdExtd;
    let mut buf = Buffer::default();
    delete_contents_inner(dir_path, cutoff, guard, &mut mode, &mut buf, &mut report);
    report
}

/// 配下の 1 件が保護に当たるか。
fn denied(guard: Option<&Guard>, p: &Path, is_dir: bool) -> bool {
    let Some(g) = guard else {
        return false;
    };
    let s = p.to_string_lossy();
    if is_dir {
        !g.check(&s).allowed()
    } else {
        match NormalizedPath::new(&s) {
            Ok(n) => g.check_lexical(&n).is_err(),
            Err(_) => true,
        }
    }
}

fn delete_contents_inner(
    dir_path: &Path,
    cutoff: Option<i64>,
    guard: Option<&Guard>,
    mode: &mut ListMode,
    buf: &mut Buffer,
    report: &mut DeleteReport,
) {
    let entries = match dir::list(&verbatim(dir_path).to_string_lossy(), mode, buf) {
        Ok(v) => v,
        Err(e) => {
            let io = std::io::Error::from_raw_os_error(e.code().0 & 0xFFFF);
            report.skip(dir_path, classify(&io));
            return;
        }
    };
    for e in entries {
        let p = dir_path.join(&e.name);
        let is_link = e.attributes & ATTR_REPARSE_POINT != 0;
        let is_dir = e.attributes & ATTR_DIRECTORY != 0;
        // リンクはリンクそのものを字句で、フォルダはガードで判定する
        if denied(guard, &p, is_dir && !is_link) {
            report.skip(&p, SkipReason::Protected);
            continue;
        }
        if is_link {
            // リンクは辿らずリンクそのものだけ消す（リンク先は無傷）
            let r = if is_dir {
                remove_dir(&p)
            } else {
                remove_file(&p)
            };
            match r {
                Ok(()) => report.files += 1,
                Err(err) => report.skip(&p, classify(&err)),
            }
        } else if is_dir {
            delete_contents_inner(&p, cutoff, guard, mode, buf, report);
            // 中身が残っていれば消えない（新しいファイル・使用中）。それは失敗ではない
            if remove_dir(&p).is_ok() {
                report.dirs += 1;
            }
        } else {
            if cutoff.is_some_and(|c| e.modified > c) {
                report.skip(&p, SkipReason::TooNew);
                continue;
            }
            match remove_file(&p) {
                Ok(()) => {
                    report.files += 1;
                    report.freed += e.alloc;
                }
                Err(err) => report.skip(&p, classify(&err)),
            }
        }
    }
}

/// `p` 自体を消す（ディレクトリなら中身ごと。リンクならリンクだけ）。
pub(crate) fn delete_entry(
    p: &Path,
    is_dir: bool,
    is_link: bool,
    guard: Option<&Guard>,
) -> DeleteReport {
    let mut report = DeleteReport::default();
    if is_link {
        let r = if is_dir {
            remove_dir(p)
        } else {
            remove_file(p)
        };
        match r {
            Ok(()) => report.files += 1,
            Err(e) => report.skip(p, classify(&e)),
        }
        return report;
    }
    if !is_dir {
        let alloc =
            std::fs::symlink_metadata(verbatim(p)).map_or(0, |m| m.len().div_ceil(4096) * 4096);
        match remove_file(p) {
            Ok(()) => {
                report.files += 1;
                report.freed += alloc;
            }
            Err(e) => report.skip(p, classify(&e)),
        }
        return report;
    }
    report = delete_contents(p, None, guard);
    match remove_dir(p) {
        Ok(()) => report.dirs += 1,
        Err(e) => report.skip(p, classify(&e)),
    }
    report
}

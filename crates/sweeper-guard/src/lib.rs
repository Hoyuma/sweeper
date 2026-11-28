//! 保護ガード（PLAN.md「安全設計 1」）。すべての削除・移動はここを通る。
//!
//! [`Guard::check`] が `Allow` を返したときだけ [`GuardedPath`] が手に入る。`GuardedPath` は
//! このクレートの外では作れないので、sweeper-actions が `GuardedPath` しか受け取らなければ、
//! ガードを通っていないパスを消す経路は型の上で存在しない。
//!
//! 判定の手順：
//! 1. 入力を字句で正規化し、保護に当たれば拒否
//! 2. リパースポイントを辿らずにハンドルを開き、`GetFinalPathNameByHandleW` で実体パスを取り直す
//!    （8.3 短縮名・大小文字・祖先のジャンクションが解決される）。実体パスでも保護を判定
//! 3. Git リポジトリの中なら、.gitignore された開発キャッシュだけを許す
//! 4. File ID・サイズ・更新日時を記録（実行直前の再検証で使う）

pub mod discover;
pub mod git;
pub mod protect;

use std::path::Path;

use serde::Serialize;
use sweeper_core::NormalizedPath;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_STANDARD_INFO, FileBasicInfo, FileIdInfo, FileStandardInfo,
    GetFileInformationByHandleEx, GetFinalPathNameByHandleW, OPEN_EXISTING, VOLUME_NAME_DOS,
};
use windows::core::HSTRING;

pub use discover::{Discovered, GuardSettings};
pub use protect::{ProtectKind, Protection, ProtectionSet, is_important_extension};

const ATTR_DIRECTORY: u32 = 0x10;
const ATTR_REPARSE_POINT: u32 = 0x400;

/// 拒否の理由。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, thiserror::Error)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum DenyReason {
    #[error("保護されています（{}）", .0.matched)]
    Protected(Protection),
    #[error("パスが不正です: {0}")]
    InvalidPath(String),
    #[error("見つからないか開けません: {0}")]
    Unavailable(String),
    #[error("Git リポジトリの中です（{repo}）")]
    GitRepo { repo: String },
}

/// ファイルの同一性（スキャン時と実行時で一致するか確かめる）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileIdentity {
    pub volume_serial: u64,
    pub file_id: u128,
    pub size: u64,
    pub alloc: u64,
    /// FILETIME
    pub modified: i64,
    pub attributes: u32,
}

/// ガードを通過したパス。このクレートの外では作れない。
#[derive(Debug, Clone)]
pub struct GuardedPath {
    path: NormalizedPath,
    identity: FileIdentity,
    needs_individual_check: bool,
}

impl GuardedPath {
    /// 実体パス（ハンドルから取り直したもの）。
    pub fn path(&self) -> &NormalizedPath {
        &self.path
    }
    pub fn identity(&self) -> &FileIdentity {
        &self.identity
    }
    pub fn is_dir(&self) -> bool {
        self.identity.attributes & ATTR_DIRECTORY != 0
    }
    /// リパースポイント（消すならリンクそのものだけ。中は辿らない）。
    pub fn is_link(&self) -> bool {
        self.identity.attributes & ATTR_REPARSE_POINT != 0
    }
    /// 大事な拡張子なので自動では選ばない（1 件ずつチェックが必要）。
    pub fn needs_individual_check(&self) -> bool {
        self.needs_individual_check
    }
}

/// 判定結果。
#[derive(Debug, Clone)]
pub enum Verdict {
    Allow(GuardedPath),
    Deny(DenyReason),
}

impl Verdict {
    pub fn allowed(&self) -> bool {
        matches!(self, Verdict::Allow(_))
    }
}

/// 保護ガード。
#[derive(Debug, Clone)]
pub struct Guard {
    set: ProtectionSet,
}

impl Guard {
    pub fn new(set: ProtectionSet) -> Self {
        Self { set }
    }

    /// 実行環境から保護対象を集めて作る。
    pub fn from_environment(settings: &GuardSettings) -> (Self, Vec<Discovered>) {
        let (set, found) = discover::discover(settings);
        (Self::new(set), found)
    }

    pub fn protection_set(&self) -> &ProtectionSet {
        &self.set
    }

    /// 字句だけの判定（ファイルシステムに触れない）。表示用・事前の絞り込み用。
    pub fn check_lexical(&self, p: &NormalizedPath) -> Result<(), DenyReason> {
        match self.set.check(p) {
            Some(prot) => Err(DenyReason::Protected(prot)),
            None => Ok(()),
        }
    }

    /// 実ファイルに対する判定。削除・移動の前に必ずこれを通す。
    pub fn check(&self, input: &str) -> Verdict {
        match self.check_inner(input, &[]) {
            Ok(g) => Verdict::Allow(g),
            Err(r) => Verdict::Deny(r),
        }
    }

    /// 重複ファイルを消すときの判定（ADR-0010）。[`Guard::check`] と同じ手順だが、
    /// ユーザーが「重複の削除を許可」したフォルダ（`allowed`）の中では既定保護（個人フォルダ・
    /// 同期フォルダ・業務フォルダ）だけを通す。絶対保護・Git リポジトリ・リンクの扱いは変わらない。
    /// ドライブ直下の許可は無視する（ドライブ全体を許すことになるため）。
    /// 「必ず 1 つ残す」は呼び出し側（`sweeper_dupes::validate_selection`）で確かめる。
    pub fn check_duplicate(&self, input: &str, allowed: &[NormalizedPath]) -> Verdict {
        match self.check_inner(input, allowed) {
            Ok(g) => Verdict::Allow(g),
            Err(r) => Verdict::Deny(r),
        }
    }

    /// 字句の判定。`allowed` の中なら既定保護は通す（絶対保護は通さない）。
    fn check_lexical_in(
        &self,
        p: &NormalizedPath,
        allowed: &[NormalizedPath],
    ) -> Result<(), DenyReason> {
        match self.set.check(p) {
            Some(prot) if !prot.kind.is_absolute() && dup_allowed(p, allowed) => Ok(()),
            Some(prot) => Err(DenyReason::Protected(prot)),
            None => Ok(()),
        }
    }

    fn check_inner(
        &self,
        input: &str,
        allowed: &[NormalizedPath],
    ) -> Result<GuardedPath, DenyReason> {
        let lexical =
            NormalizedPath::new(input).map_err(|e| DenyReason::InvalidPath(e.to_string()))?;
        self.check_lexical_in(&lexical, allowed)?;

        let handle =
            open_no_follow(&lexical).map_err(|e| DenyReason::Unavailable(e.to_string()))?;
        let final_path = final_path(&handle)
            .and_then(|s| NormalizedPath::new(&s).ok())
            .ok_or_else(|| DenyReason::Unavailable(lexical.as_str().to_owned()))?;
        // 実体パスでも判定する（ジャンクション越しに許可フォルダの外へ出ていれば既定保護が効く）
        self.check_lexical_in(&final_path, allowed)?;
        let identity = identity(&handle)
            .ok_or_else(|| DenyReason::Unavailable(final_path.as_str().to_owned()))?;
        drop(handle);

        let fs_path = Path::new(final_path.as_str());
        if let Some(repo) = git::find_repo_root(fs_path)
            && !git::is_ignored_dev_cache(&repo, fs_path)
        {
            return Err(DenyReason::GitRepo {
                repo: repo.display().to_string(),
            });
        }

        let needs_individual_check = identity.attributes & ATTR_DIRECTORY == 0
            && final_path.file_name().is_some_and(is_important_extension);
        Ok(GuardedPath {
            path: final_path,
            identity,
            needs_individual_check,
        })
    }
}

/// 重複の削除を許可したフォルダの中か。ドライブ直下の許可は数えない。
pub fn dup_allowed(p: &NormalizedPath, allowed: &[NormalizedPath]) -> bool {
    allowed
        .iter()
        .any(|a| a.parent().is_some() && p.starts_with(a))
}

/// ドロップで閉じるハンドル。
struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: 自分が開いた有効なハンドルを 1 度だけ閉じる。
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// リパースポイントを辿らずに属性読み取りで開く。
fn open_no_follow(p: &NormalizedPath) -> windows::core::Result<Owned> {
    let wide = HSTRING::from(p.to_verbatim());
    // SAFETY: wide は NUL 終端の UTF-16。属性の読み取りだけを要求し、
    // OPEN_REPARSE_POINT でリンク先ではなくリンクそのものを開く。
    let h = unsafe {
        CreateFileW(
            &wide,
            FILE_READ_ATTRIBUTES.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )?
    };
    Ok(Owned(h))
}

fn final_path(h: &Owned) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: buf は要素数付きのスライス。h は有効なハンドル。
        let n = unsafe {
            GetFinalPathNameByHandleW(
                h.0,
                &mut buf,
                windows::Win32::Storage::FileSystem::GETFINALPATHNAMEBYHANDLE_FLAGS(
                    FILE_NAME_NORMALIZED.0 | VOLUME_NAME_DOS.0,
                ),
            )
        } as usize;
        if n == 0 {
            return None;
        }
        if n < buf.len() {
            return Some(String::from_utf16_lossy(&buf[..n]));
        }
        if n > 32_768 {
            return None;
        }
        buf.resize(n + 1, 0);
    }
}

fn identity(h: &Owned) -> Option<FileIdentity> {
    let mut id = FILE_ID_INFO::default();
    let mut basic = FILE_BASIC_INFO::default();
    let mut std_info = FILE_STANDARD_INFO::default();
    // SAFETY: 出力先はそれぞれの構造体 1 個分。h は有効なハンドル。
    unsafe {
        GetFileInformationByHandleEx(
            h.0,
            FileIdInfo,
            std::ptr::from_mut(&mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
        .ok()?;
        GetFileInformationByHandleEx(
            h.0,
            FileBasicInfo,
            std::ptr::from_mut(&mut basic).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
        .ok()?;
        GetFileInformationByHandleEx(
            h.0,
            FileStandardInfo,
            std::ptr::from_mut(&mut std_info).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
        .ok()?;
    }
    Some(FileIdentity {
        volume_serial: id.VolumeSerialNumber,
        file_id: u128::from_le_bytes(id.FileId.Identifier),
        size: std_info.EndOfFile.max(0) as u64,
        alloc: std_info.AllocationSize.max(0) as u64,
        modified: basic.LastWriteTime,
        attributes: basic.FileAttributes,
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod serde_tests {
    use super::*;

    #[test]
    fn deny_reason_json_has_type_and_kind() {
        let r = DenyReason::Protected(Protection {
            kind: ProtectKind::KnownFolder,
            matched: "Documents".into(),
        });
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["type"], "protected");
        assert_eq!(v["kind"], "knownFolder");
        assert_eq!(v["matched"], "Documents");
    }
}

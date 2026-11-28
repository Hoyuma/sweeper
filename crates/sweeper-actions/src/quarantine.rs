//! 隔離（PLAN.md「安全設計 4」、ADR-0002 の 1）。
//!
//! - 隔離先は同じボリュームの `\$SweeperQuarantine\<操作ID>\<記録ID>\<元の名前>`。同一ボリューム内の移動なので一瞬で、
//!   別ボリュームへのコピーは決してしない（移動できなければ失敗＝元のまま）
//! - 隔離先のルートは Administrators と SYSTEM だけの ACL、非表示属性。ガードは `$` で始まる場所を常に拒否するので、
//!   隔離先はこのモジュールの [`QuarantinePath`] でだけ扱う（ユーザー定義ルールからは触れない）
//! - 元のパス・ACL（SDDL）・タイムスタンプ・属性を記録し、復元時にすべて戻す

use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sweeper_core::NormalizedPath;
use sweeper_core::acl::{ADMIN_ONLY_SDDL, get_dacl_sddl, set_dacl_sddl};
use sweeper_guard::GuardedPath;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM, FILE_BASIC_INFO, FILE_FLAGS_AND_ATTRIBUTES,
    FileBasicInfo, SetFileAttributesW, SetFileInformationByHandle,
};
use windows::core::HSTRING;

use crate::fsops::{self, DeleteReport};

/// 隔離フォルダの名前（ボリューム直下）。
pub const QUARANTINE_DIR: &str = "$SweeperQuarantine";

/// 隔離先の置き場所。
#[derive(Debug, Clone)]
pub enum Location {
    /// 対象と同じボリュームの直下（本番・管理者）
    PerVolume,
    /// 固定のフォルダ（テスト・非管理者の縮退モード）
    Fixed(PathBuf),
}

/// 隔離したものを戻すための情報（ジャーナルの restore_info に JSON で保存する）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreInfo {
    pub original: String,
    pub stored: String,
    pub sddl: String,
    pub created: i64,
    pub modified: i64,
    pub accessed: i64,
    pub attributes: u32,
    pub is_dir: bool,
    pub size: u64,
    pub alloc: u64,
    /// 隔離した日時（UNIX ミリ秒）。期限切れの判定に使う
    pub quarantined_at: i64,
}

/// 隔離先の中を指すパス。このモジュールの外では作れない。
#[derive(Debug, Clone)]
pub struct QuarantinePath(PathBuf);

impl QuarantinePath {
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

#[derive(Debug, thiserror::Error)]
pub enum QuarantineError {
    #[error("隔離先を用意できません: {0}")]
    Prepare(std::io::Error),
    #[error("移動できません（使用中・別ボリューム・アクセス拒否など）: {0}")]
    Move(std::io::Error),
    #[error("元の場所に同じ名前のものがあります: {0}")]
    Conflict(String),
    #[error("隔離先に見当たりません: {0}")]
    Missing(String),
    #[error("記録が不正です: {0}")]
    BadRecord(String),
    #[error("ACL を扱えません: {0}")]
    Acl(String),
}

/// 隔離の置き場。
#[derive(Debug, Clone)]
pub struct QuarantineStore {
    location: Location,
    /// 隔離先のルートを管理者だけの ACL にするか（テストでは false）
    secure: bool,
}

impl QuarantineStore {
    pub fn new(location: Location, secure: bool) -> Self {
        Self { location, secure }
    }

    /// `target` のための隔離ルート。
    fn root_for(&self, target: &NormalizedPath) -> PathBuf {
        match &self.location {
            Location::PerVolume => PathBuf::from(target.root()).join(QUARANTINE_DIR),
            Location::Fixed(p) => p.clone(),
        }
    }

    /// 既知の隔離ルート（期限切れ削除で全ボリュームを見る）。
    pub fn roots(&self, volumes: &[String]) -> Vec<PathBuf> {
        match &self.location {
            Location::PerVolume => volumes
                .iter()
                .map(|v| PathBuf::from(v).join(QUARANTINE_DIR))
                .collect(),
            Location::Fixed(p) => vec![p.clone()],
        }
    }

    fn prepare_root(&self, root: &Path) -> Result<(), QuarantineError> {
        if root.is_dir() {
            return Ok(());
        }
        std::fs::create_dir_all(root).map_err(QuarantineError::Prepare)?;
        if self.secure {
            set_dacl_sddl(root, ADMIN_ONLY_SDDL, true)
                .map_err(|e| QuarantineError::Acl(e.to_string()))?;
            let wide = HSTRING::from(root.as_os_str());
            // SAFETY: wide は NUL 終端のパス。属性を設定するだけ。
            let _ = unsafe {
                SetFileAttributesW(
                    &wide,
                    FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0),
                )
            };
        }
        Ok(())
    }

    /// ガードを通ったものを隔離する（[`prepare`](Self::prepare) → [`commit`](Self::commit)）。
    pub fn quarantine(
        &self,
        g: &GuardedPath,
        op_id: &str,
        entry_id: i64,
    ) -> Result<RestoreInfo, QuarantineError> {
        let info = self.prepare(g, op_id, entry_id)?;
        self.commit(g, &info)?;
        Ok(info)
    }

    /// 隔離の準備（記録を作るだけで、まだ動かさない）。この記録をジャーナルに書いてから commit する。
    pub fn prepare(
        &self,
        g: &GuardedPath,
        op_id: &str,
        entry_id: i64,
    ) -> Result<RestoreInfo, QuarantineError> {
        let original = Path::new(g.path().as_str()).to_path_buf();
        let root = self.root_for(g.path());
        self.prepare_root(&root)?;
        let name = g
            .path()
            .file_name()
            .ok_or_else(|| QuarantineError::BadRecord("名前のないパス".into()))?;
        let slot = root.join(op_id).join(entry_id.to_string());
        std::fs::create_dir_all(&slot).map_err(QuarantineError::Prepare)?;
        let stored = slot.join(name);

        let meta = std::fs::symlink_metadata(&original).map_err(QuarantineError::Move)?;
        let sddl = get_dacl_sddl(&original).map_err(|e| QuarantineError::Acl(e.to_string()))?;
        let info = RestoreInfo {
            original: g.path().as_str().to_owned(),
            stored: stored.display().to_string(),
            sddl,
            created: meta.creation_time() as i64,
            modified: meta.last_write_time() as i64,
            accessed: meta.last_access_time() as i64,
            attributes: meta.file_attributes(),
            is_dir: g.is_dir(),
            size: g.identity().size,
            // フォルダは自身の割当ではなく配下の合計（隔離中の量の表示に使う）
            alloc: if g.is_dir() && !g.is_link() {
                sweeper_scan::Scan::new(g.path().clone()).run().totals.alloc
            } else {
                g.identity().alloc
            },
            quarantined_at: now_ms(),
        };
        Ok(info)
    }

    /// 準備した記録のとおりに移動する。
    pub fn commit(&self, g: &GuardedPath, info: &RestoreInfo) -> Result<(), QuarantineError> {
        if info.original != g.path().as_str() {
            return Err(QuarantineError::BadRecord(
                "記録とガード済みパスが違う".into(),
            ));
        }
        let stored = PathBuf::from(&info.stored);
        let root = self.root_for(g.path());
        let n = NormalizedPath::new(&stored.to_string_lossy())
            .map_err(|e| QuarantineError::BadRecord(e.to_string()))?;
        let r = NormalizedPath::new(&root.to_string_lossy())
            .map_err(|e| QuarantineError::BadRecord(e.to_string()))?;
        if !n.starts_with(&r) {
            return Err(QuarantineError::BadRecord("隔離先の外".into()));
        }
        fsops::rename(Path::new(&info.original), &stored).map_err(QuarantineError::Move)
    }

    /// 記録の隔離先に実物があるか（中断からの復帰用）。
    pub fn is_stored(&self, info: &RestoreInfo) -> bool {
        self.check_stored(Path::new(&info.stored)).is_ok()
    }

    /// 元に戻す。元の場所に同名があれば `Conflict`（上書きしない）。
    pub fn restore(&self, info: &RestoreInfo) -> Result<(), QuarantineError> {
        let stored = PathBuf::from(&info.stored);
        let original = PathBuf::from(&info.original);
        let stored_q = self.check_stored(&stored)?;
        if std::fs::symlink_metadata(&original).is_ok() {
            return Err(QuarantineError::Conflict(info.original.clone()));
        }
        if let Some(parent) = original.parent() {
            std::fs::create_dir_all(parent).map_err(QuarantineError::Prepare)?;
        }
        fsops::rename(stored_q.as_path(), &original).map_err(QuarantineError::Move)?;
        // ACL：元が継承を切っていた（D:P…）なら保護付き、そうでなければ継承ありで戻す
        let protected = info.sddl.starts_with("D:P");
        set_dacl_sddl(&original, &info.sddl, protected)
            .map_err(|e| QuarantineError::Acl(e.to_string()))?;
        set_basic_info(&original, info).map_err(QuarantineError::Move)?;
        // 空になった記録フォルダを片付ける
        if let Some(slot) = stored.parent() {
            let _ = fsops::remove_dir(slot);
            if let Some(op) = slot.parent() {
                let _ = fsops::remove_dir(op);
            }
        }
        Ok(())
    }

    /// 隔離したものを完全に削除する（期限切れ・「今すぐ完全削除」）。
    pub fn purge(&self, info: &RestoreInfo) -> Result<DeleteReport, QuarantineError> {
        let stored = PathBuf::from(&info.stored);
        let q = self.check_stored(&stored)?;
        let meta = std::fs::symlink_metadata(q.as_path())
            .map_err(|_| QuarantineError::Missing(info.stored.clone()))?;
        let is_link = meta.file_attributes() & 0x400 != 0;
        // 隔離先の中（QuarantinePath で確認済み）なのでガードは通さない（隔離先はガードが常に拒否する）
        let report = fsops::delete_entry(q.as_path(), meta.is_dir(), is_link, None);
        if let Some(slot) = stored.parent() {
            let _ = fsops::remove_dir(slot);
            if let Some(op) = slot.parent() {
                let _ = fsops::remove_dir(op);
            }
        }
        Ok(report)
    }

    /// 記録の隔離先が本当に隔離ルートの中か確かめる（壊れた・改ざんされた記録で別の場所を消さない）。
    fn check_stored(&self, stored: &Path) -> Result<QuarantinePath, QuarantineError> {
        let n = NormalizedPath::new(&stored.to_string_lossy())
            .map_err(|e| QuarantineError::BadRecord(e.to_string()))?;
        let root = NormalizedPath::new(&self.root_for(&n).to_string_lossy())
            .map_err(|e| QuarantineError::BadRecord(e.to_string()))?;
        // <root>\<op>\<entry>\<name> の 3 階層下でなければ拒否
        if !n.starts_with(&root) || n.components().count() != root.components().count() + 3 {
            return Err(QuarantineError::BadRecord(format!(
                "隔離先の外を指している: {}",
                stored.display()
            )));
        }
        if std::fs::symlink_metadata(stored).is_err() {
            return Err(QuarantineError::Missing(stored.display().to_string()));
        }
        Ok(QuarantinePath(stored.to_path_buf()))
    }
}

/// タイムスタンプと属性を戻す。
fn set_basic_info(p: &Path, info: &RestoreInfo) -> std::io::Result<()> {
    const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let f = std::fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .share_mode(0x7)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(p)?;
    let basic = FILE_BASIC_INFO {
        CreationTime: info.created,
        LastAccessTime: info.accessed,
        LastWriteTime: info.modified,
        ChangeTime: 0,
        FileAttributes: info.attributes,
    };
    // SAFETY: f は FILE_WRITE_ATTRIBUTES で開いた有効なハンドル。basic は FILE_BASIC_INFO 1 個分。
    unsafe {
        SetFileInformationByHandle(
            HANDLE(f.as_raw_handle()),
            FileBasicInfo,
            std::ptr::from_ref(&basic).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    }
    .map_err(std::io::Error::other)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

//! ユーザー設定（`<データ置き場>\settings.json`）。

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// 初回の保護設定ウィザードを済ませたか
    pub wizard_done: bool,
    /// 業務フォルダ（既定保護に足す）
    pub work_folders: Vec<String>,
    /// 既定保護から外したフォルダ（絶対保護は外せない）
    pub unprotected: Vec<String>,
    /// 重複ファイルに限って削除（隔離）を許可するフォルダ（ADR-0010。絶対保護・ドライブ直下は不可）
    pub dup_allowed_folders: Vec<String>,
    /// 隔離してから完全削除するまでの日数
    pub quarantine_days: u32,
    /// 他のユーザーのキャッシュも対象にする（家族 PC 向け。既定オフ）
    pub include_other_users: bool,
    /// 安全なキャッシュも隔離する（既定は即削除）
    pub quarantine_safe_items: bool,
    /// 管理下 PC（ドメイン参加・MDM）でもシステム操作を許す（既定オフ）
    pub allow_system_on_managed: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            wizard_done: false,
            work_folders: Vec::new(),
            unprotected: Vec::new(),
            dup_allowed_folders: Vec::new(),
            quarantine_days: 7,
            include_other_users: false,
            quarantine_safe_items: false,
            allow_system_on_managed: false,
        }
    }
}

impl Settings {
    /// 値の範囲を整える（画面から来た値を信用しない）。
    pub fn sanitized(mut self) -> Self {
        self.quarantine_days = self.quarantine_days.clamp(1, 90);
        let clean = |v: &mut Vec<String>| {
            v.retain(|s| sweeper_core::NormalizedPath::new(s).is_ok());
            v.sort_by_key(|s| s.to_lowercase());
            v.dedup_by_key(|s| s.to_lowercase());
        };
        clean(&mut self.work_folders);
        clean(&mut self.unprotected);
        clean(&mut self.dup_allowed_folders);
        // ドライブ直下を許可するとドライブ全体の重複が対象になるので受け付けない
        self.dup_allowed_folders
            .retain(|s| sweeper_core::NormalizedPath::new(s).is_ok_and(|p| p.parent().is_some()));
        self
    }

    /// 重複の削除を許可したフォルダ（正規化済み）。
    pub fn dup_allowed(&self) -> Vec<sweeper_core::NormalizedPath> {
        self.dup_allowed_folders
            .iter()
            .filter_map(|s| sweeper_core::NormalizedPath::new(s).ok())
            .filter(|p| p.parent().is_some())
            .collect()
    }
}

pub fn path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("settings.json")
}

pub fn load(data_dir: &Path) -> Settings {
    std::fs::read_to_string(path(data_dir))
        .ok()
        .and_then(|t| serde_json::from_str::<Settings>(&t).ok())
        .unwrap_or_default()
        .sanitized()
}

pub fn save(data_dir: &Path, s: &Settings) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let text = serde_json::to_string_pretty(s).map_err(std::io::Error::other)?;
    std::fs::write(path(data_dir), text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_roundtrip_and_sanitize() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load(d.path()), Settings::default());
        let s = Settings {
            wizard_done: true,
            work_folders: vec![r"D:\Work".into(), r"d:\work".into(), "relative".into()],
            quarantine_days: 0,
            ..Default::default()
        }
        .sanitized();
        assert_eq!(s.work_folders, vec![r"D:\Work".to_owned()]);
        assert_eq!(s.quarantine_days, 1);
        let s2 = Settings {
            dup_allowed_folders: vec!["C:\\".into(), r"D:\Photos".into()],
            ..Default::default()
        }
        .sanitized();
        assert_eq!(s2.dup_allowed_folders, vec![r"D:\Photos".to_owned()]);
        assert_eq!(s2.dup_allowed().len(), 1);
        save(d.path(), &s).unwrap();
        assert_eq!(load(d.path()), s);
        // 壊れたファイルは既定値
        std::fs::write(path(d.path()), "{oops").unwrap();
        assert_eq!(load(d.path()), Settings::default());
    }
}

//! 壊れた項目（アンインストーラが無いのに一覧に残るもの）の除去。
//!
//! 除去の前にキーを `reg export` で .reg に書き出し（PLAN.md「レジストリは .reg バックアップ」）、
//! 書き出せたときだけキーを消す。対象は Uninstall キー直下の 1 項目だけ（それ以外のキーは触らない）。

use std::path::{Path, PathBuf};

use crate::inventory::{Source, UNINSTALL_KEY, open_root};

#[derive(Debug, thiserror::Error)]
pub enum BrokenError {
    #[error("この項目は消せません（Store・不正なキー名）")]
    NotAllowed,
    #[error("バックアップ（.reg）を書き出せませんでした: {0}")]
    Backup(String),
    #[error("レジストリのキーを消せませんでした: {0}")]
    Delete(std::io::Error),
}

/// `reg export` に渡すキーのパス。
///
/// HKCU 由来は、消すときと同じ対象ユーザー（ログオン中のユーザー。ADR-0012）のハイブを指す。
/// 別アカウントで昇格しているときは `HKU\<SID>`（`reg export` の HKCU はプロセスのユーザーになるため）。
pub fn reg_path(source: Source, key: &str) -> Option<String> {
    let target = sweeper_core::user::target();
    let user_root = if target.is_process_user {
        "HKCU".to_owned()
    } else {
        format!(r"HKU\{}", target.sid)
    };
    reg_path_in(source, key, &user_root)
}

/// [`reg_path`] の本体。`user_root` は HKCU 由来のキーの根（`HKCU` か `HKU\<SID>`）。
pub fn reg_path_in(source: Source, key: &str, user_root: &str) -> Option<String> {
    if key.is_empty() || key.contains('\\') || key.contains('/') || user_root.is_empty() {
        return None;
    }
    let hive = match source {
        Source::Hklm64 | Source::Hklm32 => "HKLM",
        Source::Hkcu => user_root,
        Source::Store => return None,
    };
    Some(format!(r"{hive}\{UNINSTALL_KEY}\{key}"))
}

/// バックアップ先のファイル名（キー名の記号を置き換える）。
pub fn backup_file(dir: &Path, source: Source, key: &str, stamp: i64) -> PathBuf {
    let safe: String = key
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir.join(format!(
        "{stamp}-{}-{safe}.reg",
        crate::inventory::source_tag(source)
    ))
}

/// 書き出してから消す。戻り値はバックアップのパス。
pub fn remove_entry(
    source: Source,
    key: &str,
    backup_dir: &Path,
    stamp: i64,
) -> Result<PathBuf, BrokenError> {
    let path = reg_path(source, key).ok_or(BrokenError::NotAllowed)?;
    std::fs::create_dir_all(backup_dir).map_err(|e| BrokenError::Backup(e.to_string()))?;
    let file = backup_file(backup_dir, source, key, stamp);
    let mut cmd = std::process::Command::new("reg.exe");
    cmd.arg("export").arg(&path).arg(&file).arg("/y");
    match source {
        Source::Hklm64 => {
            cmd.arg("/reg:64");
        }
        Source::Hklm32 => {
            cmd.arg("/reg:32");
        }
        _ => {}
    }
    let status = cmd
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| BrokenError::Backup(e.to_string()))?;
    if !status.success() || !file.is_file() {
        return Err(BrokenError::Backup(format!(
            "reg export が失敗（{status}）"
        )));
    }
    let root = open_root(source, true).map_err(BrokenError::Delete)?;
    root.delete_subkey_all(key).map_err(BrokenError::Delete)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_direct_uninstall_children_are_allowed() {
        assert_eq!(
            reg_path(Source::Hkcu, "Foo").as_deref(),
            Some(r"HKCU\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Foo")
        );
        assert!(reg_path(Source::Hkcu, r"..\..\Run").is_none());
        // 別アカウントで昇格しているときは、消す側と同じログオン中のユーザーのハイブを書き出す
        assert_eq!(
            reg_path_in(Source::Hkcu, "Foo", r"HKU\S-1-5-21-1-2-3-1001").as_deref(),
            Some(
                r"HKU\S-1-5-21-1-2-3-1001\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Foo"
            )
        );
        assert_eq!(
            reg_path_in(Source::Hklm64, "Foo", r"HKU\S-1-5-21-1-2-3-1001").as_deref(),
            Some(r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Foo")
        );
        assert!(reg_path_in(Source::Hkcu, "Foo", "").is_none());
        assert!(reg_path(Source::Hkcu, "").is_none());
        assert!(reg_path(Source::Store, "x").is_none());
        let f = backup_file(Path::new("C:/b"), Source::Hklm32, "{AB-12}", 5);
        assert!(f.to_string_lossy().ends_with("5-hklm32-_AB-12_.reg"));
    }

    #[test]
    fn removes_a_test_entry_under_hkcu_after_backup() {
        // HKCU の Uninstall に一意な名前のテスト用キーを作り、バックアップ → 削除まで通す（他のキーには触れない）
        let name = format!("SweeperTest-{}", std::process::id());
        let root = open_root(Source::Hkcu, true)
            .or_else(|_| {
                winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
                    .create_subkey(crate::inventory::UNINSTALL_KEY)
                    .map(|(k, _)| k)
            })
            .unwrap();
        let (k, _) = root.create_subkey(&name).unwrap();
        k.set_value("DisplayName", &"Sweeper テスト").unwrap();
        drop(k);
        let d = tempfile::tempdir().unwrap();
        let backup = remove_entry(Source::Hkcu, &name, d.path(), 1).unwrap();
        let text = std::fs::read(&backup).unwrap();
        assert!(!text.is_empty());
        assert!(root.open_subkey(&name).is_err(), "キーは消えている");
    }
}

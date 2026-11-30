//! 実行環境から保護対象を見つける（既知フォルダ・同期フォルダ・システムフォルダ）。読み取りのみ。

use std::path::{Path, PathBuf};

use serde::Serialize;
use sweeper_core::NormalizedPath;
use sweeper_core::env::known_folder;
use sweeper_core::user::{self, UserContext, UserFolder};
use windows::Win32::UI::Shell::{
    FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, FOLDERID_UserProfiles, FOLDERID_Windows,
};
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

use crate::protect::{ProtectKind, ProtectionSet};

/// 見つけた保護対象 1 件（ウィザードで確認してもらう）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Discovered {
    pub path: String,
    pub kind: ProtectKind,
    /// 見つけた手がかり（"OneDrive" "Dropbox" "既知フォルダ:Documents" など）
    pub source: String,
}

/// ユーザー設定のうち、ガードに関わるもの。
#[derive(Debug, Clone, Default)]
pub struct GuardSettings {
    /// 業務フォルダ（既定保護に足す）
    pub work_folders: Vec<String>,
    /// 既定保護から外したフォルダ
    pub unprotected: Vec<String>,
    /// Sweeper のデータ置き場（絶対保護）
    pub data_dir: Option<PathBuf>,
}

/// 環境から保護対象を集めて [`ProtectionSet`] を作る。
pub fn discover(settings: &GuardSettings) -> (ProtectionSet, Vec<Discovered>) {
    let mut set = ProtectionSet::default();
    let mut found = Vec::new();
    let norm = |p: &Path| NormalizedPath::new(p.to_str()?).ok();

    for (id, label) in [
        (&FOLDERID_Windows, "Windows"),
        (&FOLDERID_ProgramFiles, "Program Files"),
        (&FOLDERID_ProgramFilesX86, "Program Files (x86)"),
    ] {
        if let Some(p) = known_folder(id).ok().as_deref().and_then(norm) {
            tracing::debug!(label, path = %p, "システムフォルダ");
            set.system_dirs.push((p, ProtectKind::System));
        }
    }
    if let Some(p) = settings.data_dir.as_deref().and_then(norm) {
        set.system_dirs.push((p, ProtectKind::AppData));
    }
    if let Some(p) = known_folder(&FOLDERID_UserProfiles)
        .ok()
        .as_deref()
        .and_then(norm)
    {
        set.profiles_roots.push(p);
    }

    // 対象ユーザー（ログオン中）と、別アカウントで昇格していればそのアカウントの分も守る（ADR-0012）
    let users = user::for_protection();
    for u in &users {
        for (f, label) in [
            (UserFolder::Desktop, "Desktop"),
            (UserFolder::Documents, "Documents"),
            (UserFolder::Pictures, "Pictures"),
            (UserFolder::Videos, "Videos"),
            (UserFolder::Music, "Music"),
        ] {
            if let Some(p) = u.folder(f).and_then(norm) {
                push(
                    &mut set,
                    &mut found,
                    p,
                    ProtectKind::KnownFolder,
                    format!("既知フォルダ:{label}"),
                );
            }
        }
    }
    for (path, source) in sync_roots(&users) {
        if let Some(p) = norm(&path) {
            push(&mut set, &mut found, p, ProtectKind::SyncRoot, source);
        }
    }
    for w in &settings.work_folders {
        if let Ok(p) = NormalizedPath::new(w) {
            push(
                &mut set,
                &mut found,
                p,
                ProtectKind::UserFolder,
                "業務フォルダ".into(),
            );
        }
    }
    set.unprotected = settings
        .unprotected
        .iter()
        .filter_map(|u| NormalizedPath::new(u).ok())
        .collect();
    (set, found)
}

fn push(
    set: &mut ProtectionSet,
    found: &mut Vec<Discovered>,
    p: NormalizedPath,
    kind: ProtectKind,
    source: String,
) {
    if set.default_dirs.iter().any(|(d, _)| *d == p) {
        return;
    }
    found.push(Discovered {
        path: p.as_str().to_owned(),
        kind,
        source,
    });
    set.default_dirs.push((p, kind));
}

/// 同期フォルダを探す（レジストリ・設定ファイル・既定の場所）。存在するものだけ返す。
pub fn sync_roots(users: &[&UserContext]) -> Vec<(PathBuf, String)> {
    let mut out: Vec<(PathBuf, String)> = Vec::new();
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);

    // OneDrive（個人・職場）
    for u in users {
        let Ok(hive) = u.hive() else {
            continue;
        };
        if let Ok(accounts) = hive.open_subkey(r"Software\Microsoft\OneDrive\Accounts") {
            for name in accounts.enum_keys().flatten() {
                if let Ok(k) = accounts.open_subkey(&name)
                    && let Ok(folder) = k.get_value::<String, _>("UserFolder")
                {
                    out.push((folder.into(), format!("OneDrive ({name})")));
                }
            }
        }
    }
    // Windows の同期ルート登録（OneDrive・Dropbox・Google ドライブ・iCloud など）
    if let Ok(mgr) =
        hklm.open_subkey(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\SyncRootManager")
    {
        for name in mgr.enum_keys().flatten() {
            if let Ok(roots) = mgr.open_subkey(format!(r"{name}\UserSyncRoots")) {
                for (_, value) in roots.enum_values().flatten() {
                    let s = value.to_string();
                    let s = s.trim_matches('"').to_owned();
                    if !s.is_empty() {
                        let provider = name.split('!').next().unwrap_or(&name).to_owned();
                        out.push((s.into(), provider));
                    }
                }
            }
        }
    }
    // Dropbox（info.json）
    for (u, base) in users.iter().flat_map(|u| {
        [
            (u, UserFolder::LocalAppData),
            (u, UserFolder::RoamingAppData),
        ]
    }) {
        if let Some(dir) = u.folder(base) {
            let info = dir.join("Dropbox").join("info.json");
            if let Ok(text) = std::fs::read_to_string(&info) {
                out.extend(
                    dropbox_paths(&text)
                        .into_iter()
                        .map(|p| (p, "Dropbox".to_owned())),
                );
            }
        }
    }
    // 既定の場所（Google ドライブのミラー、iCloud）
    for home in users.iter().filter_map(|u| u.folder(UserFolder::Profile)) {
        for (name, label) in [
            ("Google Drive", "Google ドライブ"),
            ("My Drive", "Google ドライブ"),
            ("iCloudDrive", "iCloud"),
            ("iCloud Photos", "iCloud"),
            ("Dropbox", "Dropbox"),
            ("Box", "Box"),
        ] {
            out.push((home.join(name), label.to_owned()));
        }
    }
    out.retain(|(p, _)| p.is_dir());
    out.sort_by_key(|(p, _)| p.to_string_lossy().to_lowercase());
    out.dedup_by_key(|(p, _)| p.to_string_lossy().to_lowercase());
    out
}

/// Dropbox の info.json から同期フォルダを取り出す。
pub fn dropbox_paths(json: &str) -> Vec<PathBuf> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let Some(obj) = v.as_object() else {
        return Vec::new();
    };
    obj.values()
        .filter_map(|acct| acct.get("path")?.as_str().map(PathBuf::from))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropbox_info_json() {
        let j = r#"{"personal":{"path":"C:\\Users\\a\\Dropbox","host":1},"business":{"path":"C:\\Users\\a\\Dropbox (Co)"}}"#;
        let mut v = dropbox_paths(j);
        v.sort();
        assert_eq!(
            v,
            vec![
                PathBuf::from(r"C:\Users\a\Dropbox"),
                PathBuf::from(r"C:\Users\a\Dropbox (Co)")
            ]
        );
        assert!(dropbox_paths("not json").is_empty());
    }

    #[test]
    fn discover_finds_system_and_known_folders() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().to_str().unwrap().to_owned();
        let (set, found) = discover(&GuardSettings {
            work_folders: vec![work.clone()],
            unprotected: vec![],
            data_dir: Some(dir.path().join("data")),
        });
        assert!(
            set.system_dirs
                .iter()
                .any(|(p, _)| p.as_str().to_lowercase().ends_with("windows"))
        );
        assert!(!set.profiles_roots.is_empty());
        assert!(found.iter().any(|d| d.source == "既知フォルダ:Documents"));
        assert!(found.iter().any(|d| d.kind == ProtectKind::UserFolder));
        // ドキュメントの中は保護される
        let docs = found
            .iter()
            .find(|d| d.source == "既知フォルダ:Documents")
            .unwrap();
        let inside = NormalizedPath::new(&format!(r"{}\x.docx", docs.path)).unwrap();
        assert!(set.check(&inside).is_some());
    }
}

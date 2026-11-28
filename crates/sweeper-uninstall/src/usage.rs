//! 最終使用日の推定（Prefetch：`C:\Windows\Prefetch\<EXE>-<HASH>.pf` の更新日時）。読み取りのみ・管理者のみ。
//!
//! Prefetch が無効な PC や非管理者では分からない（`None`）。参考表示に留める。

use std::collections::HashMap;
use std::path::Path;
use std::time::SystemTime;

/// Prefetch の一覧（実行ファイル名の大文字 → 最終更新）。
pub fn prefetch_times(prefetch_dir: &Path) -> HashMap<String, SystemTime> {
    let mut out: HashMap<String, SystemTime> = HashMap::new();
    let Ok(rd) = std::fs::read_dir(prefetch_dir) else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_uppercase();
        let Some(stem) = name.strip_suffix(".PF") else {
            continue;
        };
        let Some((exe, _hash)) = stem.rsplit_once('-') else {
            continue;
        };
        if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
            let slot = out.entry(exe.to_owned()).or_insert(t);
            if t > *slot {
                *slot = t;
            }
        }
    }
    out
}

/// インストール先の実行ファイル（直下と 1 階層下）のうち、最も最近使われたもの。
pub fn last_used(
    install_location: &Path,
    prefetch: &HashMap<String, SystemTime>,
) -> Option<SystemTime> {
    let mut exes = Vec::new();
    collect_exes(install_location, 0, &mut exes);
    exes.iter().filter_map(|e| prefetch.get(e)).max().copied()
}

fn collect_exes(dir: &Path, depth: u32, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten().take(2000) {
        let Ok(m) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        let name = e.file_name().to_string_lossy().to_uppercase();
        if m.is_file()
            && name.ends_with(".EXE")
            && !name.starts_with("UNINS")
            && name != "UNINSTALL.EXE"
        {
            out.push(name);
        } else if m.is_dir() && depth == 0 && !m.file_type().is_symlink() {
            collect_exes(&e.path(), 1, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn maps_install_exes_to_prefetch_times() {
        let d = tempfile::tempdir().unwrap();
        let pf = d.path().join("Prefetch");
        fs::create_dir_all(&pf).unwrap();
        fs::write(pf.join("FOO.EXE-1A2B3C4D.pf"), b"").unwrap();
        fs::write(pf.join("NOTES.TXT"), b"").unwrap();
        let app = d.path().join("App");
        fs::create_dir_all(app.join("bin")).unwrap();
        fs::write(app.join("bin").join("foo.exe"), b"MZ").unwrap();
        fs::write(app.join("unins000.exe"), b"MZ").unwrap();
        let times = prefetch_times(&pf);
        assert!(times.contains_key("FOO.EXE"));
        assert_eq!(times.len(), 1);
        assert!(last_used(&app, &times).is_some());
        assert!(last_used(&d.path().join("none"), &times).is_none());
    }
}

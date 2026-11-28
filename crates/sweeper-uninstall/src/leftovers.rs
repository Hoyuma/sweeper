//! アンインストール残骸の検出（PLAN.md「アンインストール残骸」）。読み取りのみ。
//!
//! 一致度（高・中・低）を付け、**高だけを初期選択**にする。消すときは必ず隔離（P3 の実行エンジン）。
//! - 高：アンインストールしたアプリの InstallLocation が残っている／フォルダ名がアプリ名と一致
//! - 中：フォルダ名とアプリ名が部分一致（4 文字以上）／インストール一覧にないが実行ファイルを含む
//! - 低：インストール一覧にない発行元・名前のフォルダ

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::AppEntry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Confidence {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Leftover {
    pub path: String,
    pub confidence: Confidence,
    /// 関係がありそうなアプリ（アンインストールしたもの）
    pub app: Option<String>,
    /// 理由（画面にそのまま出す）
    pub reason: String,
}

/// 共有されることが多く、残骸として扱わない名前（小文字・英数字のみ）。
const SHARED: &[&str] = &[
    "microsoft",
    "windows",
    "packages",
    "temp",
    "tmp",
    "programs",
    "google",
    "mozilla",
    "nvidia",
    "nvidiacorporation",
    "amd",
    "intel",
    "apple",
    "adobe",
    "crashdumps",
    "connecteddevicesplatform",
    "commonfiles",
    "windowsapps",
    "package cache",
    "packagecache",
    "regid",
    "usoshared",
    "ssh",
    "sweeper",
    "d3dscache",
    "fontcache",
    "publisher",
    "comms",
    "history",
    "cache",
    "logs",
    "installer",
    "applicationdata",
    "desktop",
    "documents",
    "start menu",
    "startmenu",
    "templates",
    "virtualstore",
    "wsl",
    "docker",
    "dockerdesktop",
    "npm",
    "npmcache",
    "pip",
    "nuget",
    "yarn",
    "pnpm",
    "cargo",
    "rustup",
    "jetbrains",
    "code",
    "githubdesktop",
    "steam",
    "epic",
];

/// 比較用に名前を正規化する（小文字の英数字だけ。版や「x64」などの語は落とす）。
pub fn normalize(name: &str) -> String {
    let lower = name.to_lowercase();
    let mut words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    words.retain(|w| {
        !matches!(
            *w,
            "x64"
                | "x86"
                | "64bit"
                | "32bit"
                | "64"
                | "32"
                | "bit"
                | "edition"
                | "version"
                | "inc"
                | "llc"
                | "ltd"
                | "corp"
                | "corporation"
                | "co"
                | "gmbh"
        ) && !w.chars().all(|c| c.is_ascii_digit() || c == '.')
            && !(w.starts_with('v') && w[1..].chars().all(|c| c.is_ascii_digit()) && w.len() > 1)
    });
    words.concat()
}

/// 名前の一致度。
fn name_match(dir: &str, app: &str) -> Option<Confidence> {
    let (d, a) = (normalize(dir), normalize(app));
    if d.len() < 3 || a.len() < 3 {
        return None;
    }
    if d == a {
        return Some(Confidence::High);
    }
    if d.len() >= 4 && a.len() >= 4 && (a.contains(&d) || d.contains(&a)) {
        return Some(Confidence::Medium);
    }
    None
}

/// 残骸を探す。
///
/// - `installed`：今入っているアプリ（これに一致するものは残骸ではない）
/// - `removed`：今回アンインストールしたアプリ（これに一致するものは一致度を上げる）
/// - `roots`：探す場所（%APPDATA%、%LOCALAPPDATA%、%PROGRAMDATA%、Program Files など）
pub fn detect(installed: &[AppEntry], removed: &[AppEntry], roots: &[PathBuf]) -> Vec<Leftover> {
    let mut out: Vec<Leftover> = Vec::new();
    // 今入っているアプリの場所と重なる（同じ・中にある・含む）なら、残骸ではない
    let overlaps_installed = |loc: &str| {
        let l = loc.trim_end_matches('\\').to_lowercase();
        installed
            .iter()
            .filter_map(|a| a.install_location.as_deref())
            .any(|i| {
                let i = i.trim_end_matches('\\').to_lowercase();
                !i.is_empty()
                    && (i == l
                        || i.starts_with(&format!("{l}\\"))
                        || l.starts_with(&format!("{i}\\")))
            })
    };
    // 1) アンインストールしたアプリの InstallLocation が残っている
    for app in removed {
        if let Some(loc) = &app.install_location
            && Path::new(loc).is_dir()
            && !overlaps_installed(loc)
        {
            out.push(Leftover {
                path: loc.clone(),
                confidence: Confidence::High,
                app: Some(app.name.clone()),
                reason: "アンインストール後もインストール先のフォルダが残っている".into(),
            });
        }
    }
    let installed_names: Vec<String> = installed
        .iter()
        .flat_map(|a| [normalize(&a.name), normalize(&a.publisher)])
        .filter(|n| n.len() >= 3)
        .collect();
    let installed_locations: Vec<String> = installed
        .iter()
        .filter_map(|a| a.install_location.as_deref().map(str::to_lowercase))
        .collect();

    for root in roots {
        for (dir, name) in candidate_dirs(root) {
            let lower_path = dir.to_string_lossy().to_lowercase();
            let norm = normalize(&name);
            if norm.len() < 3
                || SHARED.contains(&norm.as_str())
                || out.iter().any(|o| o.path.to_lowercase() == lower_path)
            {
                continue;
            }
            // 今入っているアプリのものなら対象外
            let belongs_to_installed = installed_locations
                .iter()
                .any(|l| lower_path.starts_with(l.as_str()) || l.starts_with(&lower_path))
                || installed_names.iter().any(|n| {
                    *n == norm
                        || (n.len() >= 4
                            && norm.len() >= 4
                            && (n.contains(&norm) || norm.contains(n.as_str())))
                });
            if belongs_to_installed {
                continue;
            }
            // 2) 今回アンインストールしたアプリの名前・発行元に一致
            let by_removed = removed
                .iter()
                .filter_map(|a| {
                    name_match(&name, &a.name).map(|c| (c, a)).or_else(|| {
                        name_match(&name, &a.publisher).map(|_| (Confidence::Medium, a))
                    })
                })
                .max_by_key(|(c, _)| *c);
            if let Some((c, a)) = by_removed {
                out.push(Leftover {
                    path: dir.display().to_string(),
                    confidence: c,
                    app: Some(a.name.clone()),
                    reason: format!(
                        "「{}」の名前に{}一致",
                        a.name,
                        if c == Confidence::High {
                            ""
                        } else {
                            "部分的に"
                        }
                    ),
                });
                continue;
            }
            // 3) どのアプリにも当たらない（一覧にないアプリの残り）
            let looks_like_app = contains_binaries(&dir);
            out.push(Leftover {
                path: dir.display().to_string(),
                confidence: if looks_like_app {
                    Confidence::Medium
                } else {
                    Confidence::Low
                },
                app: None,
                reason: if looks_like_app {
                    "インストール一覧にないアプリの実行ファイルを含むフォルダ".into()
                } else {
                    "インストール一覧にないアプリ名のフォルダ".into()
                },
            });
        }
    }
    out.sort_by(|a, b| {
        b.confidence
            .cmp(&a.confidence)
            .then_with(|| a.path.cmp(&b.path))
    });
    out
}

/// 探す場所の 1 階層目（と、その下の 1 階層：発行元\アプリ の形）。リンクは辿らない。
fn candidate_dirs(root: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(root) else {
        return out;
    };
    for e in rd.flatten() {
        let Ok(m) = std::fs::symlink_metadata(e.path()) else {
            continue;
        };
        use std::os::windows::fs::MetadataExt;
        if !m.is_dir() || m.file_attributes() & 0x400 != 0 {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        out.push((e.path(), name));
    }
    out
}

fn contains_binaries(dir: &Path) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    rd.flatten().take(500).any(|e| {
        let n = e.file_name().to_string_lossy().to_lowercase();
        n.ends_with(".exe") || n.ends_with(".dll")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::InstallerKind;
    use crate::inventory::Source;
    use std::fs;

    fn app(name: &str, publisher: &str, loc: Option<&Path>) -> AppEntry {
        AppEntry {
            id: name.into(),
            name: name.into(),
            publisher: publisher.into(),
            version: "1.0".into(),
            install_location: loc.map(|p| p.display().to_string()),
            uninstall_string: None,
            quiet_uninstall_string: None,
            estimated_size: None,
            install_date: None,
            kind: InstallerKind::Other,
            silent: false,
            source: Source::Hkcu,
            key: name.into(),
            no_remove: false,
            broken: false,
        }
    }

    #[test]
    fn normalize_drops_versions_and_noise() {
        assert_eq!(normalize("7-Zip 24.08 (x64 edition)"), "zip");
        assert_eq!(normalize("Foo Bar v2"), "foobar");
        assert_eq!(normalize("Contoso, Inc."), "contoso");
    }

    #[test]
    fn detects_with_confidence_and_skips_installed_and_shared() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        for p in [
            "FooEditor",
            "FooEditorPlugins",
            "Contoso",
            "Microsoft",
            "BarTool",
            "Orphan",
            "OrphanApp",
        ] {
            fs::create_dir_all(root.join(p)).unwrap();
        }
        fs::write(root.join("OrphanApp").join("orphan.exe"), b"MZ").unwrap();
        let old_loc = root.join("Programs").join("Foo Editor");
        fs::create_dir_all(&old_loc).unwrap();

        let installed = vec![app("Bar Tool", "Bar Soft", None)];
        let removed = vec![app("Foo Editor", "Contoso", Some(&old_loc))];
        let got = detect(&installed, &removed, &[root.to_path_buf()]);
        let find = |n: &str| got.iter().find(|l| l.path.ends_with(n));

        assert_eq!(
            find("Foo Editor").unwrap().confidence,
            Confidence::High,
            "残ったインストール先"
        );
        assert_eq!(
            find("FooEditor").unwrap().confidence,
            Confidence::High,
            "名前が一致"
        );
        assert_eq!(
            find("FooEditorPlugins").unwrap().confidence,
            Confidence::Medium,
            "部分一致"
        );
        assert_eq!(
            find("Contoso").unwrap().confidence,
            Confidence::Medium,
            "発行元に一致"
        );
        assert_eq!(
            find("OrphanApp").unwrap().confidence,
            Confidence::Medium,
            "実行ファイルを含む"
        );
        assert_eq!(find("Orphan").unwrap().confidence, Confidence::Low);
        assert!(
            find("BarTool").is_none(),
            "入っているアプリのものは出さない"
        );
        assert!(find("Microsoft").is_none(), "共有フォルダは出さない");
        // 高い順に並ぶ
        assert!(got.windows(2).all(|w| w[0].confidence >= w[1].confidence));
    }

    #[test]
    fn shared_install_location_of_a_surviving_app_is_not_a_leftover() {
        // レビュー指摘：同じ場所（または配下）に残っているアプリがあれば残骸にしない
        let d = tempfile::tempdir().unwrap();
        let suite = d.path().join("Suite");
        fs::create_dir_all(suite.join("Viewer")).unwrap();
        let removed = vec![app("Suite Editor", "Contoso", Some(&suite))];
        let installed = vec![app("Suite Viewer", "Contoso", Some(&suite.join("Viewer")))];
        let got = detect(&installed, &removed, &[]);
        assert!(got.is_empty(), "{got:?}");
        let installed_same = vec![app("Suite Core", "Contoso", Some(&suite))];
        assert!(detect(&installed_same, &removed, &[]).is_empty());
    }
}

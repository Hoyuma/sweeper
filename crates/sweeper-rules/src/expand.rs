//! ルールのパス（`%LOCALAPPDATA%\Google\Chrome\User Data\*\Cache` など）を実在するパスに展開する。読み取りのみ。
//!
//! - `%名前%` は環境変数（他ユーザーを対象にするときはそのユーザーのプロファイルで置き換える）
//! - `*` `?` は 1 階層の中だけで一致（`**` は検証で禁止済み）
//! - 展開の途中でリパースポイント（ジャンクション等）には入らない

use std::collections::HashMap;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

const ATTR_REPARSE_POINT: u32 = 0x400;

/// 1 ユーザー分の変数。
#[derive(Debug, Clone, Default)]
pub struct Vars(pub HashMap<String, String>);

impl Vars {
    /// 対象ユーザー（ログオン中のユーザー。ADR-0012）の環境変数。
    ///
    /// 別の管理用アカウントで昇格していても、`%LOCALAPPDATA%` などはログオン中のユーザーのものになる。
    pub fn current() -> Self {
        Self(sweeper_core::user::target().vars().clone())
    }

    /// 別ユーザーのプロファイル用（プロファイル依存の変数だけ差し替える）。
    pub fn for_profile(&self, profile: &Path) -> Self {
        let mut v = self.0.clone();
        let p = profile.display().to_string();
        let local = format!(r"{p}\AppData\Local");
        v.insert("USERPROFILE".into(), p.clone());
        v.insert("APPDATA".into(), format!(r"{p}\AppData\Roaming"));
        v.insert("TEMP".into(), format!(r"{local}\Temp"));
        v.insert("TMP".into(), format!(r"{local}\Temp"));
        v.insert("LOCALAPPDATA".into(), local);
        Self(v)
    }

    /// `%NAME%` を置き換える。未定義の変数があれば `None`（そのパスは対象外）。
    pub fn substitute(&self, pattern: &str) -> Option<String> {
        let mut out = String::new();
        let mut rest = pattern;
        while let Some(start) = rest.find('%') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            let end = after.find('%')?;
            let name = after[..end].to_uppercase();
            out.push_str(self.0.get(&name)?);
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        Some(out)
    }
}

/// 他ユーザーのプロファイル一覧（`C:\Users\*` の実フォルダ。Public・Default などは除く）。
pub fn other_profiles(users_dir: &Path, current: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(users_dir) else {
        return Vec::new();
    };
    rd.flatten()
        .filter(|e| {
            e.metadata()
                .is_ok_and(|m| m.is_dir() && m.file_attributes() & ATTR_REPARSE_POINT == 0)
        })
        .map(|e| e.path())
        .filter(|p| {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            !matches!(
                name.as_str(),
                "public" | "default" | "default user" | "all users" | "defaultapppool"
            ) && !p.as_os_str().eq_ignore_ascii_case(current.as_os_str())
                && p.join("AppData").is_dir()
        })
        .collect()
}

/// ワイルドカード付きのパスを、実在するパスの一覧に展開する。
pub fn expand(pattern: &str) -> Vec<PathBuf> {
    let comps: Vec<&str> = pattern.split('\\').filter(|c| !c.is_empty()).collect();
    let Some((first, rest)) = comps.split_first() else {
        return Vec::new();
    };
    // ドライブ（C:）から始まる
    let mut current = vec![PathBuf::from(format!(r"{first}\"))];
    for (i, &comp) in rest.iter().enumerate() {
        // 最後の要素かどうかは位置で決める（同じ文字の要素が途中にあっても取り違えない）
        let is_last = i + 1 == rest.len();
        let mut next = Vec::new();
        for base in &current {
            if comp.contains(['*', '?']) {
                let Ok(rd) = std::fs::read_dir(base) else {
                    continue;
                };
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if !wildcard_match(comp, &name) {
                        continue;
                    }
                    // ジャンクション等の中には入らない（一致したもの自体が最後の要素なら候補に残す）
                    next.push(e.path());
                }
            } else {
                next.push(base.join(comp));
            }
        }
        // 途中の要素はリパースポイントでない実フォルダだけ残す
        current = next;
        current.retain(|p| std::fs::symlink_metadata(p).is_ok());
        let intermediate: Vec<PathBuf> = current
            .iter()
            .filter(|p| {
                std::fs::symlink_metadata(p)
                    .is_ok_and(|m| m.file_attributes() & ATTR_REPARSE_POINT == 0)
            })
            .cloned()
            .collect();
        if intermediate.len() != current.len() {
            // リンクは最後の要素でだけ許す（中を辿らない）。途中なら落とす
            if !is_last {
                current = intermediate;
            }
        }
    }
    current.sort();
    current.dedup();
    current
}

/// `*`（0 文字以上）と `?`（1 文字）の一致。大小文字は無視。
pub fn wildcard_match(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut pi, mut ni) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ni;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn substitutes_variables() {
        let mut v = Vars::default();
        v.0.insert("LOCALAPPDATA".into(), r"C:\Users\a\AppData\Local".into());
        assert_eq!(
            v.substitute(r"%LocalAppData%\Google\x").unwrap(),
            r"C:\Users\a\AppData\Local\Google\x"
        );
        assert!(v.substitute(r"%NOPE%\x").is_none());
        assert!(v.substitute(r"%BROKEN\x").is_none());
        let o = v.for_profile(Path::new(r"C:\Users\b"));
        assert_eq!(
            o.substitute("%TEMP%").unwrap(),
            r"C:\Users\b\AppData\Local\Temp"
        );
    }

    #[test]
    fn wildcards() {
        assert!(wildcard_match("*", "anything"));
        assert!(wildcard_match("thumbcache_*.db", "thumbcache_1024.db"));
        assert!(wildcard_match("THUMBCACHE_*.DB", "thumbcache_idx.db"));
        assert!(!wildcard_match("thumbcache_*.db", "iconcache_1.db"));
        assert!(wildcard_match("Profile ?", "Profile 1"));
        assert!(!wildcard_match("Profile ?", "Profile 10"));
        assert!(wildcard_match("*Cache*", "GPUCache"));
    }

    #[test]
    fn expands_globs_and_skips_links_in_the_middle() {
        let d = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(d.path()).unwrap();
        let root = PathBuf::from(root.to_str().unwrap().trim_start_matches(r"\\?\"));
        for p in [
            r"User Data\Default\Cache",
            r"User Data\Profile 1\Cache",
            r"User Data\System Profile",
        ] {
            fs::create_dir_all(root.join(p)).unwrap();
        }
        fs::create_dir_all(root.join("secret").join("Cache")).unwrap();
        // User Data\Linked → secret（途中のジャンクションは辿らない）
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(root.join("User Data").join("Linked"))
            .arg(root.join("secret"))
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        let pat = format!(r"{}\User Data\*\Cache", root.display());
        let got = expand(&pat);
        assert_eq!(
            got,
            vec![
                root.join(r"User Data\Default\Cache"),
                root.join(r"User Data\Profile 1\Cache")
            ]
        );
        assert!(expand(&format!(r"{}\nope\*", root.display())).is_empty());
        // 途中の * と最後の * が同じ文字でも、途中のジャンクションは辿らない（レビュー指摘）
        fs::write(root.join("secret").join("Cache").join("x.bin"), b"x").unwrap();
        fs::write(root.join(r"User Data\Default\Cache\a.bin"), b"a").unwrap();
        let got = expand(&format!(r"{}\User Data\*\Cache\*", root.display()));
        assert_eq!(got, vec![root.join(r"User Data\Default\Cache\a.bin")]);
    }
}

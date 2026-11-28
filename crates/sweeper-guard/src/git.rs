//! Git リポジトリの判定（PLAN.md「Git リポジトリ内の例外」、ADR-0004）。
//!
//! リポジトリ（祖先に `.git` がある）の中は既定で保護する。例外は、開発キャッシュの名前
//! （`node_modules` `target` など）のフォルダで、かつ `.gitignore` で除外されているものの配下だけ。

use std::path::{Path, PathBuf};

use ignore::gitignore::GitignoreBuilder;

/// 開発キャッシュとして削除を許す名前（開発キャッシュのルールと揃える）。
pub const DEV_CACHE_DIRS: &[&str] = &[
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    "build",
    "dist",
    ".next",
    ".nuxt",
    ".turbo",
    ".parcel-cache",
    ".gradle",
    ".dart_tool",
    "obj",
    "bin",
    ".angular",
    ".svelte-kit",
    "coverage",
];

/// `path` を含むリポジトリのルート（`.git` のあるフォルダ）。
pub fn find_repo_root(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|a| a.join(".git").exists())
        .map(Path::to_path_buf)
}

/// リポジトリ内の `path` を消してよいか：開発キャッシュ名のフォルダが無視されていて、その配下（または自身）なら true。
pub fn is_ignored_dev_cache(repo: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(repo) else {
        return false;
    };
    // .git の中は絶対に不可
    if rel
        .components()
        .next()
        .is_some_and(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
    {
        return false;
    }
    let mut cur = repo.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        let name = comp.as_os_str().to_string_lossy();
        if DEV_CACHE_DIRS.iter().any(|d| d.eq_ignore_ascii_case(&name))
            && is_ignored(repo, &cur, true)
        {
            return true;
        }
    }
    false
}

/// `.gitignore`（リポジトリ直下から対象の親まで）と `.git/info/exclude` で無視されるか。
fn is_ignored(repo: &Path, path: &Path, is_dir: bool) -> bool {
    let mut b = GitignoreBuilder::new(repo);
    let _ = b.add(repo.join(".git").join("info").join("exclude"));
    if let Ok(rel) = path.strip_prefix(repo) {
        let mut dir = repo.to_path_buf();
        let _ = b.add(dir.join(".gitignore"));
        for comp in rel.parent().into_iter().flat_map(Path::components) {
            dir.push(comp);
            let _ = b.add(dir.join(".gitignore"));
        }
    }
    let Ok(gi) = b.build() else {
        return false;
    };
    gi.matched_path_or_any_parents(path, is_dir).is_ignore()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join(".git").join("info")).unwrap();
        fs::write(d.path().join(".gitignore"), "node_modules/\n/target\n").unwrap();
        for p in [
            "node_modules/pkg",
            "target/debug",
            "src",
            "build",
            "web/node_modules/x",
        ] {
            fs::create_dir_all(d.path().join(p)).unwrap();
        }
        fs::write(d.path().join("web").join(".gitignore"), "").unwrap();
        d
    }

    #[test]
    fn finds_repo_root() {
        let r = repo();
        assert_eq!(find_repo_root(&r.path().join("src")).unwrap(), r.path());
        let outside = tempfile::tempdir().unwrap();
        assert!(
            find_repo_root(outside.path()).is_none()
                || find_repo_root(outside.path()).unwrap() != r.path()
        );
    }

    #[test]
    fn only_ignored_dev_caches_are_deletable() {
        let r = repo();
        let p = r.path();
        assert!(is_ignored_dev_cache(p, &p.join("node_modules")));
        assert!(is_ignored_dev_cache(p, &p.join("node_modules").join("pkg")));
        assert!(is_ignored_dev_cache(p, &p.join("target").join("debug")));
        assert!(is_ignored_dev_cache(
            p,
            &p.join("web").join("node_modules").join("x")
        ));
        // 名前は開発キャッシュでも無視されていなければ不可
        assert!(!is_ignored_dev_cache(p, &p.join("build")));
        // ソースや .git は不可
        assert!(!is_ignored_dev_cache(p, &p.join("src")));
        assert!(!is_ignored_dev_cache(p, &p.join(".git")));
        assert!(!is_ignored_dev_cache(p, &p.join(".gitignore")));
    }
}

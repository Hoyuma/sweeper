//! ルールパック（PLAN.md「検出カテゴリ」）。どこがごみかはコードに書かず、`rules/*.toml` で定義する。
//!
//! - 同梱ルール：リポジトリの `rules/` を実行ファイルに埋め込む
//! - ユーザー定義ルール：`%APPDATA%\Sweeper\rules\*.toml`（同梱と同じ ID は無視。保護ガードは上書きできない）
//!
//! 検出は読み取りのみ。削除は P3 の sweeper-actions がガードを通して行う。

pub mod detect;
pub mod expand;
pub mod rule;

use std::path::Path;

pub use detect::{CategorySummary, DetectOptions, Item, detect_all, summarize};
pub use rule::{Method, Rule, RuleError, Scope, parse_pack};

/// 同梱のルールパック（ファイル名, 中身）。
pub const BUILTIN_PACKS: &[(&str, &str)] = &[
    ("temp.toml", include_str!("../../../rules/temp.toml")),
    ("browser.toml", include_str!("../../../rules/browser.toml")),
    ("gpu.toml", include_str!("../../../rules/gpu.toml")),
    ("apps.toml", include_str!("../../../rules/apps.toml")),
    (
        "thumbnails.toml",
        include_str!("../../../rules/thumbnails.toml"),
    ),
    ("crash.toml", include_str!("../../../rules/crash.toml")),
    ("windows.toml", include_str!("../../../rules/windows.toml")),
    ("recycle.toml", include_str!("../../../rules/recycle.toml")),
    ("dev.toml", include_str!("../../../rules/dev.toml")),
    (
        "downloads.toml",
        include_str!("../../../rules/downloads.toml"),
    ),
];

/// 同梱ルールを読む（壊れていたらパニック：テストで保証する）。
pub fn builtin_rules() -> Vec<Rule> {
    BUILTIN_PACKS
        .iter()
        .flat_map(|(f, t)| parse_pack(f, t).unwrap_or_else(|e| panic!("同梱ルールが不正: {e}")))
        .collect()
}

/// 同梱ルールにユーザー定義ルールを足す。読めないファイルは警告して飛ばす。
pub fn load_rules(user_dir: Option<&Path>) -> (Vec<Rule>, Vec<String>) {
    let mut rules = builtin_rules();
    let mut warnings = Vec::new();
    let Some(dir) = user_dir else {
        return (rules, warnings);
    };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return (rules, warnings);
    };
    let mut files: Vec<_> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
        })
        .collect();
    files.sort();
    for f in files {
        let name = f.display().to_string();
        let Ok(text) = std::fs::read_to_string(&f) else {
            warnings.push(format!("{name}: 読めません"));
            continue;
        };
        match parse_pack(&name, &text) {
            Ok(user) => {
                for r in user {
                    if rules.iter().any(|b| b.id == r.id) {
                        warnings.push(format!("{name}: {} は同梱ルールと同じ ID なので無視", r.id));
                    } else {
                        rules.push(r);
                    }
                }
            }
            Err(e) => warnings.push(e.to_string()),
        }
    }
    (rules, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_packs_are_valid_and_ids_unique() {
        let rules = builtin_rules();
        assert!(rules.len() >= 25, "{}", rules.len());
        let mut ids: Vec<_> = rules.iter().map(|r| r.id.as_str()).collect();
        ids.sort_unstable();
        let before = ids.len();
        ids.dedup();
        assert_eq!(before, ids.len(), "ID が重複している");
        // 他ユーザーにも広げられるキャッシュがある（設定「他のユーザーも対象」が効く。レビュー指摘）
        assert!(rules.iter().filter(|r| r.scope == Scope::AllUsers).count() >= 10);
        // Windows フォルダ配下を指すルールは公式手段だけ（ガードの絶対保護と整合）
        for r in &rules {
            if r.paths
                .iter()
                .any(|p| p.to_uppercase().starts_with("%WINDIR%"))
            {
                assert!(matches!(r.method, Method::Handler(_)), "{}", r.id);
            }
        }
    }

    #[test]
    fn user_rules_cannot_override_builtin() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("mine.toml"),
            r#"
[[rule]]
id = "temp.user"
category = "temp"
name = "上書きの試み"
risk = "safe"
paths = ["%TEMP%"]
method = "delete-dir"
regenerable = true
explain = "同梱ルールと同じ ID なので無視されるはず"

[[rule]]
id = "my.cache"
category = "app-cache"
name = "自作アプリのキャッシュ"
risk = "safe"
paths = ["%LOCALAPPDATA%\\MyApp\\Cache"]
method = "delete-contents"
regenerable = true
explain = "自作アプリのキャッシュ。次回起動時に作り直される"
"#,
        )
        .unwrap();
        std::fs::write(d.path().join("broken.toml"), "not = [toml").unwrap();
        let (rules, warnings) = load_rules(Some(d.path()));
        assert!(rules.iter().any(|r| r.id == "my.cache"));
        assert_eq!(rules.iter().filter(|r| r.id == "temp.user").count(), 1);
        assert_eq!(
            rules.iter().find(|r| r.id == "temp.user").unwrap().method,
            Method::DeleteContents
        );
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }
}

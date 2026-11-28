//! ルールの書式（PLAN.md「ルールの書式」）と読み込み・検証。

use serde::{Deserialize, Serialize};
use sweeper_core::Risk;

/// ルールの対象範囲。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Scope {
    #[default]
    CurrentUser,
    /// 他のユーザーのプロファイルも対象（既定オフ・キャッシュ系のみ）
    AllUsers,
    Machine,
}

/// 消し方。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "name")]
pub enum Method {
    /// フォルダの中身だけを消す（フォルダ自体は残す）
    DeleteContents,
    /// 一致したもの自体を消す（フォルダならフォルダごと、ファイルならそのファイル）
    DeleteDir,
    /// 隔離する
    Quarantine,
    /// Windows 標準などの公式手段（`handler:<name>`）
    Handler(String),
}

impl<'de> Deserialize<'de> for Method {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(match s.as_str() {
            "delete-contents" => Method::DeleteContents,
            "delete-dir" => Method::DeleteDir,
            "quarantine" => Method::Quarantine,
            other => match other.strip_prefix("handler:") {
                Some(name) if !name.is_empty() => Method::Handler(name.to_owned()),
                _ => return Err(serde::de::Error::custom(format!("不明な method: {other}"))),
            },
        })
    }
}

/// 1 ルール。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub category: String,
    pub name: String,
    pub risk: Risk,
    pub paths: Vec<String>,
    #[serde(default)]
    pub scope: Scope,
    pub method: Method,
    #[serde(default)]
    pub requires_closed: Vec<String>,
    #[serde(default)]
    pub min_age_hours: u32,
    #[serde(default)]
    pub regenerable: bool,
    /// 使用中なら再起動時の削除を選べる（キャッシュ系のみ）
    #[serde(default)]
    pub reboot_ok: bool,
    /// 「消すと何が起きるか」。必須（CLAUDE.md）
    pub explain: String,
    /// 同じグループ（アプリ名）でまとめて表示する
    #[serde(default)]
    pub group: Option<String>,
}

/// ルールパック 1 ファイル。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RulePack {
    #[serde(default, rename = "rule")]
    pub rules: Vec<Rule>,
}

#[derive(Debug, thiserror::Error)]
pub enum RuleError {
    #[error("{file}: TOML を読めません: {source}")]
    Parse {
        file: String,
        #[source]
        source: toml::de::Error,
    },
    #[error("{file}: ルール {id}: {reason}")]
    Invalid {
        file: String,
        id: String,
        reason: &'static str,
    },
}

/// TOML を読み、各ルールを検証する。
pub fn parse_pack(file: &str, text: &str) -> Result<Vec<Rule>, RuleError> {
    let pack: RulePack = toml::from_str(text).map_err(|source| RuleError::Parse {
        file: file.to_owned(),
        source,
    })?;
    for r in &pack.rules {
        validate(r).map_err(|reason| RuleError::Invalid {
            file: file.to_owned(),
            id: r.id.clone(),
            reason,
        })?;
    }
    Ok(pack.rules)
}

fn validate(r: &Rule) -> Result<(), &'static str> {
    if r.id.trim().is_empty() || r.name.trim().is_empty() || r.category.trim().is_empty() {
        return Err("id・name・category は必須");
    }
    if r.explain.trim().chars().count() < 8 {
        return Err("explain（消すとどうなるか）が無い・短すぎる");
    }
    if r.paths.is_empty() {
        return Err("paths が空");
    }
    for p in &r.paths {
        if p.contains("..") {
            return Err("paths に .. は使えない");
        }
        if !(p.starts_with('%') || p.as_bytes().get(1) == Some(&b':')) {
            return Err("paths は %環境変数% かドライブから始める");
        }
        if p.split('\\').any(|c| c == "**") {
            return Err("** は使えない（* は 1 階層のみ）");
        }
    }
    // 「安全」は再生成されるキャッシュに限る（PLAN.md「リスク」）
    if r.risk == Risk::Safe && !r.regenerable {
        return Err("risk = safe は regenerable = true のものだけ");
    }
    // 他ユーザーまで広げるのはキャッシュ系だけ
    if r.scope == Scope::AllUsers && (r.risk != Risk::Safe || !r.regenerable) {
        return Err("scope = all-users は再生成されるキャッシュだけ");
    }
    // システムは公式手段のみ
    if r.risk == Risk::System && !matches!(r.method, Method::Handler(_)) {
        return Err("risk = system は handler のみ");
    }
    // 要確認は即削除しない（隔離か公式手段）
    if r.risk == Risk::Review && matches!(r.method, Method::DeleteContents | Method::DeleteDir) {
        return Err("risk = review は quarantine か handler");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = r#"
[[rule]]
id = "browser.chrome.cache"
category = "browser-cache"
name = "Google Chrome のキャッシュ"
risk = "safe"
paths = ["%LOCALAPPDATA%\\Google\\Chrome\\User Data\\*\\Cache"]
method = "delete-contents"
requires_closed = ["chrome.exe"]
regenerable = true
explain = "次回起動時に自動で作り直される。初回のページ表示が少し遅くなるだけ"
"#;

    #[test]
    fn parses_plan_example() {
        let rules = parse_pack("x.toml", OK).unwrap();
        assert_eq!(rules.len(), 1);
        let r = &rules[0];
        assert_eq!(r.risk, Risk::Safe);
        assert_eq!(r.method, Method::DeleteContents);
        assert_eq!(r.scope, Scope::CurrentUser);
        assert_eq!(r.requires_closed, ["chrome.exe"]);
    }

    #[test]
    fn handler_method() {
        let t = OK
            .replace("risk = \"safe\"", "risk = \"system\"")
            .replace("\"delete-contents\"", "\"handler:Update Cleanup\"");
        assert_eq!(
            parse_pack("x", &t).unwrap()[0].method,
            Method::Handler("Update Cleanup".into())
        );
    }

    #[test]
    fn rejects_rules_without_explanation_or_unsafe_combinations() {
        let cases = [
            OK.replace(
                "explain = \"次回起動時に自動で作り直される。初回のページ表示が少し遅くなるだけ\"",
                "explain = \"\"",
            ),
            OK.replace("regenerable = true", "regenerable = false"),
            OK.replace("risk = \"safe\"", "risk = \"system\""),
            OK.replace("risk = \"safe\"", "risk = \"review\""),
            OK.replace("%LOCALAPPDATA%\\\\Google", "..\\\\Google"),
            OK.replace("\\\\*\\\\Cache", "\\\\**\\\\Cache"),
            OK.replace("\"delete-contents\"", "\"rm-rf\""),
            OK.replace(
                "regenerable = true",
                "regenerable = true\nunknown_field = 1",
            ),
        ];
        for (i, c) in cases.iter().enumerate() {
            assert!(parse_pack("x", c).is_err(), "ケース {i} は拒否されるべき");
        }
    }
}

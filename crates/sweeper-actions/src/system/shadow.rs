//! 復元ポイント（シャドウコピー）。一覧は CIM（言語に依存しない JSON）、削除・上限は vssadmin。
//! **最新の 1 つは必ず残す**（PLAN.md）。

use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::cmd::{CmdOutput, run, system32};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShadowCopy {
    pub id: String,
    /// 対象ボリューム（\\?\Volume{...}\）
    pub volume: String,
    /// 作成日時（CIM の DMTF 形式または ISO 形式の文字列）
    pub created: String,
}

/// PowerShell の ConvertTo-Json の出力を読む（1 件だとオブジェクト、複数だと配列になる）。
pub fn parse_list(json: &str) -> Vec<ShadowCopy> {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(rename = "ID")]
        id: Option<String>,
        #[serde(rename = "VolumeName")]
        volume: Option<String>,
        #[serde(rename = "InstallDate")]
        created: Option<serde_json::Value>,
    }
    let json = json.trim();
    if json.is_empty() {
        return Vec::new();
    }
    let raws: Vec<Raw> = match serde_json::from_str::<serde_json::Value>(json) {
        Ok(serde_json::Value::Array(a)) => a
            .into_iter()
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect(),
        Ok(v @ serde_json::Value::Object(_)) => {
            serde_json::from_value(v).ok().into_iter().collect()
        }
        _ => Vec::new(),
    };
    raws.into_iter()
        .filter_map(|r| {
            Some(ShadowCopy {
                id: r.id?,
                volume: r.volume.unwrap_or_default(),
                created: r
                    .created
                    .map(|v| {
                        v.as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| v.to_string())
                    })
                    .unwrap_or_default(),
            })
        })
        .collect()
}

/// 一覧（読み取りのみ。管理者）。
pub fn list() -> Result<Vec<ShadowCopy>, String> {
    let ps = system32(r"WindowsPowerShell\v1.0\powershell.exe");
    let out = run(
        &ps,
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-CimInstance Win32_ShadowCopy | Select-Object ID,VolumeName,@{n='InstallDate';e={$_.InstallDate.ToString('o')}} | ConvertTo-Json -Compress",
        ],
        Duration::from_secs(120),
    );
    if !out.ok() {
        return Err(out.error_text());
    }
    Ok(parse_list(&out.stdout))
}

/// 各ボリュームで最新以外のもの（削除してよいもの）を選ぶ（純粋関数）。
pub fn all_but_newest(mut list: Vec<ShadowCopy>) -> Vec<ShadowCopy> {
    list.sort_by(|a, b| {
        a.volume
            .cmp(&b.volume)
            .then_with(|| b.created.cmp(&a.created))
    });
    let mut out = Vec::new();
    let mut last_volume: Option<String> = None;
    for s in list {
        if last_volume.as_deref() == Some(s.volume.as_str()) {
            out.push(s);
        } else {
            last_volume = Some(s.volume.clone());
        }
    }
    out
}

fn valid_id(id: &str) -> bool {
    id.len() == 38
        && id.starts_with('{')
        && id.ends_with('}')
        && id[1..37].chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// 1 つ削除する（管理者）。
pub fn delete(id: &str) -> Result<CmdOutput, String> {
    if !valid_id(id) {
        return Err("シャドウコピーの ID が不正です".into());
    }
    let out = run(
        &system32("vssadmin.exe"),
        &["delete", "shadows", &format!("/shadow={id}"), "/quiet"],
        Duration::from_secs(600),
    );
    if out.ok() {
        Ok(out)
    } else {
        Err(out.error_text())
    }
}

/// 上限を変える（例 "10%"、"20GB"、"UNBOUNDED"）。`volume` は "C:" の形。
pub fn resize(volume: &str, max: &str) -> Result<CmdOutput, String> {
    let vol_ok =
        volume.len() == 2 && volume.as_bytes()[0].is_ascii_alphabetic() && volume.ends_with(':');
    let max_ok = max.eq_ignore_ascii_case("UNBOUNDED")
        || max
            .strip_suffix('%')
            .is_some_and(|n| n.parse::<u32>().is_ok_and(|n| (1..=100).contains(&n)))
        || max
            .strip_suffix("GB")
            .is_some_and(|n| n.parse::<u32>().is_ok());
    if !vol_ok || !max_ok {
        return Err("ボリュームか上限の指定が不正です".into());
    }
    let out = run(
        &system32("vssadmin.exe"),
        &[
            "resize",
            "shadowstorage",
            &format!("/for={volume}"),
            &format!("/on={volume}"),
            &format!("/maxsize={max}"),
        ],
        Duration::from_secs(300),
    );
    if out.ok() {
        Ok(out)
    } else {
        Err(out.error_text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(id: &str, v: &str, t: &str) -> ShadowCopy {
        ShadowCopy {
            id: id.into(),
            volume: v.into(),
            created: t.into(),
        }
    }

    #[test]
    fn parses_single_and_array_json() {
        let one = r#"{"ID":"{11111111-1111-1111-1111-111111111111}","VolumeName":"\\\\?\\Volume{a}\\","InstallDate":"2026-11-01T10:00:00.0000000+09:00"}"#;
        assert_eq!(parse_list(one).len(), 1);
        let many = format!("[{one},{one}]");
        assert_eq!(parse_list(&many).len(), 2);
        assert!(parse_list("").is_empty());
        assert!(parse_list("garbage").is_empty());
    }

    #[test]
    fn keeps_newest_per_volume() {
        let list = vec![
            s("{a}", "V1", "2026-11-01"),
            s("{b}", "V1", "2026-11-20"),
            s("{c}", "V1", "2026-10-01"),
            s("{d}", "V2", "2026-09-01"),
        ];
        let del: Vec<_> = all_but_newest(list).into_iter().map(|x| x.id).collect();
        assert_eq!(
            del,
            vec!["{a}", "{c}"],
            "V1 の最新 {{b}} と V2 の唯一の {{d}} は残る"
        );
    }

    #[test]
    fn rejects_bad_arguments_without_running() {
        assert!(delete("{bad}").is_err());
        assert!(delete("x /all").is_err());
        assert!(resize("C:", "0%").is_err());
        assert!(resize("C:\\", "10%").is_err());
        assert!(resize("C:", "10%; del").is_err());
        assert!(valid_id("{11111111-1111-1111-1111-111111111111}"));
    }
}

//! DISM（コンポーネントストアの分析・整理、予約済み記憶域）。出力は `/English` で取って解析する。

use std::time::Duration;

use serde::Serialize;

use super::cmd::{CmdOutput, run, system32};

/// AnalyzeComponentStore の結果。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentStore {
    /// エクスプローラーに見える WinSxS の大きさ（ハードリンク込み）
    pub explorer_size: Option<u64>,
    /// 実際の大きさ
    pub actual_size: Option<u64>,
    /// 回収できるパッケージの数
    pub reclaimable_packages: Option<u32>,
    pub cleanup_recommended: Option<bool>,
}

/// "Actual Size of Component Store : 7.52 GB" のような値をバイトにする。
fn parse_size(v: &str) -> Option<u64> {
    let mut it = v.split_whitespace();
    let n: f64 = it.next()?.parse().ok()?;
    let mul = match it.next()?.to_ascii_uppercase().as_str() {
        "BYTES" => 1.0,
        "KB" => 1024.0,
        "MB" => 1024.0 * 1024.0,
        "GB" => 1024.0 * 1024.0 * 1024.0,
        "TB" => 1024.0_f64.powi(4),
        _ => return None,
    };
    Some((n * mul) as u64)
}

/// AnalyzeComponentStore の英語出力を解析する（純粋関数）。
pub fn parse_analyze(out: &str) -> ComponentStore {
    let mut r = ComponentStore::default();
    for line in out.lines() {
        let Some((k, v)) = line.split_once(" : ") else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "Windows Explorer Reported Size of Component Store" => r.explorer_size = parse_size(v),
            "Actual Size of Component Store" => r.actual_size = parse_size(v),
            "Number of Reclaimable Packages" => r.reclaimable_packages = v.parse().ok(),
            "Component Store Cleanup Recommended" => {
                r.cleanup_recommended = Some(v.eq_ignore_ascii_case("Yes"))
            }
            _ => {}
        }
    }
    r
}

/// コンポーネントストアを分析する（読み取りのみ。管理者）。
pub fn analyze() -> Result<ComponentStore, String> {
    let out = run(
        &system32("dism.exe"),
        &[
            "/English",
            "/Online",
            "/Cleanup-Image",
            "/AnalyzeComponentStore",
        ],
        Duration::from_secs(30 * 60),
    );
    if !out.ok() {
        return Err(out.error_text());
    }
    Ok(parse_analyze(&out.stdout))
}

/// 古い部品を整理する。`/ResetBase` は使わない（更新のアンインストールができなくなるため。PLAN.md）。
pub fn start_component_cleanup() -> CmdOutput {
    run(
        &system32("dism.exe"),
        &[
            "/English",
            "/Online",
            "/Cleanup-Image",
            "/StartComponentCleanup",
        ],
        Duration::from_secs(3 * 3600),
    )
}

/// 予約済み記憶域が有効か（読み取りのみ）。
pub fn reserved_storage_enabled() -> Result<bool, String> {
    let out = run(
        &system32("dism.exe"),
        &["/English", "/Online", "/Get-ReservedStorageState"],
        Duration::from_secs(120),
    );
    if !out.ok() {
        return Err(out.error_text());
    }
    parse_reserved(&out.stdout).ok_or_else(|| "予約済み記憶域の状態を読めません".into())
}

pub fn parse_reserved(out: &str) -> Option<bool> {
    out.lines().find_map(|l| {
        let l = l.trim();
        l.strip_prefix("Reserved storage is ")
            .map(|s| s.trim_end_matches('.').eq_ignore_ascii_case("enabled"))
    })
}

/// 予約済み記憶域を有効・無効にする。戻り値は変更前の状態。
pub fn set_reserved_storage(enabled: bool) -> Result<bool, String> {
    let before = reserved_storage_enabled()?;
    let state = if enabled {
        "/State:Enabled"
    } else {
        "/State:Disabled"
    };
    let out = run(
        &system32("dism.exe"),
        &["/English", "/Online", "/Set-ReservedStorageState", state],
        Duration::from_secs(300),
    );
    if out.ok() {
        Ok(before)
    } else {
        Err(out.error_text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
Deployment Image Servicing and Management tool
Version: 10.0.26100.1

Image Version: 10.0.26100.2033

[===========================100.0%==========================]

Component Store (WinSxS) information:

Windows Explorer Reported Size of Component Store : 9.21 GB

Actual Size of Component Store : 8.89 GB

    Shared with Windows : 5.41 GB
    Backups and Disabled Features : 3.21 GB
    Cache and Temporary Data :  271.37 MB

Date of Last Cleanup : 2026-10-01 09:12:33

Number of Reclaimable Packages : 3
Component Store Cleanup Recommended : Yes
The operation completed successfully.
";

    #[test]
    fn parses_analyze_output() {
        let r = parse_analyze(SAMPLE);
        assert_eq!(r.reclaimable_packages, Some(3));
        assert_eq!(r.cleanup_recommended, Some(true));
        assert_eq!(
            r.actual_size,
            Some((8.89 * 1024.0 * 1024.0 * 1024.0) as u64)
        );
        assert!(r.explorer_size.unwrap() > r.actual_size.unwrap());
        assert_eq!(
            parse_size("271.37 MB"),
            Some((271.37 * 1024.0 * 1024.0) as u64)
        );
        assert_eq!(parse_size("n/a"), None);
    }

    #[test]
    fn parses_reserved_state() {
        assert_eq!(
            parse_reserved(
                "...\nReserved storage is enabled.\nThe operation completed successfully."
            ),
            Some(true)
        );
        assert_eq!(parse_reserved("Reserved storage is disabled."), Some(false));
        assert_eq!(parse_reserved("Error: 740"), None);
    }
}

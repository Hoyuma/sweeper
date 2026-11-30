//! インストール済みアプリの一覧（PLAN.md「一覧の取得元」）。読み取りのみ。
//!
//! - Win32：`Uninstall` キー（HKLM 64/32 ビット、HKCU）
//! - Store：PackageManager（現在のユーザー。フレームワーク・システム署名は除く）

use std::collections::HashMap;
use std::path::Path;

use serde::Serialize;
use winreg::RegKey;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY};

use crate::command::{InstallerKind, classify};

/// どこから見つけたか。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Hklm64,
    Hklm32,
    Hkcu,
    Store,
}

/// アプリ 1 件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppEntry {
    /// 安定した ID（`reg:<source>:<キー名>` または `store:<PackageFullName>`）
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub install_location: Option<String>,
    pub uninstall_string: Option<String>,
    pub quiet_uninstall_string: Option<String>,
    /// レジストリの EstimatedSize（バイト換算）。実測は別
    pub estimated_size: Option<u64>,
    /// インストール日（YYYYMMDD）
    pub install_date: Option<String>,
    pub kind: InstallerKind,
    /// アンインストールを確認なしで実行できるか
    pub silent: bool,
    pub source: Source,
    /// レジストリのキー名（MSI なら ProductCode）
    pub key: String,
    /// 削除不可（NoRemove）
    pub no_remove: bool,
    /// アンインストーラが見つからない壊れた項目
    pub broken: bool,
}

/// レジストリの値（文字列か数値）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Str(String),
    Num(u32),
}

impl Value {
    fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s.as_str()),
            Value::Num(_) => None,
        }
    }
    fn as_num(&self) -> Option<u32> {
        match self {
            Value::Num(n) => Some(*n),
            Value::Str(s) => s.trim().parse().ok(),
        }
    }
}

/// Uninstall キー 1 つ分の値から `AppEntry` を作る（純粋関数）。一覧に出さないものは `None`。
///
/// 出さないもの：表示名が無い、SystemComponent=1、更新プログラム（ParentKeyName／ReleaseType が更新）。
pub fn from_values(
    source: Source,
    key: &str,
    v: &HashMap<String, Value>,
    exists: impl Fn(&Path) -> bool,
) -> Option<AppEntry> {
    let get = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let name = get("DisplayName")?.to_owned();
    if v.get("SystemComponent").and_then(Value::as_num) == Some(1) || get("ParentKeyName").is_some()
    {
        return None;
    }
    if get("ReleaseType").is_some_and(|r| r.contains("Update") || r.contains("Hotfix")) {
        return None;
    }
    let uninstall = get("UninstallString").map(str::to_owned);
    let quiet = get("QuietUninstallString").map(str::to_owned);
    let is_msi = v.get("WindowsInstaller").and_then(Value::as_num) == Some(1);
    let inno = get("Inno Setup: App Path").is_some();
    let kind = classify(is_msi, inno, uninstall.as_deref());
    let silent = quiet.is_some()
        || matches!(
            kind,
            InstallerKind::Msi | InstallerKind::Inno | InstallerKind::Nsis
        );
    let location =
        get("InstallLocation").map(|s| s.trim_matches('"').trim_end_matches('\\').to_owned());
    // 壊れた項目：MSI 以外で、アンインストーラの実行ファイルが無い
    // MSI と判定したもの（WindowsInstaller=1 が無くても msiexec を呼ぶもの）は実行ファイルの有無で判断しない
    let broken = kind != InstallerKind::Msi
        && match uninstall.as_deref().and_then(crate::command::program_path) {
            Some(exe) => !exists(Path::new(&exe)),
            None => quiet.is_none(),
        };
    Some(AppEntry {
        id: format!("reg:{}:{key}", source_tag(source)),
        name,
        publisher: get("Publisher").unwrap_or_default().to_owned(),
        version: get("DisplayVersion").unwrap_or_default().to_owned(),
        install_location: location,
        uninstall_string: uninstall,
        quiet_uninstall_string: quiet,
        estimated_size: v
            .get("EstimatedSize")
            .and_then(Value::as_num)
            .map(|kb| u64::from(kb) * 1024),
        install_date: get("InstallDate")
            .filter(|d| d.len() == 8 && d.chars().all(|c| c.is_ascii_digit()))
            .map(str::to_owned),
        kind,
        silent,
        source,
        key: key.to_owned(),
        no_remove: v.get("NoRemove").and_then(Value::as_num) == Some(1),
        broken,
    })
}

pub fn source_tag(s: Source) -> &'static str {
    match s {
        Source::Hklm64 => "hklm64",
        Source::Hklm32 => "hklm32",
        Source::Hkcu => "hkcu",
        Source::Store => "store",
    }
}

pub const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";

/// レジストリのキーを開く（読み取りのみ）。
pub fn open_root(source: Source, write: bool) -> std::io::Result<RegKey> {
    let flags = if write {
        KEY_READ | winreg::enums::KEY_WRITE
    } else {
        KEY_READ
    };
    match source {
        Source::Hklm64 => RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(UNINSTALL_KEY, flags | KEY_WOW64_64KEY),
        Source::Hklm32 => RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey_with_flags(UNINSTALL_KEY, flags | KEY_WOW64_32KEY),
        // 別アカウントで昇格していても、ログオン中のユーザーのもの（ADR-0012）
        Source::Hkcu => sweeper_core::user::target().open_subkey(UNINSTALL_KEY, flags),
        Source::Store => Err(std::io::Error::other("Store はレジストリではない")),
    }
}

/// Win32 アプリの一覧。
pub fn list_win32() -> Vec<AppEntry> {
    let mut out: Vec<AppEntry> = Vec::new();
    for source in [Source::Hklm64, Source::Hklm32, Source::Hkcu] {
        let Ok(root) = open_root(source, false) else {
            continue;
        };
        for key in root.enum_keys().flatten() {
            let Ok(k) = root.open_subkey(&key) else {
                continue;
            };
            let mut values = HashMap::new();
            for (name, raw) in k.enum_values().flatten() {
                let v = match raw.vtype {
                    winreg::enums::RegType::REG_DWORD => {
                        let b = &raw.bytes;
                        if b.len() >= 4 {
                            Value::Num(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                        } else {
                            continue;
                        }
                    }
                    winreg::enums::RegType::REG_SZ | winreg::enums::RegType::REG_EXPAND_SZ => {
                        // 文字列はそのまま読む（コマンドラインの引用符は command 側で解釈する）
                        match <String as winreg::types::FromRegValue>::from_reg_value(&raw) {
                            Ok(s) => Value::Str(s),
                            Err(_) => continue,
                        }
                    }
                    _ => continue,
                };
                values.insert(name, v);
            }
            if let Some(app) = from_values(source, &key, &values, |p| p.exists()) {
                out.push(app);
            }
        }
    }
    // 64/32 ビットの両方に同じものが出ることがある（同じ名前・版・場所）
    out.sort_by_key(|a| (a.name.to_lowercase(), a.version.clone()));
    out.dedup_by(|a, b| {
        a.name == b.name && a.version == b.version && a.install_location == b.install_location
    });
    out
}

/// Store アプリ（対象ユーザー。別アカウントで昇格していてもログオン中のユーザー。ADR-0012）。
pub fn list_store() -> Vec<AppEntry> {
    use windows::ApplicationModel::PackageSignatureKind;
    use windows::Management::Deployment::PackageManager;
    let Ok(pm) = PackageManager::new() else {
        return Vec::new();
    };
    // 空文字列は「プロセスのユーザー」。別アカウントで昇格しているときはログオン中のユーザーの SID を渡す
    let target = sweeper_core::user::target();
    let sid = if target.is_process_user {
        windows::core::HSTRING::new()
    } else {
        windows::core::HSTRING::from(target.sid.as_str())
    };
    let Ok(pkgs) = pm.FindPackagesByUserSecurityId(&sid) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for p in pkgs {
        let skip = p.IsFramework().unwrap_or(true)
            || p.IsResourcePackage().unwrap_or(true)
            || p.SignatureKind()
                .map_or(true, |k| k == PackageSignatureKind::System);
        if skip {
            continue;
        }
        let Ok(id) = p.Id() else {
            continue;
        };
        let full = id.FullName().map(|s| s.to_string()).unwrap_or_default();
        let name = p.DisplayName().map(|s| s.to_string()).unwrap_or_default();
        if full.is_empty() || name.is_empty() || name.starts_with("ms-resource:") {
            continue;
        }
        let v = id.Version().ok();
        out.push(AppEntry {
            id: format!("store:{full}"),
            name,
            publisher: p
                .PublisherDisplayName()
                .map(|s| s.to_string())
                .unwrap_or_default(),
            version: v
                .map(|v| format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Revision))
                .unwrap_or_default(),
            install_location: p.InstalledPath().ok().map(|s| s.to_string()),
            uninstall_string: None,
            quiet_uninstall_string: None,
            estimated_size: None,
            install_date: None,
            kind: InstallerKind::Store,
            silent: true,
            source: Source::Store,
            key: full,
            no_remove: false,
            broken: false,
        });
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vals(pairs: &[(&str, Value)]) -> HashMap<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }
    fn s(x: &str) -> Value {
        Value::Str(x.to_owned())
    }

    #[test]
    fn msi_entry() {
        let v = vals(&[
            ("DisplayName", s("7-Zip 24.08 (x64 edition)")),
            ("DisplayVersion", s("24.08.00.0")),
            ("Publisher", s("Igor Pavlov")),
            ("WindowsInstaller", Value::Num(1)),
            (
                "UninstallString",
                s("MsiExec.exe /I{23170F69-40C1-2702-2408-000001000000}"),
            ),
            ("EstimatedSize", Value::Num(5000)),
            ("InstallDate", s("20260101")),
            ("InstallLocation", s("C:\\Program Files\\7-Zip\\")),
        ]);
        let a = from_values(
            Source::Hklm64,
            "{23170F69-40C1-2702-2408-000001000000}",
            &v,
            |_| false,
        )
        .unwrap();
        assert_eq!(a.kind, InstallerKind::Msi);
        assert!(a.silent && !a.broken);
        assert_eq!(a.estimated_size, Some(5000 * 1024));
        assert_eq!(
            a.install_location.as_deref(),
            Some("C:\\Program Files\\7-Zip")
        );
        assert_eq!(a.id, "reg:hklm64:{23170F69-40C1-2702-2408-000001000000}");
    }

    #[test]
    fn inno_nsis_other_and_broken() {
        let inno = vals(&[
            ("DisplayName", s("Foo")),
            (
                "UninstallString",
                s("\"C:\\Program Files\\Foo\\unins000.exe\""),
            ),
            ("Inno Setup: App Path", s("C:\\Program Files\\Foo")),
        ]);
        let a = from_values(Source::Hklm32, "Foo_is1", &inno, |_| true).unwrap();
        assert_eq!(a.kind, InstallerKind::Inno);
        assert!(a.silent);
        let nsis = vals(&[
            ("DisplayName", s("Bar")),
            ("UninstallString", s("C:\\Bar\\Uninstall.exe")),
        ]);
        let b = from_values(Source::Hkcu, "Bar", &nsis, |_| true).unwrap();
        assert_eq!(b.kind, InstallerKind::Nsis);
        let other = vals(&[
            ("DisplayName", s("Baz")),
            ("UninstallString", s("C:\\Baz\\remove-baz.exe --gui")),
        ]);
        let c = from_values(Source::Hkcu, "Baz", &other, |_| true).unwrap();
        assert_eq!(c.kind, InstallerKind::Other);
        assert!(!c.silent);
        // アンインストーラが無い
        let d = from_values(Source::Hkcu, "Baz", &other, |_| false).unwrap();
        assert!(d.broken);
    }

    #[test]
    fn msi_by_command_without_flag_is_not_broken() {
        // レビュー指摘：WindowsInstaller=1 が無くても msiexec を呼ぶものは壊れた項目にしない
        let v = vals(&[
            ("DisplayName", s("Tool")),
            (
                "UninstallString",
                s("MsiExec.exe /X{23170F69-40C1-2702-2408-000001000000}"),
            ),
        ]);
        let a = from_values(Source::Hklm64, "Tool", &v, |_| false).unwrap();
        assert_eq!(a.kind, InstallerKind::Msi);
        assert!(!a.broken);
    }

    #[test]
    fn quoted_uninstall_string_keeps_its_quotes() {
        // レビュー指摘：引用符を剥がすと実行ファイルと引数の区切りが壊れる
        let v = vals(&[
            ("DisplayName", s("Bar")),
            (
                "UninstallString",
                s("\"C:\\Program Files\\Bar\\Uninstall.exe\" /S"),
            ),
        ]);
        let a = from_values(Source::Hkcu, "Bar", &v, |_| true).unwrap();
        let c = crate::command::build(&a).unwrap();
        assert_eq!(c.program, "C:\\Program Files\\Bar\\Uninstall.exe");
        assert_eq!(c.args, "/S");
    }

    #[test]
    fn hidden_entries() {
        for v in [
            vals(&[("DisplayVersion", s("1"))]),
            vals(&[("DisplayName", s("x")), ("SystemComponent", Value::Num(1))]),
            vals(&[("DisplayName", s("KB123")), ("ParentKeyName", s("Office"))]),
            vals(&[
                ("DisplayName", s("Hotfix")),
                ("ReleaseType", s("Security Update")),
            ]),
        ] {
            assert!(from_values(Source::Hklm64, "k", &v, |_| true).is_none());
        }
    }

    #[test]
    fn real_inventory_reads_without_error() {
        // 実機の一覧（読み取りのみ）。中身は環境次第だが、壊れずに返ること
        let apps = list_win32();
        assert!(apps.iter().all(|a| !a.name.is_empty()));
        let store = list_store();
        assert!(store.iter().all(|a| a.id.starts_with("store:")));
    }
}

//! 再インストール用リストの書き出し（PLAN.md「再インストール用リスト書き出し」）。
//!
//! winget の ID との紐付けは、winget の利用規約への同意が必要になる場合があるため自動では行わない（ADR-0006）。
//! 名前・発行元・版・種類・Store の ID を JSON と CSV で書き出す。

use serde::Serialize;

use crate::AppEntry;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Row<'a> {
    name: &'a str,
    publisher: &'a str,
    version: &'a str,
    kind: crate::InstallerKind,
    /// Store アプリの PackageFullName
    store_id: Option<&'a str>,
}

pub fn to_json(apps: &[AppEntry]) -> String {
    let rows: Vec<Row<'_>> = apps.iter().map(row).collect();
    serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".into())
}

/// Excel で開けるよう BOM 付き UTF-8 の CSV。
pub fn to_csv(apps: &[AppEntry]) -> String {
    let esc = |s: &str| {
        if s.contains([',', '"', '\n']) {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_owned()
        }
    };
    let mut out = String::from("\u{feff}名前,発行元,バージョン,種類,Store ID\r\n");
    for a in apps {
        let r = row(a);
        out.push_str(&format!(
            "{},{},{},{:?},{}\r\n",
            esc(r.name),
            esc(r.publisher),
            esc(r.version),
            r.kind,
            esc(r.store_id.unwrap_or(""))
        ));
    }
    out
}

fn row(a: &AppEntry) -> Row<'_> {
    Row {
        name: &a.name,
        publisher: &a.publisher,
        version: &a.version,
        kind: a.kind,
        store_id: (a.kind == crate::InstallerKind::Store).then_some(a.key.as_str()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::Source;

    #[test]
    fn csv_escapes_and_json_lists_all() {
        let a = AppEntry {
            id: "x".into(),
            name: "Foo, \"Pro\"".into(),
            publisher: "Contoso".into(),
            version: "1.2".into(),
            install_location: None,
            uninstall_string: None,
            quiet_uninstall_string: None,
            estimated_size: None,
            install_date: None,
            kind: crate::InstallerKind::Msi,
            silent: true,
            source: Source::Hklm64,
            key: "{X}".into(),
            no_remove: false,
            broken: false,
        };
        let csv = to_csv(std::slice::from_ref(&a));
        assert!(csv.contains("\"Foo, \"\"Pro\"\"\",Contoso,1.2,Msi,"));
        assert!(csv.starts_with('\u{feff}'));
        let json: serde_json::Value = serde_json::from_str(&to_json(&[a])).unwrap();
        assert_eq!(json[0]["name"], "Foo, \"Pro\"");
        assert!(json[0]["storeId"].is_null());
    }
}

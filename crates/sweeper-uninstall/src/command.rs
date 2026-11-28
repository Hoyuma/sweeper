//! アンインストールのコマンド組み立て（純粋関数）と実行。
//!
//! サイレント実行の決め方（PLAN.md「まとめてアンインストールの流れ」）：
//! 1. QuietUninstallString があればそれ
//! 2. MSI：`msiexec /x {ProductCode} /qn /norestart`
//! 3. Inno Setup：`unins000.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART`
//! 4. NSIS：`Uninstall.exe /S`
//! 5. それ以外：UninstallString をそのまま（画面が出る＝対話的）

use serde::Serialize;

/// インストーラの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InstallerKind {
    Msi,
    Inno,
    Nsis,
    Store,
    Other,
}

/// 種類を推定する。
pub fn classify(is_msi: bool, inno_value: bool, uninstall: Option<&str>) -> InstallerKind {
    if is_msi || uninstall.is_some_and(|u| u.to_lowercase().contains("msiexec")) {
        return InstallerKind::Msi;
    }
    let Some(u) = uninstall else {
        return InstallerKind::Other;
    };
    let exe = program_path(u).unwrap_or_default().to_lowercase();
    let file = exe.rsplit('\\').next().unwrap_or_default();
    if inno_value
        || (file.starts_with("unins")
            && file.ends_with(".exe")
            && file[5..file.len() - 4].chars().all(|c| c.is_ascii_digit()))
    {
        InstallerKind::Inno
    } else if file == "uninstall.exe" || file == "uninst.exe" {
        InstallerKind::Nsis
    } else {
        InstallerKind::Other
    }
}

/// コマンドラインから実行ファイルのパスを取り出す（`"C:\a b\x.exe" /S` → `C:\a b\x.exe`）。
pub fn program_path(cmd: &str) -> Option<String> {
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        return rest
            .split('"')
            .next()
            .map(str::to_owned)
            .filter(|s| !s.is_empty());
    }
    // 引用なし：.exe までを実行ファイルとみなす（空白を含むパスに対応）
    let lower = cmd.to_lowercase();
    if let Some(i) = lower.find(".exe") {
        return Some(cmd[..i + 4].to_owned());
    }
    cmd.split_whitespace().next().map(str::to_owned)
}

/// 実行するコマンド。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UninstallCommand {
    pub program: String,
    /// 引数（そのまま渡す。Windows のコマンドライン規則に従った文字列）
    pub args: String,
    pub silent: bool,
}

/// Win32 アプリのアンインストールコマンドを組み立てる。組み立てられなければ `None`。
pub fn build(app: &crate::AppEntry) -> Option<UninstallCommand> {
    if let Some(q) = &app.quiet_uninstall_string {
        return split(q, true);
    }
    match app.kind {
        InstallerKind::Msi => {
            let code = product_code(&app.key)
                .or_else(|| app.uninstall_string.as_deref().and_then(product_code))?;
            Some(UninstallCommand {
                program: "msiexec.exe".into(),
                args: format!("/x {code} /qn /norestart"),
                silent: true,
            })
        }
        InstallerKind::Inno => {
            let mut c = split(app.uninstall_string.as_deref()?, true)?;
            c.args = join_args(&c.args, "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART");
            Some(c)
        }
        InstallerKind::Nsis => {
            let mut c = split(app.uninstall_string.as_deref()?, true)?;
            if !c.args.to_uppercase().split_whitespace().any(|a| a == "/S") {
                c.args = join_args(&c.args, "/S");
            }
            Some(c)
        }
        InstallerKind::Other => split(app.uninstall_string.as_deref()?, false),
        InstallerKind::Store => None,
    }
}

fn join_args(a: &str, b: &str) -> String {
    if a.trim().is_empty() {
        b.to_owned()
    } else {
        format!("{} {b}", a.trim())
    }
}

fn split(cmd: &str, silent: bool) -> Option<UninstallCommand> {
    let program = program_path(cmd)?;
    let cmd = cmd.trim();
    let rest = if cmd.starts_with('"') {
        cmd[program.len() + 2..].trim()
    } else {
        cmd[program.len()..].trim()
    };
    Some(UninstallCommand {
        program,
        args: rest.to_owned(),
        silent,
    })
}

/// `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` を取り出す。
pub fn product_code(s: &str) -> Option<String> {
    let start = s.find('{')?;
    let end = start + s[start..].find('}')?;
    let code = &s[start..=end];
    let ok = code.len() == 38
        && code[1..37]
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == '-');
    ok.then(|| code.to_uppercase())
}

/// 実行結果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum RunResult {
    Success,
    /// 成功したが再起動が必要（3010・1641）
    RebootRequired,
    /// もう入っていない（1605）
    AlreadyRemoved,
    /// 利用者が取り消した（1602）
    Cancelled,
    Failed {
        code: i32,
    },
    Timeout,
    CouldNotStart {
        message: String,
    },
}

pub fn interpret(code: i32) -> RunResult {
    match code {
        0 => RunResult::Success,
        3010 | 1641 => RunResult::RebootRequired,
        1605 => RunResult::AlreadyRemoved,
        1602 => RunResult::Cancelled,
        c => RunResult::Failed { code: c },
    }
}

/// コマンドを実行して終了を待つ（**実際にアプリを削除する。テストからは呼ばない**）。
pub fn run(cmd: &UninstallCommand, timeout: std::time::Duration) -> RunResult {
    use std::os::windows::process::CommandExt;
    let child = std::process::Command::new(&cmd.program)
        .raw_arg(&cmd.args)
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            return RunResult::CouldNotStart {
                message: e.to_string(),
            };
        }
    };
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return interpret(status.code().unwrap_or(-1)),
            Ok(None) if start.elapsed() > timeout => return RunResult::Timeout,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(250)),
            Err(e) => {
                return RunResult::CouldNotStart {
                    message: e.to_string(),
                };
            }
        }
    }
}

/// Store アプリを削除する（**実際に削除する。テストからは呼ばない**）。
pub fn remove_store_package(full_name: &str) -> RunResult {
    use windows::Management::Deployment::PackageManager;
    let r = (|| -> windows::core::Result<bool> {
        let pm = PackageManager::new()?;
        let op = pm.RemovePackageAsync(&windows::core::HSTRING::from(full_name))?;
        let res = op.join()?;
        Ok(res.IsRegistered().unwrap_or(true))
    })();
    match r {
        Ok(false) => RunResult::Success,
        Ok(true) => RunResult::Failed { code: -1 },
        Err(e) => RunResult::CouldNotStart {
            message: e.message(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppEntry;
    use crate::inventory::Source;

    fn app(kind: InstallerKind, key: &str, u: Option<&str>, q: Option<&str>) -> AppEntry {
        AppEntry {
            id: "x".into(),
            name: "x".into(),
            publisher: String::new(),
            version: String::new(),
            install_location: None,
            uninstall_string: u.map(str::to_owned),
            quiet_uninstall_string: q.map(str::to_owned),
            estimated_size: None,
            install_date: None,
            kind,
            silent: true,
            source: Source::Hklm64,
            key: key.into(),
            no_remove: false,
            broken: false,
        }
    }

    #[test]
    fn program_path_parsing() {
        assert_eq!(
            program_path(r#""C:\Program Files\Foo\unins000.exe" /x"#).as_deref(),
            Some(r"C:\Program Files\Foo\unins000.exe")
        );
        assert_eq!(
            program_path(r"C:\Program Files\Bar\Uninstall.exe /S").as_deref(),
            Some(r"C:\Program Files\Bar\Uninstall.exe")
        );
        assert_eq!(
            program_path("MsiExec.exe /I{X}").as_deref(),
            Some("MsiExec.exe")
        );
        assert_eq!(program_path("  ").as_deref(), None);
    }

    #[test]
    fn builds_silent_commands_per_installer() {
        let msi = build(&app(
            InstallerKind::Msi,
            "{23170F69-40C1-2702-2408-000001000000}",
            Some("MsiExec.exe /I{23170F69-40C1-2702-2408-000001000000}"),
            None,
        ))
        .unwrap();
        assert_eq!(msi.program, "msiexec.exe");
        assert_eq!(
            msi.args,
            "/x {23170F69-40C1-2702-2408-000001000000} /qn /norestart"
        );
        let inno = build(&app(
            InstallerKind::Inno,
            "Foo_is1",
            Some(r#""C:\Program Files\Foo\unins000.exe""#),
            None,
        ))
        .unwrap();
        assert_eq!(inno.program, r"C:\Program Files\Foo\unins000.exe");
        assert_eq!(inno.args, "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART");
        let nsis = build(&app(
            InstallerKind::Nsis,
            "Bar",
            Some(r"C:\Bar\Uninstall.exe /S"),
            None,
        ))
        .unwrap();
        assert_eq!(nsis.args, "/S", "/S を二重に付けない");
        let quiet = build(&app(
            InstallerKind::Other,
            "Baz",
            Some("x.exe"),
            Some(r#""C:\Baz\u.exe" --quiet"#),
        ))
        .unwrap();
        assert_eq!(
            (quiet.program.as_str(), quiet.args.as_str(), quiet.silent),
            (r"C:\Baz\u.exe", "--quiet", true)
        );
        let other = build(&app(
            InstallerKind::Other,
            "Q",
            Some(r"C:\Q\remove.exe --gui"),
            None,
        ))
        .unwrap();
        assert!(!other.silent);
        assert!(build(&app(InstallerKind::Store, "s", None, None)).is_none());
        assert!(
            build(&app(
                InstallerKind::Msi,
                "notacode",
                Some("msiexec /x nothing"),
                None
            ))
            .is_none()
        );
    }

    #[test]
    fn classify_and_exit_codes() {
        assert_eq!(
            classify(false, false, Some(r"C:\a\unins001.exe")),
            InstallerKind::Inno
        );
        assert_eq!(
            classify(false, false, Some(r"C:\a\uninstall-helper.exe")),
            InstallerKind::Other
        );
        assert_eq!(
            classify(false, false, Some("MsiExec.exe /X{...}")),
            InstallerKind::Msi
        );
        assert_eq!(interpret(0), RunResult::Success);
        assert_eq!(interpret(3010), RunResult::RebootRequired);
        assert_eq!(interpret(1605), RunResult::AlreadyRemoved);
        assert_eq!(interpret(5), RunResult::Failed { code: 5 });
        assert_eq!(
            product_code("x{abcdef01-2345-6789-abcd-ef0123456789}y").as_deref(),
            Some("{ABCDEF01-2345-6789-ABCD-EF0123456789}")
        );
    }
}

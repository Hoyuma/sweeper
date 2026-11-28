//! 外部コマンド（dism・powercfg・cleanmgr・vssadmin・powershell）の実行。

use std::time::Duration;

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CmdOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl CmdOutput {
    pub fn ok(&self) -> bool {
        self.code == Some(0) && !self.timed_out
    }

    /// 失敗の説明（画面とジャーナル用）。
    pub fn error_text(&self) -> String {
        let tail = |s: &str| {
            s.trim()
                .lines()
                .rev()
                .take(5)
                .collect::<Vec<_>>()
                .join(" / ")
        };
        format!(
            "終了コード {:?}：{} {}",
            self.code,
            tail(&self.stderr),
            tail(&self.stdout)
        )
    }
}

/// System32 の実行ファイルのフルパス（PATH の差し替えに影響されない）。
pub fn system32(exe: &str) -> std::path::PathBuf {
    let windir = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    std::path::PathBuf::from(windir).join("System32").join(exe)
}

/// 実行して終了を待つ。標準出力はシステムのコードページなので、可能なら呼び出し側で英語出力を指定する。
pub fn run(program: &std::path::Path, args: &[&str], timeout: Duration) -> CmdOutput {
    use std::io::Read;
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let child = std::process::Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            return CmdOutput {
                code: None,
                stdout: String::new(),
                stderr: e.to_string(),
                timed_out: false,
            };
        }
    };
    let mut so = child.stdout.take();
    let mut se = child.stderr.take();
    // 標準出力と標準エラーを別々のスレッドで同時に読む（片方の詰まりで子プロセスが止まらないように）
    let reader = |pipe: Option<Box<dyn Read + Send>>| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
        });
        rx
    };
    let rx_out = reader(so.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let rx_err = reader(se.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let start = std::time::Instant::now();
    let (code, timed_out) = loop {
        match child.try_wait() {
            Ok(Some(st)) => break (st.code(), false),
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                break (None, true);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(_) => break (None, false),
        }
    };
    let stdout = rx_out
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_default();
    let stderr = rx_err
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or_default();
    CmdOutput {
        code,
        stdout,
        stderr,
        timed_out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_a_harmless_system32_command() {
        let out = run(
            &system32("cmd.exe"),
            &["/C", "echo", "ok"],
            Duration::from_secs(10),
        );
        assert!(out.ok(), "{out:?}");
        assert!(out.stdout.contains("ok"));
        let bad = run(
            &system32("cmd.exe"),
            &["/C", "exit", "3"],
            Duration::from_secs(10),
        );
        assert_eq!(bad.code, Some(3));
        assert!(bad.error_text().contains("3"));
    }
}

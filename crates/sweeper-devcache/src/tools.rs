//! 開発ツールの公式な掃除コマンド。ツール自身のコマンドがある場合はフォルダ削除より優先する（PLAN.md「追加機能」）。
//!
//! コマンドの実行は外部ツールに任せる（このアプリはファイルを消さない）。出力はジャーナルに残す。

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use sweeper_core::Risk;

/// ツール 1 つ分。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub id: &'static str,
    pub name: &'static str,
    /// 実行ファイル名（PATH から探す）
    pub exe: &'static str,
    pub args: &'static [&'static str],
    pub risk: Risk,
    pub explain: &'static str,
    /// 大きさを測るキャッシュの場所（%変数% 付き）。測れないものは空
    pub cache_paths: &'static [&'static str],
    /// 実行の前提を確かめる読み取りだけのコマンド（例：Docker のエンジンが動いているか）。
    /// 空なら確かめない。失敗したら掃除コマンドは実行しない
    #[serde(skip)]
    pub probe: &'static [&'static str],
}

/// Docker のエンジン（デーモン）に接続できるかを確かめる。サーバーの版を聞くだけで何も変えない。
const DOCKER_PROBE: &[&str] = &["version", "--format", "{{.Server.Version}}"];

/// 掃除コマンドの一覧（PLAN.md の表）。
pub fn catalog() -> Vec<Tool> {
    vec![
        Tool {
            id: "npm",
            name: "npm のキャッシュ",
            exe: "npm",
            args: &["cache", "clean", "--force"],
            risk: Risk::Safe,
            explain: "ダウンロード済みパッケージの保存。次に install するとき再ダウンロードされる",
            cache_paths: &["%LOCALAPPDATA%\\npm-cache"],
            probe: &[],
        },
        Tool {
            id: "pnpm",
            name: "pnpm のストア（使っていないもの）",
            exe: "pnpm",
            args: &["store", "prune"],
            risk: Risk::Safe,
            explain: "どのプロジェクトからも使われていないパッケージだけを消す。使っているものは残る",
            cache_paths: &["%LOCALAPPDATA%\\pnpm\\store"],
            probe: &[],
        },
        Tool {
            id: "yarn",
            name: "yarn のキャッシュ",
            exe: "yarn",
            args: &["cache", "clean"],
            risk: Risk::Safe,
            explain: "ダウンロード済みパッケージの保存。次に install するとき再ダウンロードされる",
            cache_paths: &["%LOCALAPPDATA%\\Yarn\\Cache"],
            probe: &[],
        },
        Tool {
            id: "pip",
            name: "pip のキャッシュ",
            exe: "pip",
            args: &["cache", "purge"],
            risk: Risk::Safe,
            explain: "ダウンロード済みのパッケージの保存。入っているパッケージには影響しない",
            cache_paths: &["%LOCALAPPDATA%\\pip\\Cache"],
            probe: &[],
        },
        Tool {
            id: "uv",
            name: "uv のキャッシュ",
            exe: "uv",
            args: &["cache", "clean"],
            risk: Risk::Safe,
            explain: "ダウンロード済みのパッケージの保存。次に使うとき再ダウンロードされる",
            cache_paths: &["%LOCALAPPDATA%\\uv\\cache"],
            probe: &[],
        },
        Tool {
            id: "conda",
            name: "conda のキャッシュ",
            exe: "conda",
            args: &["clean", "--all", "--yes"],
            risk: Risk::Safe,
            explain: "使っていないパッケージとダウンロードの保存を消す。環境そのものは残る",
            cache_paths: &[],
            probe: &[],
        },
        Tool {
            id: "nuget",
            name: "NuGet のキャッシュ",
            exe: "dotnet",
            args: &["nuget", "locals", "all", "--clear"],
            risk: Risk::Safe,
            explain: "ダウンロード済みのパッケージ。次回のビルドで再ダウンロードされる（遅くなる）",
            cache_paths: &["%USERPROFILE%\\.nuget\\packages"],
            probe: &[],
        },
        Tool {
            id: "go",
            name: "Go のビルドキャッシュ",
            exe: "go",
            args: &["clean", "-cache"],
            risk: Risk::Safe,
            explain: "ビルドの途中結果。次回のビルドが遅くなるだけ",
            cache_paths: &["%LOCALAPPDATA%\\go-build"],
            probe: &[],
        },
        Tool {
            id: "docker-builder",
            name: "Docker のビルドキャッシュ",
            exe: "docker",
            args: &["builder", "prune", "--force"],
            risk: Risk::Review,
            explain: "Docker のビルドの途中結果。次回のビルドが遅くなる。Docker Desktop が起動している必要がある",
            cache_paths: &[],
            probe: DOCKER_PROBE,
        },
        Tool {
            id: "docker-images",
            name: "使っていない Docker イメージ",
            exe: "docker",
            args: &["image", "prune", "--all", "--force"],
            risk: Risk::Review,
            explain: "どのコンテナにも使われていないイメージを全部消す。必要なら再ダウンロードが必要",
            cache_paths: &[],
            probe: DOCKER_PROBE,
        },
    ]
}

/// PATH から実行ファイルを探す（PATHEXT の拡張子を試す）。
pub fn find_on_path(exe: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
        .split(';')
        .filter(|e| !e.is_empty())
        .map(str::to_lowercase)
        .collect();
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let p = dir.join(format!("{exe}{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// 実行の前提を確かめる（`probe` が空なら常に true）。読み取りだけのコマンドを短い時間切れで動かす。
///
/// Docker はエンジンが止まっていると、掃除コマンドが「パイプが見つからない」という
/// 分かりにくいエラーで失敗する。先に確かめて、画面で理由を出せるようにする。
pub fn probe_ok(program: &Path, probe: &[&str], timeout: Duration) -> bool {
    probe.is_empty() || run(program, probe, timeout).success
}

/// 実行結果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolOutput {
    pub success: bool,
    pub code: Option<i32>,
    /// 標準出力と標準エラー（末尾 8KB）
    pub output: String,
    pub timed_out: bool,
}

/// ツールのコマンドを実行する（**外部ツールがキャッシュを消す。テストからは掃除コマンドを呼ばない**）。
pub fn run(program: &Path, args: &[&str], timeout: Duration) -> ToolOutput {
    use std::io::Read;
    let child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            return ToolOutput {
                success: false,
                code: None,
                output: e.to_string(),
                timed_out: false,
            };
        }
    };
    // 出力が詰まらないよう別スレッドで読む
    let mut so = child.stdout.take();
    let mut se = child.stderr.take();
    // 片方のパイプが詰まって子プロセスが止まらないよう、標準出力と標準エラーを別々のスレッドで同時に読む
    let (tx, rx) = std::sync::mpsc::channel();
    let tx2 = tx.clone();
    std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(o) = so.as_mut() {
            let _ = o.read_to_string(&mut s);
        }
        let _ = tx.send((0, s));
    });
    std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(e) = se.as_mut() {
            let _ = e.read_to_string(&mut s);
        }
        let _ = tx2.send((1, s));
    });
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
    // 子プロセスがさらに起動したプロセスが出力を掴んだままのことがあるので、待ちすぎない
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut parts = [String::new(), String::new()];
    let mut got = 0;
    while got < 2 {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match rx.recv_timeout(left) {
            Ok((i, text)) => {
                parts[i] = text;
                got += 1;
            }
            Err(_) => {
                parts[1].push_str("（出力の読み取りを打ち切りました）");
                break;
            }
        }
    }
    let [out, err] = parts;
    let mut output = format!("{out}{err}");
    if output.len() > 8192 {
        let mut cut = output.len() - 8192;
        while !output.is_char_boundary(cut) {
            cut += 1;
        }
        output = output[cut..].to_owned();
    }
    ToolOutput {
        success: code == Some(0),
        code,
        output,
        timed_out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_explanations_and_unique_ids() {
        let c = catalog();
        let mut ids: Vec<_> = c.iter().map(|t| t.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), c.len());
        assert!(c.iter().all(|t| t.explain.chars().count() >= 8));
        assert!(
            c.iter()
                .filter(|t| t.exe == "docker")
                .all(|t| t.risk == Risk::Review),
            "Docker は要確認"
        );
    }

    #[test]
    fn finds_cmd_on_path_and_runs_harmless_command() {
        // cmd.exe は必ずある。掃除コマンドではなく echo だけを実行する
        let cmd = find_on_path("cmd").expect("cmd がある");
        let out = run(&cmd, &["/C", "echo", "sweeper"], Duration::from_secs(10));
        assert!(out.success, "{out:?}");
        assert!(out.output.contains("sweeper"));
        assert!(find_on_path("definitely-not-a-real-tool-xyz").is_none());
    }

    #[test]
    fn large_stderr_does_not_block() {
        // レビュー指摘：標準エラーに大量に書くコマンドでも詰まらない（64KB を超える出力）
        let cmd = find_on_path("cmd").unwrap();
        let script = "for /L %i in (1,1,3000) do @echo error-line-%i-xxxxxxxxxxxxxxxxxxxxxxxx 1>&2";
        let out = run(&cmd, &["/C", script], Duration::from_secs(60));
        assert!(!out.timed_out, "詰まって時間切れになった");
        assert!(out.output.contains("error-line-3000"));
    }

    #[test]
    fn probe_checks_exit_code_and_docker_has_one() {
        let cmd = find_on_path("cmd").unwrap();
        let t = Duration::from_secs(10);
        assert!(probe_ok(&cmd, &[], t), "probe なしは常に可");
        assert!(probe_ok(&cmd, &["/C", "exit", "0"], t));
        assert!(!probe_ok(&cmd, &["/C", "exit", "1"], t));
        let c = catalog();
        assert!(
            c.iter()
                .filter(|t| t.exe == "docker")
                .all(|t| !t.probe.is_empty()),
            "Docker はエンジンの確認が必要"
        );
    }

    #[test]
    fn timeout_is_reported() {
        let cmd = find_on_path("cmd").unwrap();
        let out = run(
            &cmd,
            &["/C", "ping", "-n", "5", "127.0.0.1"],
            Duration::from_millis(300),
        );
        assert!(out.timed_out);
        assert!(!out.success);
    }
}

//! 使い方: `cargo run -p sweeper-fixtures -- <出力先> [--files N] [--seed S] [--no-junction]`
//!
//! 出力先は存在しないか空のフォルダ。既定は tests/fixtures/out（.gitignore 済み）。

use std::path::PathBuf;
use std::process::ExitCode;

use sweeper_fixtures::{Options, generate};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut out: Option<PathBuf> = None;
    let mut opts = Options::default();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--files" => match args.next().and_then(|v| v.parse().ok()) {
                Some(n) => opts.bulk_files = n,
                None => return usage("--files には数値が必要です"),
            },
            "--seed" => match args.next().and_then(|v| v.parse().ok()) {
                Some(n) => opts.seed = n,
                None => return usage("--seed には数値が必要です"),
            },
            "--no-junction" => opts.junction = false,
            "-h" | "--help" => return usage(""),
            other if out.is_none() && !other.starts_with('-') => out = Some(other.into()),
            other => return usage(&format!("不明な引数: {other}")),
        }
    }
    let out = out.unwrap_or_else(|| PathBuf::from("tests/fixtures/out"));
    match generate(&out, &opts) {
        Ok(m) => {
            println!(
                "{}: ファイル {} 件、フォルダ {} 件、合計 {} バイト",
                out.display(),
                m.files,
                m.dirs,
                m.total_bytes
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("エラー: {e}");
            ExitCode::FAILURE
        }
    }
}

fn usage(msg: &str) -> ExitCode {
    if !msg.is_empty() {
        eprintln!("{msg}");
    }
    eprintln!(
        "使い方: sweeper-fixtures <出力先> [--files N] [--seed S] [--no-junction]\n出力先は存在しないか空のフォルダ"
    );
    if msg.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

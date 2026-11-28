//! tracing の初期化。ログはデータ置き場の logs に日ごとに出す（診断ログ書き出しの元になる）。

use std::path::Path;

use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::{EnvFilter, fmt, prelude::*};

/// 戻り値のガードを保持している間だけファイルに書き出される。
/// ログフォルダを作れない場合は標準エラーのみに出す（起動は止めない）。
pub fn init(log_dir: &Path) -> Option<WorkerGuard> {
    let filter = EnvFilter::try_from_env("SWEEPER_LOG").unwrap_or_else(|_| {
        EnvFilter::new(if cfg!(debug_assertions) {
            "info,sweeper=debug"
        } else {
            "info"
        })
    });
    let stderr = fmt::layer().with_writer(std::io::stderr).with_target(false);

    let file = std::fs::create_dir_all(log_dir).ok().map(|()| {
        let appender = tracing_appender::rolling::Builder::new()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix("sweeper")
            .filename_suffix("log")
            .max_log_files(14)
            .build(log_dir);
        appender.ok().map(tracing_appender::non_blocking)
    });

    match file.flatten() {
        Some((writer, guard)) => {
            let _ = tracing_subscriber::registry()
                .with(filter)
                .with(stderr)
                .with(fmt::layer().with_writer(writer).with_ansi(false))
                .try_init();
            Some(guard)
        }
        None => {
            let _ = tracing_subscriber::registry()
                .with(filter)
                .with(stderr)
                .try_init();
            None
        }
    }
}

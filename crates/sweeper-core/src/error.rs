use thiserror::Error;

/// sweeper-core の共通エラー。
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("Win32 API の呼び出しに失敗しました: {0}")]
    Win32(#[from] windows::core::Error),

    #[error("入出力エラー: {0}")]
    Io(#[from] std::io::Error),

    #[error("パスが不正です（{reason}）: {path}")]
    InvalidPath { path: String, reason: &'static str },
}

pub type Result<T, E = CoreError> = std::result::Result<T, E>;

//! command のエラー。画面には文字列として渡る。

use serde::{Serialize, Serializer};

#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    #[error("スキャン {0} が見つかりません（再スキャンしてください）")]
    UnknownScan(u32),
    #[error("項目 {0} が見つかりません")]
    UnknownNode(u32),
    #[error("入力が不正です: {0}")]
    InvalidInput(String),
    #[error("処理に失敗しました: {0}")]
    Internal(String),
}

impl Serialize for CommandError {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

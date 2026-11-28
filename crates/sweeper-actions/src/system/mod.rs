//! システム系の操作（PLAN.md「巨大システムファイル管理」「WSL / Docker 仮想ディスク圧縮」、P6）。
//!
//! すべて公式の手段だけを使う（CLAUDE.md「WinSxS 等のシステムファイルは公式 API 経由でのみ」）：
//! - Windows 標準のディスククリーンアップ（`cleanmgr /sagerun`）
//! - DISM（コンポーネントストア・予約済み記憶域。出力は `/English` で取り、言語に依存しない）
//! - powercfg（休止状態ファイル）
//! - CIM（シャドウコピーの一覧）と vssadmin（削除・上限）
//! - Virtual Disk API（VHDX の圧縮）
//! - SHEmptyRecycleBinW（ごみ箱）
//!
//! どれも管理者が必要。**テストからは状態の問い合わせだけを呼び、変更する操作は呼ばない**（VHDX の圧縮だけは
//! tempdir に作ったテスト用 VHDX に対して、管理者のときだけ試す）。設定を変える操作は変更前の値を返し、
//! 履歴の「元に戻す」で使う。

pub mod cleanmgr;
pub mod cmd;
pub mod dism;
pub mod power;
pub mod recycle;
pub mod shadow;
pub mod vhd;

use serde::{Deserialize, Serialize};

/// 元に戻すための記録（ジャーナルの restore_info に JSON で保存する）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "setting")]
pub enum Undo {
    /// 休止状態の設定
    Hibernate { previous: power::HibernateState },
    /// 予約済み記憶域
    ReservedStorage { previous_enabled: bool },
    /// シャドウコピーの上限（vssadmin に渡す文字列。例 "10%"、"UNBOUNDED"）
    ShadowMaxSize { volume: String, previous: String },
}

/// 元に戻す。
pub fn undo(u: &Undo) -> Result<(), String> {
    match u {
        Undo::Hibernate { previous } => power::set_hibernate(*previous).map(|_| ()),
        Undo::ReservedStorage { previous_enabled } => {
            dism::set_reserved_storage(*previous_enabled).map(|_| ())
        }
        Undo::ShadowMaxSize { volume, previous } => shadow::resize(volume, previous).map(|_| ()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_records_roundtrip_as_json() {
        let u = Undo::Hibernate {
            previous: power::HibernateState::Full,
        };
        let j = serde_json::to_string(&u).unwrap();
        assert!(j.contains("\"setting\":\"hibernate\""), "{j}");
        assert_eq!(serde_json::from_str::<Undo>(&j).unwrap(), u);
        let r = Undo::ShadowMaxSize {
            volume: "C:".into(),
            previous: "10%".into(),
        };
        assert_eq!(
            serde_json::from_str::<Undo>(&serde_json::to_string(&r).unwrap()).unwrap(),
            r
        );
    }
}

//! 復元ポイントの作成（PLAN.md「安全設計 5」）。システム系の操作とアンインストールの前に作る。
//!
//! `SRSetRestorePointW`（sfc.dll）を使う。管理者が必要。システムの保護がオフの PC や、
//! 24 時間以内に作ったばかりの場合は作られないので、結果を画面に出して判断してもらう。

use serde::Serialize;
use windows::Win32::System::Restore::{
    APPLICATION_UNINSTALL, BEGIN_SYSTEM_CHANGE, END_SYSTEM_CHANGE, MODIFY_SETTINGS,
    RESTOREPOINTINFOW, SRSetRestorePointW, STATEMGRSTATUS,
};

/// 何のための復元ポイントか。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PointKind {
    Uninstall,
    SystemChange,
}

/// 作成の結果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum PointResult {
    Created {
        sequence: i64,
    },
    /// システムの保護がオフ（ERROR_SERVICE_DISABLED 1058）
    ProtectionOff,
    /// 失敗（管理者でない、頻度制限など）
    Failed {
        code: u32,
    },
}

/// 復元ポイントを作る（開始の印）。終わったら [`end`] を呼ぶ。
pub fn begin(description: &str, kind: PointKind) -> PointResult {
    // 構造体は 1 バイト境界（packed）なので、説明は別の配列で作ってから丸ごと入れる
    let mut desc = [0u16; 256];
    for (dst, src) in desc.iter_mut().take(255).zip(description.encode_utf16()) {
        *dst = src;
    }
    let info = RESTOREPOINTINFOW {
        dwEventType: BEGIN_SYSTEM_CHANGE,
        dwRestorePtType: match kind {
            PointKind::Uninstall => APPLICATION_UNINSTALL,
            PointKind::SystemChange => MODIFY_SETTINGS,
        },
        llSequenceNumber: 0,
        szDescription: desc,
    };
    let mut status = STATEMGRSTATUS::default();
    // SAFETY: info と status は有効な構造体へのポインタ。説明は NUL 終端（256 要素のうち 255 まで書く）。
    let ok = unsafe { SRSetRestorePointW(&info, &mut status) }.as_bool();
    if ok {
        PointResult::Created {
            sequence: status.llSequenceNumber,
        }
    } else if status.nStatus.0 == 1058 {
        PointResult::ProtectionOff
    } else {
        PointResult::Failed {
            code: status.nStatus.0,
        }
    }
}

/// 変更の終わりの印。
pub fn end(sequence: i64) {
    let info = RESTOREPOINTINFOW {
        dwEventType: END_SYSTEM_CHANGE,
        dwRestorePtType: MODIFY_SETTINGS,
        llSequenceNumber: sequence,
        ..Default::default()
    };
    let mut status = STATEMGRSTATUS::default();
    // SAFETY: 同上。
    let _ = unsafe { SRSetRestorePointW(&info, &mut status) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_admin_cannot_create_and_nothing_panics() {
        if sweeper_core::env::is_elevated().unwrap_or(false) {
            // 管理者（CI）では作成を試みない（実機に復元ポイントを増やさない）。呼び出し可能性だけ確認済み
            return;
        }
        let r = begin("Sweeper テスト", PointKind::SystemChange);
        assert!(
            !matches!(r, PointResult::Created { .. }),
            "非管理者では作れない: {r:?}"
        );
    }
}

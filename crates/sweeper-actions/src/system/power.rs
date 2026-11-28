//! 休止状態ファイル（hiberfil.sys）。powercfg で縮小・無効化し、変更前の状態を返す。

use std::time::Duration;

use serde::{Deserialize, Serialize};
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

use super::cmd::{run, system32};

/// 休止状態の設定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HibernateState {
    Off,
    /// 縮小（高速スタートアップのみ。休止はできない）
    Reduced,
    Full,
}

/// 現在の設定（レジストリから読む。読み取りのみ）。
pub fn hibernate_state() -> HibernateState {
    let k =
        RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Control\Power");
    let Ok(k) = k else {
        return HibernateState::Full;
    };
    let enabled: u32 = k.get_value("HibernateEnabled").unwrap_or(1);
    // HiberFileType: 1 = reduced, 2 = full（値が無い古い環境は full）
    let ty: u32 = k.get_value("HiberFileType").unwrap_or(2);
    from_values(enabled, ty)
}

pub fn from_values(enabled: u32, file_type: u32) -> HibernateState {
    match (enabled, file_type) {
        (0, _) => HibernateState::Off,
        (_, 1) => HibernateState::Reduced,
        _ => HibernateState::Full,
    }
}

/// powercfg に渡す引数（純粋関数）。
pub fn args(s: HibernateState) -> Vec<Vec<&'static str>> {
    match s {
        HibernateState::Off => vec![vec!["/hibernate", "off"]],
        HibernateState::Reduced => vec![vec!["/hibernate", "on"], vec!["/h", "/type", "reduced"]],
        HibernateState::Full => vec![vec!["/hibernate", "on"], vec!["/h", "/type", "full"]],
    }
}

/// 設定を変える（管理者）。戻り値は変更前の状態。
pub fn set_hibernate(s: HibernateState) -> Result<HibernateState, String> {
    let before = hibernate_state();
    for a in args(s) {
        let out = run(&system32("powercfg.exe"), &a, Duration::from_secs(120));
        if !out.ok() {
            return Err(out.error_text());
        }
    }
    Ok(before)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_mapping_and_args() {
        assert_eq!(from_values(0, 2), HibernateState::Off);
        assert_eq!(from_values(1, 1), HibernateState::Reduced);
        assert_eq!(from_values(1, 2), HibernateState::Full);
        assert_eq!(args(HibernateState::Off), vec![vec!["/hibernate", "off"]]);
        assert_eq!(
            args(HibernateState::Reduced)[1],
            vec!["/h", "/type", "reduced"]
        );
        // 実機の状態の読み取り（変更はしない）
        let _ = hibernate_state();
    }
}

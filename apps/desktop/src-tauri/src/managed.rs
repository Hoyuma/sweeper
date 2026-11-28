//! 管理下 PC の検出（PLAN.md「同僚の業務PCについて」）。読み取りのみ。
//!
//! ドメイン参加・Microsoft Entra 参加・MDM（Intune など）登録のどれかなら管理下とみなし、
//! システム系の操作を既定で無効にする（設定で明示的に許可したときだけ有効）。

use windows::Win32::NetworkManagement::NetManagement::{
    NETSETUP_JOIN_STATUS, NetApiBufferFree, NetGetJoinInformation, NetSetupDomainName,
};
use windows::core::{PCWSTR, PWSTR};
use winreg::RegKey;
use winreg::enums::HKEY_LOCAL_MACHINE;

/// 管理下 PC か。
pub fn is_managed() -> bool {
    domain_joined() || entra_joined() || mdm_enrolled()
}

fn domain_joined() -> bool {
    let mut name = PWSTR::null();
    let mut status = NETSETUP_JOIN_STATUS::default();
    // SAFETY: ローカル PC（NULL）の参加状態を問い合わせる。name は成功時に NetApiBufferFree で解放する。
    let r = unsafe { NetGetJoinInformation(PCWSTR::null(), &mut name, &mut status) };
    if !name.is_null() {
        // SAFETY: NetGetJoinInformation が確保したバッファを 1 度だけ解放する。
        let _ = unsafe { NetApiBufferFree(Some(name.0 as *const _)) };
    }
    r == 0 && status == NetSetupDomainName
}

fn entra_joined() -> bool {
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Control\CloudDomainJoin\JoinInfo")
        .is_ok_and(|k| k.enum_keys().next().is_some())
}

fn mdm_enrolled() -> bool {
    let Ok(e) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Enrollments")
    else {
        return false;
    };
    e.enum_keys().flatten().any(|k| {
        e.open_subkey(&k)
            .ok()
            .and_then(|s| s.get_value::<String, _>("ProviderID").ok())
            .is_some_and(|p| !p.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detection_runs_without_error() {
        // 結果は環境次第。問い合わせが失敗せずに返ること
        let _ = (
            domain_joined(),
            entra_joined(),
            mdm_enrolled(),
            is_managed(),
        );
    }
}

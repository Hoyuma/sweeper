//! ACL（セキュリティ記述子）の読み書き。SDDL 文字列でやり取りする。
//!
//! - アプリ自身のデータ置き場を Administrators と SYSTEM だけに絞る（ADR-0002）
//! - 隔離時に元の ACL を記録し、復元時に戻す（PLAN.md「隔離」、P3）

use std::path::Path;

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_FILE_OBJECT,
    SetNamedSecurityInfoW,
};
use windows::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetFileSecurityW, GetSecurityDescriptorDacl,
    OBJECT_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    UNPROTECTED_DACL_SECURITY_INFORMATION,
};
use windows::core::{HSTRING, PWSTR};

use crate::error::Result;

/// Administrators と SYSTEM だけがフルコントロール。親からの継承を切る。
pub const ADMIN_ONLY_SDDL: &str = "D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

/// WebView2 のデータ置き場用：Administrators・SYSTEM・起動したユーザー本人にフルコントロール、
/// Authenticated Users に変更（icacls の `M`）。
///
/// 別アカウントで昇格すると、WebView2 の本体（msedgewebview2.exe）は Administrators・本人・RESTRICTED の
/// どの権限でも読み書きできず「データ ディレクトリを作成できませんでした」で起動しない。
/// 実機で試して通ったのは Authenticated Users を足したときだけだった（ADR-0011 追記 2）。
/// 一般ユーザーもこのフォルダ（画面のキャッシュ）に書けるようになるが、承認のうえで受け入れている。
pub fn webview_sddl(user_sid: &str) -> String {
    format!(
        "D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{user_sid})(A;OICI;{WEBVIEW_AU_RIGHTS};;;AU)"
    )
}

/// icacls の `M`（変更：読み取り・書き込み・実行・削除。アクセス権の変更と所有権の取得は含まない）。
const WEBVIEW_AU_RIGHTS: &str = "0x1301bf";

/// `path` の DACL を SDDL 文字列で取得する。
pub fn get_dacl_sddl(path: &Path) -> Result<String> {
    let wide = HSTRING::from(path.as_os_str());
    let mut needed = 0u32;
    // SAFETY: 1 回目はサイズを問い合わせるだけ（バッファなし）。失敗は想定どおりなので無視する。
    let _ = unsafe { GetFileSecurityW(&wide, DACL_SECURITY_INFORMATION.0, None, 0, &mut needed) };
    if needed == 0 {
        return Err(windows::core::Error::from_thread().into());
    }
    let mut buf = vec![0u8; needed as usize];
    // SAFETY: buf は needed バイトの書き込み可能な領域。
    unsafe {
        GetFileSecurityW(
            &wide,
            DACL_SECURITY_INFORMATION.0,
            Some(PSECURITY_DESCRIPTOR(buf.as_mut_ptr().cast())),
            needed,
            &mut needed,
        )
        .ok()?
    };
    let mut out = PWSTR::null();
    // SAFETY: buf は直前に取得した有効な自己相対形式のセキュリティ記述子。
    // 成功時の out は LocalAlloc されたワイド文字列で、読んだあと LocalFree する。
    unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            PSECURITY_DESCRIPTOR(buf.as_mut_ptr().cast()),
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut out,
            None,
        )?
    };
    // SAFETY: out は NUL 終端の UTF-16。
    let s = unsafe { out.to_string() };
    // SAFETY: Convert… が LocalAlloc したメモリを 1 度だけ解放する。
    unsafe { LocalFree(Some(HLOCAL(out.0.cast()))) };
    Ok(s.map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?)
}

/// `path` の DACL を SDDL 文字列のとおりに設定する。`protected` なら親からの継承を切る。
pub fn set_dacl_sddl(path: &Path, sddl: &str, protected: bool) -> Result<()> {
    let wide_sddl = HSTRING::from(sddl);
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: wide_sddl は NUL 終端の UTF-16。成功時 sd は LocalAlloc され、使い終わったら LocalFree する。
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &wide_sddl,
            SDDL_REVISION_1,
            &mut sd,
            None,
        )?
    };
    let mut present = windows::core::BOOL(0);
    let mut defaulted = windows::core::BOOL(0);
    let mut dacl: *mut ACL = std::ptr::null_mut();
    // SAFETY: sd は直前に作った有効なセキュリティ記述子。dacl は sd の内部を指す（sd より長生きさせない）。
    let got = unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) };
    let flag = if protected {
        PROTECTED_DACL_SECURITY_INFORMATION
    } else {
        UNPROTECTED_DACL_SECURITY_INFORMATION
    };
    let info = OBJECT_SECURITY_INFORMATION(DACL_SECURITY_INFORMATION.0 | flag.0);
    let wide = HSTRING::from(path.as_os_str());
    let result = got.map_err(Into::into).and_then(|()| {
        // SAFETY: wide は NUL 終端のパス。dacl は sd が生きている間有効。所有者・グループは変えない。
        let code = unsafe {
            SetNamedSecurityInfoW(&wide, SE_FILE_OBJECT, info, None, None, Some(dacl), None)
        };
        code.ok().map_err(Into::into)
    });
    // SAFETY: Convert… が LocalAlloc したメモリを 1 度だけ解放する（dacl はこれ以降使わない）。
    unsafe { LocalFree(Some(HLOCAL(sd.0))) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_dacl_on_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        let before = get_dacl_sddl(dir.path()).unwrap();
        assert!(before.starts_with("D:"), "{before}");
        // 全員フルコントロール（後片付けできるように）を保護付きで設定し、読み戻す
        set_dacl_sddl(dir.path(), "D:(A;OICI;FA;;;WD)", true).unwrap();
        let after = get_dacl_sddl(dir.path()).unwrap();
        assert!(after.starts_with("D:P"), "保護フラグが付く: {after}");
        assert!(after.contains(";;;WD)"), "{after}");
        // 元に戻せる
        set_dacl_sddl(dir.path(), &before, false).unwrap();
    }

    #[test]
    fn webview_sddl_grants_the_current_user() {
        let sid = crate::env::current_user_sid().unwrap();
        let dir = tempfile::tempdir().unwrap();
        set_dacl_sddl(dir.path(), &webview_sddl(&sid), true).unwrap();
        let after = get_dacl_sddl(dir.path()).unwrap();
        assert!(after.starts_with("D:P"), "{after}");
        // 本人の SID は、よく知られたアカウント（ローカルの Administrator = LA など）だと
        // 略記に置き換わって読み戻されるので、文字列一致ではなく ACE の数で確かめる
        assert_eq!(after.matches("(A;OICI;FA;;;").count(), 3, "{after}");
        assert!(
            after.contains(";;;SY)") && after.contains(";;;BA)"),
            "{after}"
        );
        // Authenticated Users は変更まで（フルコントロールではない）
        assert!(after.contains("(A;OICI;0x1301bf;;;AU)"), "{after}");
        // 本人がフルコントロールなので、中にファイルを作れる（TempDir の後片付けもできる）
        std::fs::write(dir.path().join("probe"), b"x").unwrap();
    }

    #[test]
    fn invalid_sddl_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(set_dacl_sddl(dir.path(), "not sddl", true).is_err());
        assert!(get_dacl_sddl(&dir.path().join("missing")).is_err());
    }
}

//! 実行環境：管理者権限の判定、既知フォルダ、アプリのデータ置き場。

use std::path::PathBuf;

use serde::Serialize;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{
    FOLDERID_LocalAppData, FOLDERID_ProgramData, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
};
use windows::core::{GUID, PWSTR};

use crate::error::Result;

/// 動作モード（PLAN.md「権限」、ADR-0001）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RunMode {
    /// 管理者として実行中。MFT 直読み・全ユーザー領域が使える。
    Elevated,
    /// 未昇格の縮退モード。通常走査・ユーザー領域のみ。
    Limited,
}

impl RunMode {
    pub fn detect() -> Result<Self> {
        Ok(if is_elevated()? {
            RunMode::Elevated
        } else {
            RunMode::Limited
        })
    }
}

/// 現在のプロセスが昇格済み（管理者トークン）か。
pub fn is_elevated() -> Result<bool> {
    let mut token = HANDLE::default();
    // SAFETY: GetCurrentProcess は擬似ハンドルを返すだけで解放不要。token は有効な出力先。
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)? };
    let token = OwnedHandle(token);

    let mut elevation = TOKEN_ELEVATION::default();
    let mut returned = 0u32;
    // SAFETY: バッファは TOKEN_ELEVATION 1 個分で、サイズを正しく渡している。
    // token は直前に TOKEN_QUERY で開いた有効なハンドル。
    unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some(std::ptr::from_mut(&mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut returned,
        )?
    };
    Ok(elevation.TokenIsElevated != 0)
}

/// このプロセスを動かしているユーザーの SID（`S-1-5-21-…` の文字列）。
///
/// 別アカウントの資格情報で昇格したときは、ログオン中のユーザーではなくそのアカウントになる。
pub fn current_user_sid() -> Result<String> {
    let mut token = HANDLE::default();
    // SAFETY: GetCurrentProcess は擬似ハンドルを返すだけで解放不要。token は有効な出力先。
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)? };
    let token = OwnedHandle(token);

    // TOKEN_USER は可変長（SID が後ろに続く）。まず必要なサイズを聞く（この呼び出しは失敗するのが正常）。
    let mut needed = 0u32;
    // SAFETY: バッファ無し・サイズ 0 で必要サイズだけを受け取る。token は有効なハンドル。
    let _ = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &mut needed) };
    if needed == 0 {
        return Err(std::io::Error::other("TokenUser のサイズを取得できない").into());
    }
    // TOKEN_USER の境界合わせのため u64 単位で確保する
    let mut buf = vec![0u64; (needed as usize).div_ceil(size_of::<u64>())];
    // SAFETY: buf は needed バイト以上あり、8 バイト境界に揃っている。token は有効なハンドル。
    unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )?
    };
    // SAFETY: 直前の GetTokenInformation が buf の先頭に TOKEN_USER を書き込んだ。buf はこの関数の終わりまで生きる。
    let user = unsafe { &*buf.as_ptr().cast::<TOKEN_USER>() };
    let mut text = PWSTR::null();
    // SAFETY: user.User.Sid は buf 内の有効な SID。成功時 text は LocalAlloc され、読み終えたら LocalFree する。
    unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text)? };
    // SAFETY: 成功時の text は NUL 終端の UTF-16 文字列。
    let sid = unsafe { text.to_string() };
    // SAFETY: ConvertSidToStringSidW が LocalAlloc したメモリを 1 度だけ解放する。
    unsafe { LocalFree(Some(HLOCAL(text.0.cast()))) };
    sid.map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e).into())
}

/// ドロップ時に CloseHandle する薄いラッパー。
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: 自分が所有する有効なハンドルを 1 度だけ閉じる。失敗しても回復手段はないので無視。
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

/// 既知フォルダの実パスを取得する（ユーザーが場所を移していても追従する）。
pub fn known_folder(id: &GUID) -> Result<PathBuf> {
    // SAFETY: id は有効な KNOWNFOLDERID への参照。トークン None は現在のユーザー。
    let pwstr = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)? };
    // SAFETY: 成功時の pwstr は NUL 終端の UTF-16 文字列。読み終えたら CoTaskMemFree で解放する。
    let result = unsafe { pwstr.to_string() };
    // SAFETY: SHGetKnownFolderPath が CoTaskMemAlloc で確保したメモリを 1 度だけ解放する。
    unsafe { CoTaskMemFree(Some(pwstr.0 as *const _)) };
    Ok(PathBuf::from(result.map_err(|e| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, e)
    })?))
}

/// アプリのデータ置き場（ジャーナル・インデックス・ログ）。
///
/// - 管理者：`%ProgramData%\Sweeper`（ACL は Administrators と SYSTEM に限定する。ADR-0002）
/// - 縮退モード：`%LOCALAPPDATA%\Sweeper`
pub fn data_dir(mode: RunMode) -> Result<PathBuf> {
    let base = match mode {
        RunMode::Elevated => known_folder(&FOLDERID_ProgramData)?,
        RunMode::Limited => known_folder(&FOLDERID_LocalAppData)?,
    };
    Ok(base.join("Sweeper"))
}

/// 画面（WebView2）のデータ置き場（キャッシュなど）。データ置き場の下に置く（ADR-0011）。
///
/// Tauri の既定は「起動したユーザーの `%LOCALAPPDATA%\<identifier>`」だが、別アカウントの資格情報で
/// 昇格するとそのアカウントのプロファイルに書くことになり、会社 PC などでは作成が禁止されていて起動できない。
pub fn webview_dir(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("WebView")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevation_query_succeeds() {
        // 値は実行環境次第（CI は管理者、手元は非管理者のことが多い）。呼び出しが成功することだけ確認。
        let elevated = is_elevated().expect("トークン問い合わせは成功する");
        let mode = RunMode::detect().unwrap();
        assert_eq!(mode == RunMode::Elevated, elevated);
    }

    #[test]
    fn known_folders_are_absolute_and_exist() {
        for id in [&FOLDERID_LocalAppData, &FOLDERID_ProgramData] {
            let p = known_folder(id).unwrap();
            assert!(p.is_absolute(), "{p:?}");
            assert!(p.is_dir(), "{p:?}");
        }
    }

    #[test]
    fn data_dir_differs_by_mode() {
        let a = data_dir(RunMode::Elevated).unwrap();
        let b = data_dir(RunMode::Limited).unwrap();
        assert_ne!(a, b);
        assert!(a.ends_with("Sweeper") && b.ends_with("Sweeper"));
    }

    #[test]
    fn current_user_sid_is_a_sid_string() {
        let sid = current_user_sid().unwrap();
        assert!(sid.starts_with("S-1-"), "{sid}");
    }

    #[test]
    fn webview_dir_is_inside_data_dir() {
        for mode in [RunMode::Elevated, RunMode::Limited] {
            let d = data_dir(mode).unwrap();
            let w = webview_dir(&d);
            assert!(w.starts_with(&d) && w != d, "{w:?}");
        }
    }
}

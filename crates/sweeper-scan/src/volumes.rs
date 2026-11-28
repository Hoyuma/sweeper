//! ドライブ（ボリューム）の一覧と使用量。

use serde::Serialize;
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};
use windows::core::HSTRING;

/// ドライブの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DriveKind {
    Fixed,
    Removable,
}

/// ドライブ 1 つ分の情報。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeInfo {
    /// `C:\` 形式
    pub root: String,
    pub label: String,
    /// `NTFS` `exFAT` など
    pub file_system: String,
    pub kind: DriveKind,
    pub total: u64,
    pub free: u64,
    /// Windows が入っているドライブか
    pub is_system: bool,
    /// ボリュームのシリアル番号（インデックスの保存名に使う）
    pub serial: u32,
}

impl VolumeInfo {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }

    /// MFT 直読みの対象になりうるか。
    pub fn is_ntfs(&self) -> bool {
        self.file_system.eq_ignore_ascii_case("NTFS")
    }
}

/// 固定ディスクとリムーバブルのドライブを列挙する（ネットワーク・光学ドライブは除く）。
pub fn list_volumes() -> Vec<VolumeInfo> {
    // SAFETY: 引数なし。ビットマスクを返すだけ。
    let mask = unsafe { GetLogicalDrives() };
    let sys = system_drive_letter();
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .filter_map(|i| volume_info((b'A' + i) as char, sys))
        .collect()
}

/// 1 ドライブ分の情報。対象外・読めないドライブは `None`。
pub fn volume_info(letter: char, system_letter: Option<char>) -> Option<VolumeInfo> {
    let root = format!("{letter}:\\");
    let wide = HSTRING::from(&root);
    // SAFETY: wide は NUL 終端の UTF-16 のルートパス。
    let kind = match unsafe { GetDriveTypeW(&wide) } {
        DRIVE_FIXED => DriveKind::Fixed,
        DRIVE_REMOVABLE => DriveKind::Removable,
        _ => return None,
    };
    let mut label = [0u16; 261];
    let mut fs = [0u16; 261];
    let mut serial = 0u32;
    // SAFETY: 出力バッファはそれぞれ要素数付きのスライスで渡す。メディア無しなら失敗する。
    unsafe {
        GetVolumeInformationW(
            &wide,
            Some(&mut label),
            Some(&mut serial),
            None,
            None,
            Some(&mut fs),
        )
        .ok()?
    };
    let (mut free, mut total) = (0u64, 0u64);
    // SAFETY: 出力先は有効な u64。呼び出し元のクォータではなくボリューム全体の空きを取る。
    unsafe { GetDiskFreeSpaceExW(&wide, None, Some(&mut total), Some(&mut free)).ok()? };
    Some(VolumeInfo {
        root,
        label: from_wide(&label),
        file_system: from_wide(&fs),
        kind,
        total,
        free,
        is_system: system_letter.is_some_and(|s| s.eq_ignore_ascii_case(&letter)),
        serial,
    })
}

/// Windows のドライブ文字。
pub fn system_drive_letter() -> Option<char> {
    let mut buf = [0u16; 261];
    // SAFETY: buf は要素数付きのスライス。戻り値は書いた文字数。
    let n = unsafe { GetSystemWindowsDirectoryW(Some(&mut buf)) } as usize;
    let s = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
    s.chars().next().filter(char::is_ascii_alphabetic)
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_drive_is_listed_with_sane_numbers() {
        let sys = system_drive_letter().expect("Windows のドライブ");
        let vols = list_volumes();
        let v = vols
            .iter()
            .find(|v| v.is_system)
            .expect("システムドライブが一覧にある");
        assert!(v.root.starts_with(sys));
        assert!(v.total > 0 && v.free <= v.total);
        assert!(!v.file_system.is_empty());
        assert_eq!(v.used(), v.total - v.free);
    }

    #[test]
    fn missing_drive_letter_is_none() {
        // 使われていないドライブ文字を探して None になることを確認
        // SAFETY: 引数なし。
        let mask = unsafe { GetLogicalDrives() };
        if let Some(i) = (0..26u8).rev().find(|i| mask & (1 << i) == 0) {
            assert!(volume_info((b'A' + i) as char, None).is_none());
        }
    }
}

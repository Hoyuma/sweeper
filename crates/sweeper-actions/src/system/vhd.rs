//! WSL / Docker の仮想ディスク（VHDX）の検出と圧縮（PLAN.md「WSL / Docker 仮想ディスク圧縮」）。
//!
//! 圧縮は Virtual Disk API：読み取り専用・ドライブ文字なしで接続 → `CompactVirtualDisk` → 切り離し。
//! Hyper-V の PowerShell モジュールが無い Windows 11 Home でも動く。実行前に `wsl --shutdown` と
//! Docker Desktop の終了が必要（呼び出し側で確かめる）。

use std::path::Path;

use serde::Serialize;
use sweeper_core::user::{self, UserFolder};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE};
use windows::Win32::Storage::Vhd::{
    ATTACH_VIRTUAL_DISK_FLAG_NO_DRIVE_LETTER, ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY,
    AttachVirtualDisk, COMPACT_VIRTUAL_DISK_FLAG_NONE, CompactVirtualDisk,
    DETACH_VIRTUAL_DISK_FLAG_NONE, DetachVirtualDisk, OPEN_VIRTUAL_DISK_FLAG_NONE,
    OPEN_VIRTUAL_DISK_PARAMETERS, OPEN_VIRTUAL_DISK_VERSION_2, OpenVirtualDisk,
    VIRTUAL_DISK_ACCESS_NONE, VIRTUAL_STORAGE_TYPE, VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
    VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
};
use windows::core::HSTRING;

/// 見つけた仮想ディスク。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VirtualDisk {
    pub path: String,
    /// "wsl:<ディストリ名>" または "docker"
    pub owner: String,
    pub size: u64,
}

/// WSL の各ディストリ（HKCU\...\Lxss の BasePath）と Docker Desktop の VHDX を探す（読み取りのみ）。
///
/// HKCU・`%LOCALAPPDATA%` は対象ユーザー（ログオン中のユーザー。ADR-0012）のものを見る。
pub fn find() -> Vec<VirtualDisk> {
    let mut out = Vec::new();
    let target = user::target();
    if let Ok(lxss) = target
        .hive()
        .and_then(|h| h.open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Lxss"))
    {
        for id in lxss.enum_keys().flatten() {
            let Ok(k) = lxss.open_subkey(&id) else {
                continue;
            };
            let name: String = k
                .get_value("DistributionName")
                .unwrap_or_else(|_| id.clone());
            let Ok(base) = k.get_value::<String, _>("BasePath") else {
                continue;
            };
            let base = base.trim_start_matches(r"\\?\").to_owned();
            push(
                &mut out,
                &Path::new(&base).join("ext4.vhdx"),
                format!("wsl:{name}"),
            );
        }
    }
    if let Some(local) = target.folder(UserFolder::LocalAppData) {
        let docker = local.join("Docker").join("wsl");
        for sub in ["data", "disk", "main", "distro"] {
            if let Ok(rd) = std::fs::read_dir(docker.join(sub)) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.extension()
                        .is_some_and(|x| x.eq_ignore_ascii_case("vhdx"))
                    {
                        push(&mut out, &p, "docker".into());
                    }
                }
            }
        }
    }
    out
}

fn push(out: &mut Vec<VirtualDisk>, p: &Path, owner: String) {
    if let Ok(m) = std::fs::metadata(p)
        && m.is_file()
        && !out
            .iter()
            .any(|d| d.path.eq_ignore_ascii_case(&p.display().to_string()))
    {
        out.push(VirtualDisk {
            path: p.display().to_string(),
            owner,
            size: m.len(),
        });
    }
}

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: OpenVirtualDisk が返した有効なハンドルを 1 度だけ閉じる。
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// VHDX を圧縮する（管理者）。戻り値は（前の大きさ, 後の大きさ）。
pub fn compact(path: &Path) -> Result<(u64, u64), String> {
    if !path
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("vhdx"))
    {
        return Err("VHDX ファイルではありません".into());
    }
    let before = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    let storage = VIRTUAL_STORAGE_TYPE {
        DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
        VendorId: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
    };
    let mut params = OPEN_VIRTUAL_DISK_PARAMETERS {
        Version: OPEN_VIRTUAL_DISK_VERSION_2,
        ..Default::default()
    };
    // 共用体の Version2 を使う（Version に 2 を設定済み）。読み書き可能（ReadOnly = false）で開く
    params.Anonymous.Version2.ReadOnly = false.into();
    let wide = HSTRING::from(path.as_os_str());
    let mut h = HANDLE::default();
    // SAFETY: storage・params・h は有効なポインタ。バージョン 2 ではアクセスマスクに NONE を渡す決まり。
    let r = unsafe {
        OpenVirtualDisk(
            &storage,
            &wide,
            VIRTUAL_DISK_ACCESS_NONE,
            OPEN_VIRTUAL_DISK_FLAG_NONE,
            Some(&params),
            &mut h,
        )
    };
    if r != ERROR_SUCCESS {
        return Err(format!(
            "仮想ディスクを開けません（{}）。使用中なら WSL・Docker を終了してください",
            r.0
        ));
    }
    let h = Owned(h);
    // 読み取り専用で接続すると、ファイルシステムを見て未使用領域を回収できる（ドライブ文字は付けない）
    // SAFETY: h は直前に開いた有効なハンドル。セキュリティ記述子・パラメータ・OVERLAPPED は使わない。
    let attached = unsafe {
        AttachVirtualDisk(
            h.0,
            None,
            ATTACH_VIRTUAL_DISK_FLAG_READ_ONLY | ATTACH_VIRTUAL_DISK_FLAG_NO_DRIVE_LETTER,
            0,
            None,
            None,
        )
    } == ERROR_SUCCESS;
    // SAFETY: 同上。同期で実行する（OVERLAPPED なし）。
    let r = unsafe { CompactVirtualDisk(h.0, COMPACT_VIRTUAL_DISK_FLAG_NONE, None, None) };
    if attached {
        // SAFETY: 接続したものを切り離す。
        let _ = unsafe { DetachVirtualDisk(h.0, DETACH_VIRTUAL_DISK_FLAG_NONE, 0) };
    }
    drop(h);
    if r != ERROR_SUCCESS {
        return Err(format!("圧縮に失敗しました（{}）", r.0));
    }
    let after = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    Ok((before, after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_reads_without_error() {
        let disks = find();
        assert!(
            disks
                .iter()
                .all(|d| d.path.to_lowercase().ends_with(".vhdx"))
        );
    }

    #[test]
    fn rejects_non_vhdx() {
        assert!(compact(Path::new(r"C:\Windows\notepad.exe")).is_err());
    }

    #[test]
    fn compacts_a_test_vhdx_when_elevated() {
        // tempdir に作ったテスト用 VHDX だけを圧縮する（管理者のときだけ。CI で実行される）
        if !sweeper_core::env::is_elevated().unwrap_or(false) {
            return;
        }
        use windows::Win32::Storage::Vhd::{
            CREATE_VIRTUAL_DISK_FLAG_NONE, CREATE_VIRTUAL_DISK_PARAMETERS,
            CREATE_VIRTUAL_DISK_VERSION_2, CreateVirtualDisk,
        };
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("test.vhdx");
        let storage = VIRTUAL_STORAGE_TYPE {
            DeviceId: VIRTUAL_STORAGE_TYPE_DEVICE_VHDX,
            VendorId: VIRTUAL_STORAGE_TYPE_VENDOR_MICROSOFT,
        };
        let mut params = CREATE_VIRTUAL_DISK_PARAMETERS {
            Version: CREATE_VIRTUAL_DISK_VERSION_2,
            ..Default::default()
        };
        // Version 2 の共用体に最大サイズ（64MB、容量可変）を入れる
        params.Anonymous.Version2.MaximumSize = 64 * 1024 * 1024;
        let wide = HSTRING::from(p.as_os_str());
        let mut h = HANDLE::default();
        // SAFETY: 各ポインタは有効。tempdir の中に新しいファイルを作るだけ。
        let r = unsafe {
            CreateVirtualDisk(
                &storage,
                &wide,
                VIRTUAL_DISK_ACCESS_NONE,
                None,
                CREATE_VIRTUAL_DISK_FLAG_NONE,
                0,
                &params,
                None,
                &mut h,
            )
        };
        assert_eq!(r, ERROR_SUCCESS);
        drop(Owned(h));
        let (before, after) = compact(&p).unwrap();
        assert!(after <= before);
    }
}

//! ディレクトリ 1 つ分の一覧を読む（通常走査）。
//!
//! `FindFirstFileExW` ではなく、ディレクトリハンドルに対する
//! `GetFileInformationByHandleEx(FileIdExtdDirectoryInfo)` を使う（ADR-0003）。
//! 1 回の呼び出しで大量のエントリが取れ、**割当サイズ**と**File ID**（ハードリンクの重複排除）も得られる。
//! FAT 系など FileIdExtd に対応しないファイルシステムでは `FileFullDirectoryInfo` に切り替える。
//!
//! ハンドルは `FILE_FLAG_OPEN_REPARSE_POINT` で開くので、リパースポイントを辿ることはない。
//! ファイルの中身は開かない（クラウドのプレースホルダーのダウンロードを起こさない）。

use windows::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, ERROR_NOT_SUPPORTED, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FULL_DIR_INFO,
    FILE_ID_EXTD_DIR_INFO, FILE_INFO_BY_HANDLE_CLASS, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FileFullDirectoryInfo, FileIdExtdDirectoryInfo,
    GetFileInformationByHandleEx, OPEN_EXISTING, SYNCHRONIZE,
};
use windows::core::{HSTRING, PCWSTR};

/// 一覧の 1 エントリ。
#[derive(Debug, Clone)]
pub struct RawEntry {
    pub name: String,
    pub attributes: u32,
    pub reparse_tag: u32,
    pub size: u64,
    pub alloc: u64,
    pub modified: i64,
    /// File ID（取れないファイルシステムでは 0）
    pub file_id: u128,
}

pub const ATTR_DIRECTORY: u32 = 0x10;
pub const ATTR_REPARSE_POINT: u32 = 0x400;
pub const ATTR_OFFLINE: u32 = 0x1000;
pub const ATTR_RECALL_ON_OPEN: u32 = 0x4_0000;
pub const ATTR_RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;

/// リパースタグの「名前の代理（name surrogate）」ビット。ジャンクション・シンボリックリンク等のリンク類
pub const REPARSE_NAME_SURROGATE: u32 = 0x2000_0000;

impl RawEntry {
    pub fn is_dir(&self) -> bool {
        self.attributes & ATTR_DIRECTORY != 0
    }

    /// 別の場所を指すリンク（辿ってはいけない）か。
    ///
    /// 名前の代理ビットが立つタグ（ジャンクション・マウントポイント・シンボリックリンク等）はリンク扱い。
    /// タグが取れなかったリパースポイントも安全側に倒してリンク扱いにする。
    pub fn is_link(&self) -> bool {
        self.attributes & ATTR_REPARSE_POINT != 0
            && (self.reparse_tag == 0 || self.reparse_tag & REPARSE_NAME_SURROGATE != 0)
    }

    /// ローカルに実体がないクラウドファイルか。
    pub fn is_placeholder(&self) -> bool {
        self.attributes & (ATTR_RECALL_ON_DATA_ACCESS | ATTR_OFFLINE) != 0
    }

    /// 開くとクラウドから取得が始まる（中を読んではいけない）ディレクトリか。
    pub fn is_recall_on_open(&self) -> bool {
        self.attributes & (ATTR_RECALL_ON_OPEN | ATTR_OFFLINE) != 0
    }
}

/// 一覧の読み方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListMode {
    /// File ID 付き（NTFS・ReFS）
    IdExtd,
    /// File ID なし（FAT 系など）
    Full,
}

/// ドロップで閉じるハンドル。
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: CreateFileW が返した有効なハンドルを 1 度だけ閉じる。
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// 一覧の読み取りに使うバッファ（スレッドごとに使い回す）。
pub struct Buffer(Vec<u64>);

impl Default for Buffer {
    fn default() -> Self {
        // 64KB。u64 で確保して 8 バイト境界に揃える（構造体のアラインメント要件）
        Self(vec![0u64; 64 * 1024 / 8])
    }
}

/// `verbatim_path`（`\\?\` 形式）のディレクトリの一覧を読む。`.` と `..` は除く。
///
/// `mode` が `IdExtd` で非対応だった場合は `Full` で読み直し、`mode` を書き換える。
pub fn list(
    verbatim_path: &str,
    mode: &mut ListMode,
    buf: &mut Buffer,
) -> windows::core::Result<Vec<RawEntry>> {
    let wide = HSTRING::from(verbatim_path);
    // SAFETY: wide は NUL 終端の UTF-16。ディレクトリを開くので BACKUP_SEMANTICS、
    // リンクを辿らないよう OPEN_REPARSE_POINT を指定。読み取り（一覧）権限のみ要求する。
    let h = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (FILE_LIST_DIRECTORY | SYNCHRONIZE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )?
    };
    let h = Handle(h);

    let mut out = Vec::new();
    loop {
        let class: FILE_INFO_BY_HANDLE_CLASS = match mode {
            ListMode::IdExtd => FileIdExtdDirectoryInfo,
            ListMode::Full => FileFullDirectoryInfo,
        };
        let bytes = buf.0.len() * 8;
        // SAFETY: buf は bytes バイトの書き込み可能な領域で、8 バイト境界に揃っている。
        // h は FILE_LIST_DIRECTORY で開いた有効なディレクトリハンドル。
        let r = unsafe {
            GetFileInformationByHandleEx(h.0, class, buf.0.as_mut_ptr().cast(), bytes as u32)
        };
        if let Err(e) = r {
            let code = e.code();
            if code == ERROR_NO_MORE_FILES.to_hresult() {
                break;
            }
            if *mode == ListMode::IdExtd
                && out.is_empty()
                && (code == ERROR_INVALID_PARAMETER.to_hresult()
                    || code == ERROR_NOT_SUPPORTED.to_hresult())
            {
                *mode = ListMode::Full;
                continue;
            }
            return Err(e);
        }
        parse(buf, bytes, *mode, &mut out);
    }
    Ok(out)
}

/// バッファ内の可変長レコード列を読む。
fn parse(buf: &Buffer, bytes: usize, mode: ListMode, out: &mut Vec<RawEntry>) {
    let base = buf.0.as_ptr().cast::<u8>();
    let mut off = 0usize;
    loop {
        let entry = match mode {
            ListMode::IdExtd => {
                // SAFETY: off は API が書いた NextEntryOffset の累積で、バッファ内のレコード先頭を指す。
                // レコードは 8 バイト境界に揃っている（API の保証）。
                let rec = unsafe { &*base.add(off).cast::<FILE_ID_EXTD_DIR_INFO>() };
                let name = name_of(rec.FileName.as_ptr(), rec.FileNameLength, base, off, bytes);
                let next = rec.NextEntryOffset;
                (
                    name.map(|name| RawEntry {
                        name,
                        attributes: rec.FileAttributes,
                        reparse_tag: rec.ReparsePointTag,
                        size: rec.EndOfFile.max(0) as u64,
                        alloc: rec.AllocationSize.max(0) as u64,
                        modified: rec.LastWriteTime,
                        file_id: u128::from_le_bytes(rec.FileId.Identifier),
                    }),
                    next,
                )
            }
            ListMode::Full => {
                // SAFETY: 同上（FILE_FULL_DIR_INFO のレコード列）。
                let rec = unsafe { &*base.add(off).cast::<FILE_FULL_DIR_INFO>() };
                let name = name_of(rec.FileName.as_ptr(), rec.FileNameLength, base, off, bytes);
                let next = rec.NextEntryOffset;
                // リパースポイントのとき EaSize にタグが入る（FILE_FULL_DIR_INFO の仕様）
                let tag = if rec.FileAttributes & ATTR_REPARSE_POINT != 0 {
                    rec.EaSize
                } else {
                    0
                };
                (
                    name.map(|name| RawEntry {
                        name,
                        attributes: rec.FileAttributes,
                        reparse_tag: tag,
                        size: rec.EndOfFile.max(0) as u64,
                        alloc: rec.AllocationSize.max(0) as u64,
                        modified: rec.LastWriteTime,
                        file_id: 0,
                    }),
                    next,
                )
            }
        };
        if let (Some(e), _) = &entry
            && e.name != "."
            && e.name != ".."
        {
            out.push(e.clone());
        }
        if entry.1 == 0 {
            break;
        }
        off += entry.1 as usize;
        if off >= bytes {
            break;
        }
    }
}

/// レコード内の名前（UTF-16、バイト長指定）を取り出す。バッファ外を指すなら `None`。
fn name_of(
    ptr: *const u16,
    len_bytes: u32,
    base: *const u8,
    off: usize,
    bytes: usize,
) -> Option<String> {
    let start = ptr as usize - base as usize;
    let end = start.checked_add(len_bytes as usize)?;
    if start < off || end > bytes {
        return None;
    }
    // SAFETY: [start, end) はバッファ内（直前で確認）。UTF-16 は 2 バイト境界に揃っている。
    let s = unsafe { std::slice::from_raw_parts(ptr, len_bytes as usize / 2) };
    Some(String::from_utf16_lossy(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn verbatim(p: &std::path::Path) -> String {
        sweeper_core::NormalizedPath::new(p.to_str().unwrap())
            .unwrap()
            .to_verbatim()
    }

    #[test]
    fn lists_files_and_dirs_with_sizes() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), vec![0u8; 5000]).unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("日本語.bin"), b"x").unwrap();

        for start in [ListMode::IdExtd, ListMode::Full] {
            let mut mode = start;
            let mut buf = Buffer::default();
            let mut v = list(&verbatim(dir.path()), &mut mode, &mut buf).unwrap();
            v.sort_by(|a, b| a.name.cmp(&b.name));
            let names: Vec<_> = v.iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, ["a.txt", "sub", "日本語.bin"]);
            assert_eq!(v[0].size, 5000);
            assert!(
                v[0].alloc >= 5000 || v[0].alloc == 0,
                "割当は 0（MFT 内常駐）か切り上げ"
            );
            assert!(v[1].is_dir());
            assert!(v[0].modified > 0);
            if mode == ListMode::IdExtd {
                assert_ne!(v[0].file_id, 0);
            }
        }
    }

    #[test]
    fn hardlinks_share_file_id() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("one"), b"hello").unwrap();
        fs::hard_link(dir.path().join("one"), dir.path().join("two")).unwrap();
        let mut mode = ListMode::IdExtd;
        let v = list(&verbatim(dir.path()), &mut mode, &mut Buffer::default()).unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].file_id, v[1].file_id);
    }

    #[test]
    fn many_entries_span_multiple_buffers() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..3000 {
            fs::write(
                dir.path()
                    .join(format!("file-with-a-longish-name-{i:05}.dat")),
                b"",
            )
            .unwrap();
        }
        let mut mode = ListMode::IdExtd;
        let v = list(&verbatim(dir.path()), &mut mode, &mut Buffer::default()).unwrap();
        assert_eq!(v.len(), 3000);
    }

    #[test]
    fn missing_directory_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut mode = ListMode::IdExtd;
        assert!(
            list(
                &verbatim(&dir.path().join("nope")),
                &mut mode,
                &mut Buffer::default()
            )
            .is_err()
        );
    }

    #[test]
    fn link_classification() {
        let mut e = RawEntry {
            name: "x".into(),
            attributes: ATTR_DIRECTORY | ATTR_REPARSE_POINT,
            reparse_tag: 0xA000_0003, // IO_REPARSE_TAG_MOUNT_POINT（ジャンクション）
            size: 0,
            alloc: 0,
            modified: 0,
            file_id: 0,
        };
        assert!(e.is_link());
        e.reparse_tag = 0xA000_000C; // シンボリックリンク
        assert!(e.is_link());
        e.reparse_tag = 0x9000_601A; // クラウドファイル（名前の代理ではない）
        assert!(!e.is_link());
        e.reparse_tag = 0; // タグ不明は安全側でリンク扱い
        assert!(e.is_link());
    }
}

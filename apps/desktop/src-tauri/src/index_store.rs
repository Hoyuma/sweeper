//! インデックスの保存先と読み書き（`<データ置き場>\index\<シリアル>.bin`）。
//!
//! 管理者時のデータ置き場は全ユーザーのファイル名を含むので、ACL を Administrators と SYSTEM に
//! 限定する（ADR-0002）。壊れた・古い形式のファイルは読まずに無視し、フルスキャンさせる。

use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sweeper_core::env::RunMode;
use sweeper_index::{Index, IndexMeta};

pub fn index_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("index")
}

pub fn index_path(data_dir: &Path, serial: u32) -> PathBuf {
    index_dir(data_dir).join(format!("{serial:08x}.bin"))
}

/// データ置き場を用意する。管理者なら ACL を絞る（失敗しても続ける）。
pub fn prepare_data_dir(data_dir: &Path, mode: RunMode) {
    if std::fs::create_dir_all(index_dir(data_dir)).is_err() {
        return;
    }
    if mode == RunMode::Elevated
        && let Err(e) =
            sweeper_core::acl::set_dacl_sddl(data_dir, sweeper_core::acl::ADMIN_ONLY_SDDL, true)
    {
        tracing::warn!(error = %e, "データ置き場の ACL を絞れなかった");
    }
}

/// WebView2 のデータ置き場を用意する。管理者なら、データ置き場から継承する
/// Administrators・SYSTEM のみの ACL に、起動したユーザー本人と Authenticated Users（変更）を足す
/// （失敗しても続ける。ADR-0011 追記 2）。
///
/// 毎回の起動で付け直すので、別の管理者アカウントで昇格したときも、そのアカウントが使える。
pub fn prepare_webview_dir(webview_dir: &Path, mode: RunMode) {
    if mode != RunMode::Elevated || std::fs::create_dir_all(webview_dir).is_err() {
        return;
    }
    let result = sweeper_core::env::current_user_sid().and_then(|sid| {
        sweeper_core::acl::set_dacl_sddl(webview_dir, &sweeper_core::acl::webview_sddl(&sid), true)
    });
    if let Err(e) = result {
        tracing::warn!(error = %e, "WebView2 のデータ置き場の ACL を設定できなかった");
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub fn save(data_dir: &Path, index: &Index, meta: &IndexMeta) -> std::io::Result<()> {
    std::fs::create_dir_all(index_dir(data_dir))?;
    let path = index_path(data_dir, meta.volume_serial);
    let mut w = BufWriter::new(File::create(&path)?);
    index
        .save(&mut w, meta)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    std::io::Write::flush(&mut w)
}

pub fn load(data_dir: &Path, serial: u32) -> Option<(Index, IndexMeta)> {
    let path = index_path(data_dir, serial);
    let f = File::open(&path).ok()?;
    match Index::load(&mut BufReader::new(f)) {
        Ok((ix, meta)) if meta.volume_serial == serial => Some((ix, meta)),
        Ok(_) => None,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "保存したインデックスを読めない");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sweeper_core::NormalizedPath;
    use sweeper_index::{Entry, ROOT, flags};

    #[test]
    fn save_and_load_by_serial() {
        let dir = tempfile::tempdir().unwrap();
        prepare_data_dir(dir.path(), RunMode::Limited);
        let mut ix = Index::new(NormalizedPath::new(r"E:\").unwrap());
        ix.add(
            ROOT,
            &Entry {
                name: "a",
                flags: flags::DIR,
                size: 0,
                alloc: 0,
                modified: 0,
                frn: 1,
            },
        );
        let meta = IndexMeta {
            volume_serial: 0x1234,
            journal_id: 9,
            next_usn: 10,
            saved_at: now_ms(),
        };
        save(dir.path(), &ix, &meta).unwrap();
        let (back, m) = load(dir.path(), 0x1234).unwrap();
        assert_eq!(m, meta);
        assert_eq!(back.totals(), ix.totals());
        assert!(load(dir.path(), 0x9999).is_none());
        std::fs::write(index_path(dir.path(), 0x5555), b"garbage").unwrap();
        assert!(load(dir.path(), 0x5555).is_none());
    }
}

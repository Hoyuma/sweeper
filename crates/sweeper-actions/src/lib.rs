//! 実行エンジン（PLAN.md「安全設計 3〜5」）。ファイルを消す・動かすコードはこのクレートにだけある。
//!
//! 公開 API は [`GuardedPath`]（保護ガードを通過した証拠）か、隔離の記録しか受け取らない。
//! 計画の実行（[`executor`]）は 1 件ごとに次を行う：
//! 1. 終了が必要なアプリが起動していないか確かめる
//! 2. ジャーナルに `pending` で記録する（電源断から復帰できるように）
//! 3. ガードをもう一度通し、File ID・サイズ・更新日時が計画時と同じか確かめる（変わっていたら飛ばす）
//! 4. 即削除・中身の削除・隔離のいずれかを行い、結果をジャーナルに書く

pub mod executor;
mod fsops;
pub mod processes;
pub mod quarantine;
pub mod restore_point;
pub mod system;

use serde::Serialize;
use sweeper_guard::{FileIdentity, Guard, GuardedPath};

pub use fsops::{DeleteReport, SkipReason};
pub use quarantine::{Location, QuarantineError, QuarantineStore, RestoreInfo};

/// 計画時から変わっていないか（PLAN.md「実行直前に 1 件ずつ再検証」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Changed {
    /// 別のファイルに置き換わった（File ID が違う）
    Replaced,
    /// サイズか更新日時が変わった（ファイルのみ）
    Modified,
    /// ファイルとフォルダが入れ替わった
    KindChanged,
}

/// 計画時の同一性と、実行直前の同一性を比べる。フォルダは中身が変わるのが普通なので File ID だけ見る。
pub fn verify_identity(expected: &FileIdentity, actual: &FileIdentity) -> Result<(), Changed> {
    const DIR: u32 = 0x10;
    if (expected.attributes & DIR) != (actual.attributes & DIR) {
        return Err(Changed::KindChanged);
    }
    if expected.volume_serial != actual.volume_serial || expected.file_id != actual.file_id {
        return Err(Changed::Replaced);
    }
    if actual.attributes & DIR == 0
        && (expected.size != actual.size || expected.modified != actual.modified)
    {
        return Err(Changed::Modified);
    }
    Ok(())
}

/// それ自体を消す（フォルダなら中身ごと、リンクならリンクだけ）。配下にも 1 件ずつ `guard` を当てる。
pub fn delete(g: &GuardedPath, guard: &Guard) -> DeleteReport {
    fsops::delete_entry(
        std::path::Path::new(g.path().as_str()),
        g.is_dir(),
        g.is_link(),
        Some(guard),
    )
}

/// フォルダの中身だけを消す。`cutoff`（FILETIME）より新しいファイルは残す。リンクのフォルダには使えない。
pub fn delete_contents(g: &GuardedPath, cutoff: Option<i64>, guard: &Guard) -> DeleteReport {
    if !g.is_dir() || g.is_link() {
        return DeleteReport::default();
    }
    fsops::delete_contents(std::path::Path::new(g.path().as_str()), cutoff, Some(guard))
}

/// 再起動時に削除する（`MOVEFILE_DELAY_UNTIL_REBOOT`。管理者のみ。キャッシュ系に限って使う）。
#[allow(clippy::disallowed_methods)] // GuardedPath を受け取る関数の中だけ
pub fn delete_on_reboot(g: &GuardedPath) -> windows::core::Result<()> {
    use windows::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
    use windows::core::{HSTRING, PCWSTR};
    let wide = HSTRING::from(g.path().to_verbatim());
    // SAFETY: wide は NUL 終端のパス。移動先 NULL ＋ DELAY_UNTIL_REBOOT は「再起動時に削除」の登録で、今は何も消えない。
    unsafe { MoveFileExW(&wide, PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT) }
}

/// u128 の File ID を 16 進文字列に（ジャーナル用）。
pub fn file_id_hex(id: u128) -> String {
    format!("{id:032x}")
}

#[cfg(test)]
mod tests;

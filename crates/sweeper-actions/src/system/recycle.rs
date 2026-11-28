//! ごみ箱を空にする（SHEmptyRecycleBinW）。元に戻せないので、画面で必ず確認してから呼ぶ。

use windows::Win32::UI::Shell::{
    SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND, SHEmptyRecycleBinW,
};
use windows::core::PCWSTR;

/// すべてのドライブのごみ箱を空にする。
pub fn empty_all() -> Result<(), String> {
    // SAFETY: ウィンドウなし・全ドライブ（パス NULL）。確認は画面側で済ませているので標準の確認は出さない。
    unsafe {
        SHEmptyRecycleBinW(
            None,
            PCWSTR::null(),
            SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND,
        )
    }
    .map_err(|e| e.message())
}

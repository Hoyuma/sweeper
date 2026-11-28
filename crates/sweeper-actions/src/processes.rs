//! 起動中のプロセスの一覧（「終了が必要なアプリ」の確認用）。読み取りのみ。

use std::collections::HashSet;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

/// 起動中のプロセスの実行ファイル名（小文字）。
pub fn running_process_names() -> HashSet<String> {
    let mut out = HashSet::new();
    // SAFETY: プロセス一覧のスナップショットを取るだけ。失敗時は空を返す。
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return out;
    };
    let mut e = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: snap は有効なスナップショット、e は dwSize を設定した構造体。
    let mut ok = unsafe { Process32FirstW(snap, &mut e) }.is_ok();
    while ok {
        let len = e
            .szExeFile
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(e.szExeFile.len());
        out.insert(String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase());
        // SAFETY: 同上。
        ok = unsafe { Process32NextW(snap, &mut e) }.is_ok();
    }
    // SAFETY: 自分が作ったスナップショットを 1 度だけ閉じる。
    let _ = unsafe { CloseHandle(snap) };
    out
}

/// `required` のうち起動中のもの。
pub fn running_among(required: &[String], running: &HashSet<String>) -> Vec<String> {
    required
        .iter()
        .filter(|r| running.contains(&r.to_lowercase()))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_test_process_is_listed() {
        let names = running_process_names();
        let me = std::env::current_exe().unwrap();
        let me = me.file_name().unwrap().to_string_lossy().to_lowercase();
        assert!(names.contains(&me), "{me} が一覧に無い");
        assert_eq!(
            running_among(&[me.to_uppercase(), "nope.exe".into()], &names),
            vec![me.to_uppercase()]
        );
    }
}

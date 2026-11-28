//! Windows 標準のディスククリーンアップ（`VolumeCaches` に登録されたハンドラ）を `cleanmgr /sagerun:N` で実行する。
//!
//! 選んだハンドラのキーに `StateFlagsNNNN = 2` を書き、`cleanmgr.exe /sagerun:NNNN` を起動する
//! （Windows が用意している自動実行の方法）。終わったら書いた値を消して元に戻す。

use std::time::Duration;

use winreg::RegKey;
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE};

use super::cmd::{CmdOutput, run, system32};

pub const VOLUME_CACHES: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\VolumeCaches";
/// このアプリが使う sageset の番号（他の自動実行と重ならない値）
pub const SAGE_SLOT: u32 = 6577;

/// 登録されているハンドラの名前一覧（読み取りのみ）。
pub fn handlers() -> Vec<String> {
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(VOLUME_CACHES, KEY_READ)
        .map(|k| k.enum_keys().flatten().collect())
        .unwrap_or_default()
}

/// ハンドラ名として受け付けるか（登録済みで、パス区切りを含まない）。
pub fn is_known(name: &str, known: &[String]) -> bool {
    !name.contains(['\\', '/']) && known.iter().any(|k| k.eq_ignore_ascii_case(name))
}

fn flag_name() -> String {
    format!("StateFlags{SAGE_SLOT:04}")
}

/// 指定したハンドラだけを実行する（管理者のみ）。
pub fn run_handlers(names: &[String]) -> Result<CmdOutput, String> {
    let known = handlers();
    if names.is_empty() || !names.iter().all(|n| is_known(n, &known)) {
        return Err("未登録のハンドラが含まれています".into());
    }
    let root = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(VOLUME_CACHES, KEY_READ)
        .map_err(|e| e.to_string())?;
    let flag = flag_name();
    // 前回の取り残しを消してから、選んだものにだけ印を付ける
    for k in &known {
        if let Ok(sub) = root.open_subkey_with_flags(k, KEY_SET_VALUE) {
            let _ = sub.delete_value(&flag);
        }
    }
    for n in names {
        let sub = root
            .open_subkey_with_flags(n, KEY_SET_VALUE)
            .map_err(|e| format!("{n}: {e}"))?;
        sub.set_value(&flag, &2u32)
            .map_err(|e| format!("{n}: {e}"))?;
    }
    let out = run(
        &system32("cleanmgr.exe"),
        &[&format!("/sagerun:{SAGE_SLOT}")],
        Duration::from_secs(3 * 3600),
    );
    for n in names {
        if let Ok(sub) = root.open_subkey_with_flags(n, KEY_SET_VALUE) {
            let _ = sub.delete_value(&flag);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_handlers_and_validates_names() {
        let h = handlers();
        // 標準ハンドラ「Temporary Files」はどの Windows にもある
        assert!(
            h.iter().any(|n| n.eq_ignore_ascii_case("Temporary Files")),
            "{h:?}"
        );
        assert!(is_known("temporary files", &h));
        assert!(!is_known(r"..\Run", &h));
        assert!(!is_known("Not A Handler", &h));
        assert_eq!(flag_name(), "StateFlags6577");
        assert!(run_handlers(&["Not A Handler".into()]).is_err());
    }
}

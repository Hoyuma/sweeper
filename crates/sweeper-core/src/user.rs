//! 対象ユーザー（ADR-0012）。
//!
//! 別の管理用アカウントの資格情報で昇格すると、プロセスはそのアカウントとして動く。
//! ユーザーごとの場所（既知フォルダ・`%LOCALAPPDATA%`・HKCU）は、プロセスのユーザーではなく
//! **このセッションに対話ログオンしているユーザー**（対象ユーザー）で解決する。
//!
//! - 対象＝プロセスのユーザー：従来どおり Shell の API・HKCU・プロセスの環境変数を使う
//! - 対象≠プロセスのユーザー：`ProfileList`・`HKEY_USERS\<SID>` から読む（相手のトークンは取れないので）

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Serialize;
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{LookupAccountNameW, PSID, SID_NAME_USE};
use windows::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTS_INFO_CLASS, WTSDomainName, WTSFreeMemory,
    WTSQuerySessionInformationW, WTSUserName,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_LocalAppData,
    FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_RoamingAppData, FOLDERID_Videos,
};
use windows::core::{GUID, HSTRING, PWSTR};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS, KEY_READ};

use crate::env::{current_user_sid, known_folder};

/// ユーザーごとのフォルダ。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UserFolder {
    Profile,
    Desktop,
    Documents,
    Pictures,
    Videos,
    Music,
    Downloads,
    LocalAppData,
    RoamingAppData,
}

impl UserFolder {
    pub const ALL: [UserFolder; 9] = [
        UserFolder::Profile,
        UserFolder::Desktop,
        UserFolder::Documents,
        UserFolder::Pictures,
        UserFolder::Videos,
        UserFolder::Music,
        UserFolder::Downloads,
        UserFolder::LocalAppData,
        UserFolder::RoamingAppData,
    ];

    fn known_folder_id(self) -> &'static GUID {
        match self {
            UserFolder::Profile => &FOLDERID_Profile,
            UserFolder::Desktop => &FOLDERID_Desktop,
            UserFolder::Documents => &FOLDERID_Documents,
            UserFolder::Pictures => &FOLDERID_Pictures,
            UserFolder::Videos => &FOLDERID_Videos,
            UserFolder::Music => &FOLDERID_Music,
            UserFolder::Downloads => &FOLDERID_Downloads,
            UserFolder::LocalAppData => &FOLDERID_LocalAppData,
            UserFolder::RoamingAppData => &FOLDERID_RoamingAppData,
        }
    }

    /// `Explorer\User Shell Folders` の値の名前と、プロファイルからの既定の相対パス。
    fn shell_folder(self) -> Option<(&'static str, &'static str)> {
        Some(match self {
            UserFolder::Profile => return None,
            UserFolder::Desktop => ("Desktop", "Desktop"),
            UserFolder::Documents => ("Personal", "Documents"),
            UserFolder::Pictures => ("My Pictures", "Pictures"),
            UserFolder::Videos => ("My Video", "Videos"),
            UserFolder::Music => ("My Music", "Music"),
            UserFolder::Downloads => ("{374DE290-123F-4565-9164-39C4925E467B}", "Downloads"),
            UserFolder::LocalAppData => ("Local AppData", r"AppData\Local"),
            UserFolder::RoamingAppData => ("AppData", r"AppData\Roaming"),
        })
    }
}

/// 画面に出す、対象ユーザーの要約。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserSummary {
    /// 対象ユーザー（`DOMAIN\name`）
    pub name: String,
    /// プロセスのユーザー（`DOMAIN\name`）
    pub process_name: String,
    /// 別アカウントで昇格している（対象≠プロセスのユーザー）
    pub other_account: bool,
}

/// 1 人分のユーザーの場所。
#[derive(Debug, Clone)]
pub struct UserContext {
    pub sid: String,
    /// `DOMAIN\name`
    pub name: String,
    pub is_process_user: bool,
    folders: HashMap<UserFolder, PathBuf>,
    /// 環境変数（名前は大文字）
    vars: HashMap<String, String>,
}

static PROCESS: OnceLock<UserContext> = OnceLock::new();
static TARGET: OnceLock<UserContext> = OnceLock::new();

/// プロセスのユーザー。
pub fn process() -> &'static UserContext {
    PROCESS.get_or_init(UserContext::for_process)
}

/// 対象ユーザー（ログオン中のユーザー。分からなければプロセスのユーザー）。
pub fn target() -> &'static UserContext {
    TARGET.get_or_init(|| {
        let p = process();
        match session_user() {
            Some((name, sid)) if !sid.eq_ignore_ascii_case(&p.sid) => {
                match UserContext::for_other(&name, &sid) {
                    Some(u) => u,
                    None => p.clone(),
                }
            }
            _ => p.clone(),
        }
    })
}

/// 保護に使うユーザー（対象とプロセスのユーザー。同じなら 1 人）。誤判定しても守る側に倒すため両方使う。
pub fn for_protection() -> Vec<&'static UserContext> {
    let t = target();
    if t.is_process_user {
        vec![t]
    } else {
        vec![t, process()]
    }
}

/// 画面用の要約。
pub fn summary() -> UserSummary {
    let t = target();
    UserSummary {
        name: t.name.clone(),
        process_name: process().name.clone(),
        other_account: !t.is_process_user,
    }
}

impl UserContext {
    fn for_process() -> Self {
        let vars: HashMap<String, String> = std::env::vars()
            .map(|(k, v)| (k.to_uppercase(), v))
            .collect();
        let name = match (vars.get("USERDOMAIN"), vars.get("USERNAME")) {
            (Some(d), Some(n)) => format!(r"{d}\{n}"),
            (None, Some(n)) => n.clone(),
            _ => String::new(),
        };
        let folders = UserFolder::ALL
            .into_iter()
            .filter_map(|f| Some((f, known_folder(f.known_folder_id()).ok()?)))
            .collect();
        Self {
            sid: current_user_sid().unwrap_or_default(),
            name,
            is_process_user: true,
            folders,
            vars,
        }
    }

    /// 別ユーザー：プロファイルとレジストリ（HKU\<SID>）から組み立てる。プロファイルが無ければ None。
    fn for_other(name: &str, sid: &str) -> Option<Self> {
        let profile: String = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey(format!(
                r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{sid}"
            ))
            .ok()?
            .get_value("ProfileImagePath")
            .ok()?;
        let hive = RegKey::predef(HKEY_USERS).open_subkey(sid).ok()?;
        let volatile = read_values(&hive, "Volatile Environment");
        let environment = read_values(&hive, "Environment");
        let process_env: HashMap<String, String> = std::env::vars().collect();
        let profile = expand(&profile, &upper(&process_env)).unwrap_or(profile);
        let vars = build_vars(&process_env, &volatile, &environment, Path::new(&profile));
        let shell = read_values(
            &hive,
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders",
        );
        let folders = resolve_folders(&shell, &vars, Path::new(&profile));
        Some(Self {
            sid: sid.to_owned(),
            name: name.to_owned(),
            is_process_user: false,
            folders,
            vars,
        })
    }

    /// ユーザーのフォルダ。
    pub fn folder(&self, f: UserFolder) -> Option<&Path> {
        self.folders.get(&f).map(PathBuf::as_path)
    }

    /// 環境変数（名前は大文字）。`%LOCALAPPDATA%` などの展開に使う。
    pub fn vars(&self) -> &HashMap<String, String> {
        &self.vars
    }

    /// このユーザーのレジストリ（HKCU 相当）。読み取り用。
    pub fn hive(&self) -> std::io::Result<RegKey> {
        if self.is_process_user {
            Ok(RegKey::predef(HKEY_CURRENT_USER))
        } else {
            RegKey::predef(HKEY_USERS).open_subkey_with_flags(&self.sid, KEY_READ)
        }
    }

    /// このユーザーのレジストリ（HKCU 相当）の `path` を、指定の権限で開く。
    pub fn open_subkey(&self, path: &str, flags: u32) -> std::io::Result<RegKey> {
        if self.is_process_user {
            RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(path, flags)
        } else {
            RegKey::predef(HKEY_USERS)
                .open_subkey_with_flags(format!(r"{}\{path}", self.sid), flags)
        }
    }

    /// テスト用：任意の値で作る。
    pub fn for_test(
        name: &str,
        is_process_user: bool,
        folders: HashMap<UserFolder, PathBuf>,
        vars: HashMap<String, String>,
    ) -> Self {
        Self {
            sid: String::new(),
            name: name.to_owned(),
            is_process_user,
            folders,
            vars,
        }
    }
}

fn upper(m: &HashMap<String, String>) -> HashMap<String, String> {
    m.iter()
        .map(|(k, v)| (k.to_uppercase(), v.clone()))
        .collect()
}

fn read_values(hive: &RegKey, path: &str) -> HashMap<String, String> {
    let Ok(k) = hive.open_subkey(path) else {
        return HashMap::new();
    };
    k.enum_values()
        .flatten()
        .filter_map(|(name, _)| Some((name.clone(), k.get_value::<String, _>(&name).ok()?)))
        .collect()
}

/// `%NAME%` を `vars`（名前は大文字）で置き換える。未定義の変数があれば None。
pub fn expand(s: &str, vars: &HashMap<String, String>) -> Option<String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let end = after.find('%')?;
        out.push_str(vars.get(&after[..end].to_uppercase())?);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// 別ユーザーの環境変数を組み立てる。プロセスの環境を元に、
/// `Volatile Environment`（USERPROFILE・APPDATA・LOCALAPPDATA など）と `Environment`（TEMP など）で上書きする。
/// PATH はユーザー分だけが入っているので上書きしない。
pub fn build_vars(
    process_env: &HashMap<String, String>,
    volatile: &HashMap<String, String>,
    environment: &HashMap<String, String>,
    profile: &Path,
) -> HashMap<String, String> {
    let mut vars = upper(process_env);
    let p = profile.display().to_string();
    // Volatile Environment が無くても、プロファイル依存の変数は必ず対象ユーザーにする
    for (k, v) in [
        ("USERPROFILE", p.clone()),
        ("APPDATA", format!(r"{p}\AppData\Roaming")),
        ("LOCALAPPDATA", format!(r"{p}\AppData\Local")),
        ("TEMP", format!(r"{p}\AppData\Local\Temp")),
        ("TMP", format!(r"{p}\AppData\Local\Temp")),
    ] {
        vars.insert(k.into(), v);
    }
    // 別ユーザーの OneDrive などをプロセス側の値のまま残さない
    for k in ["ONEDRIVE", "ONEDRIVECOMMERCIAL", "ONEDRIVECONSUMER"] {
        vars.remove(k);
    }
    for (k, v) in volatile {
        let v = expand(v, &vars).unwrap_or_else(|| v.clone());
        vars.insert(k.to_uppercase(), v);
    }
    for (k, v) in environment {
        let key = k.to_uppercase();
        if key == "PATH" {
            continue;
        }
        if let Some(v) = expand(v, &vars) {
            vars.insert(key, v);
        }
    }
    vars
}

/// `User Shell Folders` の値を展開してフォルダを決める。値が無ければプロファイル直下の既定の名前。
pub fn resolve_folders(
    shell: &HashMap<String, String>,
    vars: &HashMap<String, String>,
    profile: &Path,
) -> HashMap<UserFolder, PathBuf> {
    UserFolder::ALL
        .into_iter()
        .map(|f| {
            let path = match f.shell_folder() {
                None => profile.to_path_buf(),
                Some((value, default)) => shell
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(value))
                    .and_then(|(_, v)| expand(v, vars))
                    .map_or_else(|| profile.join(default), PathBuf::from),
            };
            (f, path)
        })
        .collect()
}

/// このプロセスのセッションに対話ログオンしているユーザー（`DOMAIN\name`, SID）。
fn session_user() -> Option<(String, String)> {
    let mut session = 0u32;
    // SAFETY: session は有効な出力先。GetCurrentProcessId は自分の PID を返すだけ。
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session).ok()? };
    let user = query_session(session, WTSUserName)?;
    if user.is_empty() {
        return None;
    }
    let domain = query_session(session, WTSDomainName).unwrap_or_default();
    let name = if domain.is_empty() {
        user
    } else {
        format!(r"{domain}\{user}")
    };
    let sid = lookup_sid(&name)?;
    Some((name, sid))
}

fn query_session(session: u32, class: WTS_INFO_CLASS) -> Option<String> {
    let mut buf = PWSTR::null();
    let mut bytes = 0u32;
    // SAFETY: サーバーハンドル None は WTS_CURRENT_SERVER_HANDLE。成功時 buf は WTS が確保し、WTSFreeMemory で解放する。
    unsafe { WTSQuerySessionInformationW(None, session, class, &mut buf, &mut bytes).ok()? };
    // SAFETY: 成功時の buf は NUL 終端の UTF-16 文字列。
    let s = unsafe { buf.to_string() }.ok();
    // SAFETY: WTSQuerySessionInformationW が確保したメモリを 1 度だけ解放する。
    unsafe { WTSFreeMemory(buf.0.cast()) };
    s
}

/// アカウント名から SID 文字列を引く。
fn lookup_sid(name: &str) -> Option<String> {
    let wide = HSTRING::from(name);
    let mut sid_len = 0u32;
    let mut dom_len = 0u32;
    let mut use_ = SID_NAME_USE::default();
    // SAFETY: バッファ無しで必要なサイズだけ受け取る（この呼び出しは失敗するのが正常）。
    let _ = unsafe {
        LookupAccountNameW(
            None,
            &wide,
            None,
            &mut sid_len,
            None,
            &mut dom_len,
            &mut use_,
        )
    };
    if sid_len == 0 {
        return None;
    }
    let mut sid = vec![0u8; sid_len as usize];
    let mut dom = vec![0u16; dom_len.max(1) as usize];
    // SAFETY: sid・dom は直前に聞いたサイズで確保した。名前は NUL 終端。
    unsafe {
        LookupAccountNameW(
            None,
            &wide,
            Some(PSID(sid.as_mut_ptr().cast())),
            &mut sid_len,
            Some(PWSTR(dom.as_mut_ptr())),
            &mut dom_len,
            &mut use_,
        )
        .ok()?
    };
    let mut text = PWSTR::null();
    // SAFETY: sid は直前に LookupAccountNameW が書いた有効な SID。成功時 text は LocalAlloc される。
    unsafe { ConvertSidToStringSidW(PSID(sid.as_mut_ptr().cast()), &mut text).ok()? };
    // SAFETY: 成功時の text は NUL 終端の UTF-16 文字列。
    let s = unsafe { text.to_string() }.ok();
    // SAFETY: ConvertSidToStringSidW が LocalAlloc したメモリを 1 度だけ解放する。
    unsafe { LocalFree(Some(HLOCAL(text.0.cast()))) };
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn target_is_resolvable_and_has_folders() {
        // CI・手元ではログオン中のユーザー＝プロセスのユーザー
        let t = target();
        assert!(t.sid.starts_with("S-1-"), "{}", t.sid);
        for f in [UserFolder::Profile, UserFolder::LocalAppData] {
            let p = t.folder(f).expect("フォルダがある");
            assert!(p.is_absolute(), "{p:?}");
        }
        assert!(t.vars().contains_key("LOCALAPPDATA"));
        assert!(t.hive().is_ok());
        let s = summary();
        assert_eq!(s.other_account, !t.is_process_user);
        assert!(!for_protection().is_empty());
    }

    #[test]
    fn lookup_of_own_account_matches_process_sid() {
        let p = process();
        if let Some(sid) = lookup_sid(&p.name) {
            assert_eq!(sid, p.sid);
        }
    }

    #[test]
    fn expand_replaces_known_and_rejects_unknown() {
        let v = map(&[("USERPROFILE", r"C:\Users\u")]);
        assert_eq!(
            expand(r"%UserProfile%\Desktop", &v).as_deref(),
            Some(r"C:\Users\u\Desktop")
        );
        assert_eq!(expand(r"%NOPE%\x", &v), None);
        assert_eq!(expand(r"D:\plain", &v).as_deref(), Some(r"D:\plain"));
    }

    #[test]
    fn other_user_vars_point_at_their_profile() {
        let process = map(&[
            ("USERPROFILE", r"C:\Users\admin"),
            ("LOCALAPPDATA", r"C:\Users\admin\AppData\Local"),
            ("OneDrive", r"C:\Users\admin\OneDrive"),
            ("Path", r"C:\Windows"),
            ("SystemRoot", r"C:\Windows"),
        ]);
        let volatile = map(&[
            ("USERNAME", "j1"),
            ("APPDATA", r"C:\Users\j1\AppData\Roaming"),
        ]);
        let environment = map(&[
            ("TEMP", r"%USERPROFILE%\AppData\Local\Temp"),
            ("OneDrive", r"C:\Users\j1\OneDrive - Corp"),
            ("Path", r"C:\Users\j1\bin"),
        ]);
        let v = build_vars(&process, &volatile, &environment, Path::new(r"C:\Users\j1"));
        assert_eq!(v["USERPROFILE"], r"C:\Users\j1");
        assert_eq!(v["LOCALAPPDATA"], r"C:\Users\j1\AppData\Local");
        assert_eq!(v["TEMP"], r"C:\Users\j1\AppData\Local\Temp");
        assert_eq!(v["ONEDRIVE"], r"C:\Users\j1\OneDrive - Corp");
        assert_eq!(v["USERNAME"], "j1");
        assert_eq!(v["PATH"], r"C:\Windows", "PATH はユーザー分で上書きしない");
        assert_eq!(v["SYSTEMROOT"], r"C:\Windows");
    }

    #[test]
    fn other_user_vars_drop_process_onedrive_when_user_has_none() {
        let process = map(&[("OneDrive", r"C:\Users\admin\OneDrive")]);
        let v = build_vars(
            &process,
            &HashMap::new(),
            &HashMap::new(),
            Path::new(r"C:\Users\j1"),
        );
        assert!(!v.contains_key("ONEDRIVE"));
    }

    #[test]
    fn shell_folders_follow_redirection_and_fall_back_to_defaults() {
        let vars = map(&[("USERPROFILE", r"C:\Users\j1")]);
        let shell = map(&[
            ("Personal", r"D:\Docs"),
            ("Desktop", r"%USERPROFILE%\OneDrive - Corp\Desktop"),
        ]);
        let f = resolve_folders(&shell, &vars, Path::new(r"C:\Users\j1"));
        assert_eq!(f[&UserFolder::Documents], PathBuf::from(r"D:\Docs"));
        assert_eq!(
            f[&UserFolder::Desktop],
            PathBuf::from(r"C:\Users\j1\OneDrive - Corp\Desktop")
        );
        assert_eq!(
            f[&UserFolder::Downloads],
            PathBuf::from(r"C:\Users\j1\Downloads")
        );
        assert_eq!(
            f[&UserFolder::LocalAppData],
            PathBuf::from(r"C:\Users\j1\AppData\Local")
        );
        assert_eq!(f[&UserFolder::Profile], PathBuf::from(r"C:\Users\j1"));
    }
}

//! 字句レベルの保護判定（ファイルシステムに触れない純粋関数）。
//!
//! [`crate::Guard::check`] はこれを「入力パス」と「ハンドルから取り直した実体パス」の両方に適用する。

use serde::Serialize;
use sweeper_core::NormalizedPath;

/// 保護の種類（画面に理由として出す）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProtectKind {
    /// ドライブのルートそのもの
    VolumeRoot,
    /// Windows・Program Files・System Volume Information・`$` で始まるメタデータなど（外せない）
    System,
    /// ページファイル・休止ファイル・スワップファイル
    SystemFile,
    /// レジストリハイブ（NTUSER.DAT 類）
    RegistryHive,
    /// ユーザープロファイルのフォルダそのもの
    Profile,
    /// Sweeper 自身のデータ（ジャーナル・インデックス・隔離）
    AppData,
    /// デスクトップ・ドキュメント・ピクチャ・ビデオ・ミュージック
    KnownFolder,
    /// OneDrive などの同期フォルダ
    SyncRoot,
    /// ユーザーが登録した業務フォルダ
    UserFolder,
    /// Git リポジトリ（.gitignore された開発キャッシュを除く）
    GitRepo,
}

impl ProtectKind {
    /// 設定で外せない絶対保護か。
    pub fn is_absolute(self) -> bool {
        matches!(
            self,
            Self::VolumeRoot
                | Self::System
                | Self::SystemFile
                | Self::RegistryHive
                | Self::Profile
                | Self::AppData
        )
    }
}

/// 保護の一致。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Protection {
    pub kind: ProtectKind,
    /// 一致した保護対象（フォルダのパスや名前）
    pub matched: String,
}

/// 保護対象の一覧。
#[derive(Debug, Clone, Default)]
pub struct ProtectionSet {
    /// 絶対保護のフォルダ（Windows、Program Files、データ置き場など）
    pub system_dirs: Vec<(NormalizedPath, ProtectKind)>,
    /// ユーザープロファイルの親（`C:\Users`）。直下のフォルダ＝各プロファイル
    pub profiles_roots: Vec<NormalizedPath>,
    /// 既定保護のフォルダ（既知フォルダ・同期フォルダ・業務フォルダ）
    pub default_dirs: Vec<(NormalizedPath, ProtectKind)>,
    /// 既定保護から明示的に外したフォルダ（絶対保護は外せない）
    pub unprotected: Vec<NormalizedPath>,
}

/// 各プロファイルの中で既定保護するフォルダ名（他ユーザーも含めた汎用の守り）。
const PROFILE_PERSONAL: [&str; 6] = [
    "Desktop",
    "Documents",
    "Pictures",
    "Videos",
    "Music",
    "OneDrive",
];

/// ボリューム直下の、どこでも保護するファイル名。
const ROOT_SYSTEM_FILES: [&str; 6] = [
    "pagefile.sys",
    "hiberfil.sys",
    "swapfile.sys",
    "bootmgr",
    "BOOTNXT",
    "System Volume Information",
];

impl ProtectionSet {
    /// 保護に当たれば `Some`。絶対保護を先に調べる。
    pub fn check(&self, p: &NormalizedPath) -> Option<Protection> {
        let prot = |kind, matched: &str| {
            Some(Protection {
                kind,
                matched: matched.to_owned(),
            })
        };
        let comps: Vec<&str> = p.components().collect();
        let Some(first) = comps.first() else {
            return prot(ProtectKind::VolumeRoot, p.root());
        };
        // ボリューム直下の `$` メタデータ（$Recycle.Bin、$MFT、隔離先 $SweeperQuarantine など）
        if first.starts_with('$') {
            return prot(ProtectKind::System, first);
        }
        if comps.len() == 1
            && ROOT_SYSTEM_FILES
                .iter()
                .any(|f| f.eq_ignore_ascii_case(first))
        {
            return prot(ProtectKind::SystemFile, first);
        }
        if first.eq_ignore_ascii_case("System Volume Information") {
            return prot(ProtectKind::System, first);
        }
        for (dir, kind) in &self.system_dirs {
            // 保護フォルダそのもの・配下に加え、保護フォルダを含む親も守る
            if p.starts_with(dir) || dir.starts_with(p) {
                return prot(*kind, dir.as_str());
            }
        }
        // レジストリハイブはどこにあっても触らない
        if let Some(name) = comps.last() {
            let lower = name.to_lowercase();
            if lower.starts_with("ntuser.") || lower.starts_with("usrclass.dat") {
                return prot(ProtectKind::RegistryHive, name);
            }
        }
        for root in &self.profiles_roots {
            if !p.starts_with(root) {
                continue;
            }
            let rest: Vec<&str> = comps[root.components().count()..].to_vec();
            match rest.as_slice() {
                // C:\Users そのもの、または C:\Users\<名前> そのもの
                [] | [_] => return prot(ProtectKind::Profile, p.as_str()),
                [_, personal, ..]
                    if PROFILE_PERSONAL
                        .iter()
                        .any(|f| f.eq_ignore_ascii_case(personal))
                        && !self.is_unprotected(p) =>
                {
                    return prot(ProtectKind::KnownFolder, personal);
                }
                _ => {}
            }
        }
        if self.is_unprotected(p) {
            return None;
        }
        for (dir, kind) in &self.default_dirs {
            if p.starts_with(dir) || dir.starts_with(p) {
                // 保護フォルダの祖先（例：OneDrive を含む親）を消すのも保護フォルダを消すのと同じ
                return prot(*kind, dir.as_str());
            }
        }
        None
    }

    fn is_unprotected(&self, p: &NormalizedPath) -> bool {
        self.unprotected.iter().any(|u| p.starts_with(u))
    }
}

/// 自動では選ばない「大事な拡張子」（PLAN.md「大事な拡張子」）。
pub const IMPORTANT_EXTENSIONS: &[&str] = &[
    // Office・文書
    "doc", "docx", "docm", "xls", "xlsx", "xlsm", "ppt", "pptx", "pptm", "one", "pdf", "odt", "ods",
    "odp", "rtf", "txt", "md", "csv", "pages", "numbers", "key", "jtd", "jtdc",
    // 画像・RAW・デザイン
    "jpg", "jpeg", "png", "gif", "bmp", "tif", "tiff", "heic", "heif", "webp", "raw", "cr2", "cr3",
    "nef", "arw", "orf", "rw2", "dng", "raf", "psd", "psb", "ai", "indd", "xd", "fig", "sketch",
    "svg", // 動画・音声
    "mp4", "mov", "avi", "mkv", "wmv", "m4v", "mts", "m2ts", "mp3", "wav", "flac", "m4a", "aac",
    // アーカイブ・ディスクイメージ
    "zip", "7z", "rar", "tar", "gz", "iso", // 秘密鍵・証明書・パスワード
    "pfx", "p12", "pem", "key", "crt", "cer", "der", "kdbx", "kdb", "ppk", "gpg", "asc", "ovpn",
    // メール・データベース
    "pst", "ost", "msg", "eml", "sqlite", "db", "mdb", "accdb",
];

/// 大事な拡張子か（大小文字無視）。
pub fn is_important_extension(name: &str) -> bool {
    name.rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .is_some_and(|(_, ext)| {
            IMPORTANT_EXTENSIONS
                .iter()
                .any(|e| e.eq_ignore_ascii_case(ext))
        })
}

#[cfg(test)]
pub(crate) fn sample_set() -> ProtectionSet {
    let n = |s: &str| NormalizedPath::new(s).unwrap();
    ProtectionSet {
        system_dirs: vec![
            (n(r"C:\Windows"), ProtectKind::System),
            (n(r"C:\Program Files"), ProtectKind::System),
            (n(r"C:\Program Files (x86)"), ProtectKind::System),
            (n(r"C:\ProgramData\Sweeper"), ProtectKind::AppData),
        ],
        profiles_roots: vec![n(r"C:\Users")],
        default_dirs: vec![
            (
                n(r"C:\Users\alice\OneDrive - Contoso"),
                ProtectKind::SyncRoot,
            ),
            (n(r"D:\Work"), ProtectKind::UserFolder),
            (n(r"E:\Docs"), ProtectKind::KnownFolder),
        ],
        unprotected: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(set: &ProtectionSet, p: &str) -> Option<ProtectKind> {
        set.check(&NormalizedPath::new(p).unwrap()).map(|x| x.kind)
    }

    #[test]
    fn absolute_protections() {
        let s = sample_set();
        use ProtectKind::*;
        assert_eq!(kind(&s, r"C:\"), Some(VolumeRoot));
        assert_eq!(kind(&s, r"D:\"), Some(VolumeRoot));
        assert_eq!(kind(&s, r"C:\Windows\WinSxS\x"), Some(System));
        assert_eq!(kind(&s, r"c:\program files (X86)\app"), Some(System));
        assert_eq!(kind(&s, r"C:\$Recycle.Bin\S-1-5"), Some(System));
        assert_eq!(kind(&s, r"D:\$SweeperQuarantine\op"), Some(System));
        assert_eq!(kind(&s, r"C:\System Volume Information\x"), Some(System));
        assert_eq!(kind(&s, r"C:\pagefile.sys"), Some(SystemFile));
        assert_eq!(kind(&s, r"E:\HIBERFIL.SYS"), Some(SystemFile));
        assert_eq!(kind(&s, r"C:\Users\bob\NTUSER.DAT"), Some(RegistryHive));
        assert_eq!(
            kind(&s, r"C:\Users\bob\ntuser.dat.LOG1"),
            Some(RegistryHive)
        );
        assert_eq!(
            kind(
                &s,
                r"C:\Users\bob\AppData\Local\Microsoft\Windows\UsrClass.dat"
            ),
            Some(RegistryHive)
        );
        assert_eq!(kind(&s, r"C:\Users"), Some(Profile));
        assert_eq!(kind(&s, r"C:\Users\bob"), Some(Profile));
        assert_eq!(
            kind(&s, r"C:\ProgramData\Sweeper\journal.db"),
            Some(AppData)
        );
        assert_eq!(
            kind(&s, r"C:\ProgramData"),
            Some(AppData),
            "保護フォルダを含む親"
        );
    }

    #[test]
    fn default_protections_and_ancestors() {
        let s = sample_set();
        use ProtectKind::*;
        assert_eq!(
            kind(&s, r"C:\Users\bob\Documents\a.docx"),
            Some(KnownFolder)
        );
        assert_eq!(kind(&s, r"C:\Users\bob\desktop"), Some(KnownFolder));
        assert_eq!(
            kind(&s, r"C:\Users\alice\OneDrive - Contoso\x"),
            Some(SyncRoot)
        );
        assert_eq!(kind(&s, r"D:\Work\proj\a.txt"), Some(UserFolder));
        assert_eq!(kind(&s, r"D:\"), Some(VolumeRoot));
        // 保護フォルダを含む親も保護
        let mut s2 = s.clone();
        s2.default_dirs
            .push((NormalizedPath::new(r"D:\Data\Work").unwrap(), UserFolder));
        assert_eq!(kind(&s2, r"D:\Data"), Some(UserFolder));
    }

    #[test]
    fn ordinary_cache_paths_are_not_protected() {
        let s = sample_set();
        for p in [
            r"C:\Users\bob\AppData\Local\Temp\x.tmp",
            r"C:\Users\bob\AppData\Local\Google\Chrome\User Data\Default\Cache",
            r"C:\Users\bob\Downloads\setup.exe",
            r"C:\ProgramData\NVIDIA Corporation\NV_Cache",
            r"D:\Games\cache",
            r"D:\WorkOld\x",
        ] {
            assert_eq!(kind(&s, p), None, "{p}");
        }
    }

    #[test]
    fn unprotect_only_affects_default_protections() {
        let mut s = sample_set();
        s.unprotected = vec![
            NormalizedPath::new(r"D:\Work").unwrap(),
            NormalizedPath::new(r"C:\Users\bob\Videos").unwrap(),
            NormalizedPath::new(r"C:\Windows").unwrap(),
        ];
        assert_eq!(kind(&s, r"D:\Work\x"), None);
        assert_eq!(kind(&s, r"C:\Users\bob\Videos\a.mp4"), None);
        assert_eq!(
            kind(&s, r"C:\Windows\Temp\x"),
            Some(ProtectKind::System),
            "絶対保護は外せない"
        );
    }

    #[test]
    fn important_extensions() {
        assert!(is_important_extension("見積書.DOCX"));
        assert!(is_important_extension("id_rsa.pem"));
        assert!(is_important_extension("vault.kdbx"));
        assert!(!is_important_extension("cache_0001"));
        assert!(!is_important_extension("data.bin"));
        assert!(!is_important_extension(".pdf"), "拡張子だけの名前は対象外");
    }
}

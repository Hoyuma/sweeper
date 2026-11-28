//! 字句レベルのパス正規化。
//!
//! Win32 のパス解釈（`RtlDosPathNameToNtPathName`）に合わせて文字列だけで正規化する。
//! ファイルシステムには触れないため、**8.3 短縮名・ジャンクション・大小文字の実体**は解決できない。
//! 削除判定ではこの型に加えて、sweeper-guard がハンドル経由（`GetFinalPathNameByHandle`）で
//! 実体パスを取り直す（PLAN.md「パスの罠対策」）。
//!
//! 正規化の規則：
//! - `/` は `\` に、連続する区切りは 1 つに
//! - `\\?\C:\…` は `C:\…`、`\\?\UNC\srv\share\…` は `\\srv\share\…` に
//! - `.` は除去、`..` は 1 つ上へ（ルートより上に出るものはエラー）
//! - `\\?\` 無しのパスでは、各要素の末尾のドットと空白を除去（Win32 と同じ。`C:\Windows.` は `C:\Windows`）
//! - ドライブ文字は大文字。比較は大小文字を区別しない
//! - 相対パス・ドライブ相対（`C:foo`）・デバイスパス（`\\.\`）・ボリューム GUID パスは受け付けない

use std::fmt;
use std::hash::{Hash, Hasher};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{CoreError, Result};

/// 正規化済みの絶対パス。比較・ハッシュは大小文字を区別しない。
#[derive(Clone)]
pub struct NormalizedPath {
    /// 表示用（大小文字は入力を保持、ドライブ文字のみ大文字）
    text: String,
    /// ルート部分の長さ（`C:\` なら 3、`\\srv\share` なら その長さ）
    root_len: usize,
}

impl NormalizedPath {
    /// 文字列を正規化する。
    pub fn new(input: &str) -> Result<Self> {
        let invalid = |reason| CoreError::InvalidPath {
            path: input.to_owned(),
            reason,
        };

        let unified = input.replace('/', "\\");
        let (verbatim, rest) = if let Some(r) = unified.strip_prefix("\\\\?\\") {
            (true, r.to_owned())
        } else if unified.starts_with("\\\\.\\") || unified.starts_with("\\??\\") {
            return Err(invalid("デバイスパスは扱えません"));
        } else {
            (false, unified)
        };

        // ルートの判定
        let (root, tail): (String, &str) = if verbatim {
            if let Some(unc) = strip_prefix_ci(&rest, "UNC\\") {
                let (root, tail) = split_unc(unc).ok_or_else(|| invalid("UNC パスが不完全です"))?;
                (root, tail)
            } else if is_drive_root(&rest) {
                (drive_root(&rest), &rest[2..])
            } else {
                return Err(invalid("ボリューム GUID パスは扱えません"));
            }
        } else if let Some(unc) = rest.strip_prefix("\\\\") {
            let (root, tail) = split_unc(unc).ok_or_else(|| invalid("UNC パスが不完全です"))?;
            (root, tail)
        } else if is_drive_root(&rest) {
            (drive_root(&rest), &rest[2..])
        } else if rest.len() >= 2 && rest.as_bytes()[1] == b':' {
            return Err(invalid("ドライブ相対パスは扱えません"));
        } else {
            return Err(invalid("絶対パスではありません"));
        };

        let mut parts: Vec<&str> = Vec::new();
        for raw in tail.split('\\').filter(|s| !s.is_empty()) {
            // \\?\ では名前は文字どおり。それ以外は Win32 と同じく末尾の空白・ドットを落とす
            let dots = if verbatim {
                raw
            } else {
                raw.trim_end_matches(' ')
            };
            match dots {
                "." => continue,
                ".." => {
                    if parts.pop().is_none() {
                        return Err(invalid("ルートより上を指しています"));
                    }
                    continue;
                }
                _ => {}
            }
            let part = if verbatim {
                raw
            } else {
                raw.trim_end_matches([' ', '.'])
            };
            // "..." のように除去後に空になる要素は Win32 でもカレント扱い
            if !part.is_empty() {
                parts.push(part);
            }
        }

        let mut text = root;
        let root_len = text.len();
        for (i, p) in parts.iter().enumerate() {
            if i > 0 || !text.ends_with('\\') {
                text.push('\\');
            }
            text.push_str(p);
        }
        Ok(Self { text, root_len })
    }

    /// 表示用の文字列。
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// ルート（`C:\` や `\\srv\share`）。
    pub fn root(&self) -> &str {
        &self.text[..self.root_len]
    }

    /// ルートより下の要素。
    pub fn components(&self) -> impl Iterator<Item = &str> {
        self.text[self.root_len..]
            .split('\\')
            .filter(|s| !s.is_empty())
    }

    /// 親。ルートなら `None`。
    pub fn parent(&self) -> Option<Self> {
        self.components().next()?;
        // `C:\a` の最後の区切りはルート内（位置 2）なので、ルート長で下限を取る
        let cut = self
            .text
            .rfind('\\')
            .map_or(self.root_len, |c| c.max(self.root_len));
        Some(Self {
            text: self.text[..cut].to_owned(),
            root_len: self.root_len,
        })
    }

    /// 最後の要素（ルートなら `None`）。
    pub fn file_name(&self) -> Option<&str> {
        self.components().last()
    }

    /// 1 要素を足す。区切り・`..`・空文字は受け付けない。
    pub fn join(&self, name: &str) -> Result<Self> {
        if name.is_empty() || name == "." || name == ".." || name.contains(['\\', '/']) {
            return Err(CoreError::InvalidPath {
                path: name.to_owned(),
                reason: "単一の名前ではありません",
            });
        }
        let mut text = self.text.clone();
        if !text.ends_with('\\') {
            text.push('\\');
        }
        text.push_str(name);
        Ok(Self {
            text,
            root_len: self.root_len,
        })
    }

    /// `self` が `ancestor` と同じか、その配下か（要素単位・大小文字無視）。
    pub fn starts_with(&self, ancestor: &NormalizedPath) -> bool {
        if !eq_ci(self.root(), ancestor.root()) {
            return false;
        }
        let mut mine = self.components();
        for theirs in ancestor.components() {
            match mine.next() {
                Some(m) if eq_ci(m, theirs) => {}
                _ => return false,
            }
        }
        true
    }

    /// 比較用キー（大文字化）。
    pub fn key(&self) -> String {
        upcase(&self.text)
    }
}

/// NTFS の upcase 表に近い、1 文字→1 文字の大文字化（`ß`→`SS` のような展開はしない）。
fn upcase(s: &str) -> String {
    s.chars()
        .map(|c| {
            let mut up = c.to_uppercase();
            match (up.next(), up.next()) {
                (Some(u), None) => u,
                _ => c,
            }
        })
        .collect()
}

fn eq_ci(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || upcase(a) == upcase(b)
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len()
        && s.is_char_boundary(prefix.len())
        && s[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn is_drive_root(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b.len() == 2 || b[2] == b'\\')
}

fn drive_root(s: &str) -> String {
    format!("{}:\\", (s.as_bytes()[0] as char).to_ascii_uppercase())
}

/// `srv\share\rest` を (`\\srv\share`, `\rest`) に分ける。
fn split_unc(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start_matches('\\');
    let mut it = s.splitn(3, '\\');
    let server = it.next().filter(|x| !x.is_empty())?;
    let share = it.next().filter(|x| !x.is_empty())?;
    let consumed = server.len() + 1 + share.len();
    let tail = &s[consumed.min(s.len())..];
    Some((format!("\\\\{server}\\{share}"), tail))
}

impl PartialEq for NormalizedPath {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}
impl Eq for NormalizedPath {}

impl Hash for NormalizedPath {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

impl fmt::Display for NormalizedPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl fmt::Debug for NormalizedPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NormalizedPath({:?})", self.text)
    }
}

impl std::str::FromStr for NormalizedPath {
    type Err = CoreError;
    fn from_str(s: &str) -> Result<Self> {
        Self::new(s)
    }
}

impl Serialize for NormalizedPath {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.text)
    }
}

impl<'de> Deserialize<'de> for NormalizedPath {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::new(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn n(s: &str) -> String {
        NormalizedPath::new(s).unwrap().as_str().to_owned()
    }

    #[test]
    fn basic_forms() {
        assert_eq!(n(r"c:\Windows\System32"), r"C:\Windows\System32");
        assert_eq!(n("C:/Users//me/"), r"C:\Users\me");
        assert_eq!(n(r"C:\"), r"C:\");
        assert_eq!(n("C:"), r"C:\");
        assert_eq!(n(r"\\?\C:\Windows"), r"C:\Windows");
        assert_eq!(n(r"\\?\UNC\srv\share\a"), r"\\srv\share\a");
        assert_eq!(n(r"\\srv\share\a\..\b"), r"\\srv\share\b");
        assert_eq!(n(r"C:\a\.\b\..\c"), r"C:\a\c");
    }

    #[test]
    fn trailing_dots_and_spaces_follow_win32() {
        assert_eq!(n(r"C:\Windows."), r"C:\Windows");
        assert_eq!(n(r"C:\Windows. . \System32 "), r"C:\Windows\System32");
        // \\?\ では名前はそのまま（別ファイルを指す）
        assert_eq!(n(r"\\?\C:\Windows."), r"C:\Windows.");
        // "..." は Win32 ではカレント扱い
        assert_eq!(n(r"C:\a\...\b"), r"C:\a\b");
    }

    #[test]
    fn rejects_unsupported() {
        for bad in [
            "relative\\path",
            "C:foo",
            r"\\.\C:",
            r"\??\C:\x",
            r"\\?\Volume{00000000-0000-0000-0000-000000000000}\x",
            r"C:\..",
            r"\\srv",
            r"\\srv\",
            "",
        ] {
            assert!(NormalizedPath::new(bad).is_err(), "{bad} は拒否されるべき");
        }
    }

    #[test]
    fn case_insensitive_equality_and_prefix() {
        let a = NormalizedPath::new(r"C:\Users\Me\AppData").unwrap();
        let b = NormalizedPath::new(r"c:\users\ME\appdata").unwrap();
        assert_eq!(a, b);
        let users = NormalizedPath::new(r"C:\USERS").unwrap();
        assert!(a.starts_with(&users));
        assert!(a.starts_with(&a));
        // 要素単位：C:\UsersX は C:\Users の配下ではない
        let ux = NormalizedPath::new(r"C:\UsersX\a").unwrap();
        assert!(!ux.starts_with(&users));
        // ドライブ違い
        let d = NormalizedPath::new(r"D:\Users\Me").unwrap();
        assert!(!d.starts_with(&users));
    }

    #[test]
    fn parent_join_file_name() {
        let p = NormalizedPath::new(r"C:\a\b").unwrap();
        assert_eq!(p.file_name(), Some("b"));
        assert_eq!(p.parent().unwrap().as_str(), r"C:\a");
        assert_eq!(p.parent().unwrap().parent().unwrap().as_str(), r"C:\");
        assert!(p.parent().unwrap().parent().unwrap().parent().is_none());
        assert_eq!(p.join("c").unwrap().as_str(), r"C:\a\b\c");
        let root = NormalizedPath::new(r"C:\").unwrap();
        assert_eq!(root.join("x").unwrap().as_str(), r"C:\x");
        assert!(p.join("..").is_err());
        assert!(p.join(r"x\y").is_err());
        let unc = NormalizedPath::new(r"\\srv\share\a").unwrap();
        assert_eq!(unc.parent().unwrap().as_str(), r"\\srv\share");
        assert!(unc.parent().unwrap().parent().is_none());
    }

    #[test]
    fn serde_roundtrip_normalizes() {
        let p: NormalizedPath = serde_json::from_str(r#""c:/x/./y""#).unwrap();
        assert_eq!(serde_json::to_string(&p).unwrap(), r#""C:\\x\\y""#);
        assert!(serde_json::from_str::<NormalizedPath>(r#""rel""#).is_err());
    }

    fn segment() -> impl Strategy<Value = String> {
        "[A-Za-z0-9_ -]{1,8}"
            .prop_map(|s| s.trim_end_matches([' ', '.']).to_owned())
            .prop_filter("空でない", |s| !s.is_empty())
    }

    proptest! {
        #[test]
        fn idempotent(drive in "[a-zA-Z]", segs in prop::collection::vec(segment(), 0..6)) {
            let raw = format!("{drive}:\\{}", segs.join("\\"));
            let once = n(&raw);
            prop_assert_eq!(n(&once), once.clone());
        }

        #[test]
        fn noise_does_not_change_identity(
            segs in prop::collection::vec(segment(), 1..6),
            slash in prop::bool::ANY,
            verbatim in prop::bool::ANY,
            dots in prop::bool::ANY,
        ) {
            let clean = NormalizedPath::new(&format!("C:\\{}", segs.join("\\"))).unwrap();
            let sep = if slash { "/" } else { "\\\\" };
            let mut noisy = segs.iter().map(|s| s.to_uppercase()).collect::<Vec<_>>().join(sep);
            if dots { noisy = format!(".{sep}{noisy}{sep}x{sep}.."); }
            let noisy = if verbatim && !slash && !dots {
                format!(r"\\?\c:\{noisy}")
            } else {
                format!("c:\\{noisy}")
            };
            let noisy = NormalizedPath::new(&noisy).unwrap();
            prop_assert_eq!(&noisy, &clean);
            prop_assert!(noisy.starts_with(&clean) && clean.starts_with(&noisy));
        }

        #[test]
        fn join_then_parent_roundtrips(segs in prop::collection::vec(segment(), 0..5), name in segment()) {
            let base = NormalizedPath::new(&format!("D:\\{}", segs.join("\\"))).unwrap();
            let child = base.join(&name).unwrap();
            prop_assert!(child.starts_with(&base));
            prop_assert_eq!(child.parent().unwrap(), base);
        }
    }
}

//! ガードのテスト。実ファイルを使うものはすべて tempdir の中だけ（何も消さない）。

use std::path::{Path, PathBuf};

use proptest::prelude::*;
use sweeper_core::NormalizedPath;
use sweeper_fixtures::{Options, generate};

use super::*;
use crate::protect::sample_set;

fn n(p: &Path) -> NormalizedPath {
    NormalizedPath::new(p.to_str().unwrap()).unwrap()
}

/// テスト用ツリーを作り、その中の Users を「プロファイルの親」、Work を業務フォルダにしたガード。
fn fixture_guard() -> (tempfile::TempDir, PathBuf, Guard) {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("tree");
    generate(
        &out,
        &Options {
            bulk_files: 20,
            ..Default::default()
        },
    )
    .unwrap();
    let out = std::fs::canonicalize(&out).unwrap();
    // canonicalize は \\?\ 付きを返す
    let out = PathBuf::from(n(&out).as_str());
    std::fs::create_dir_all(out.join("Work").join("proj")).unwrap();
    std::fs::write(out.join("Work").join("proj").join("plan.xlsx"), b"x").unwrap();
    let set = ProtectionSet {
        profiles_roots: vec![n(&out.join("Users"))],
        default_dirs: vec![(n(&out.join("Work")), ProtectKind::UserFolder)],
        ..Default::default()
    };
    (dir, out, Guard::new(set))
}

fn deny_kind(v: &Verdict) -> Option<String> {
    match v {
        Verdict::Deny(DenyReason::Protected(p)) => Some(format!("{:?}", p.kind)),
        Verdict::Deny(DenyReason::GitRepo { .. }) => Some("GitRepo".into()),
        Verdict::Deny(other) => Some(format!("{other:?}")),
        Verdict::Allow(_) => None,
    }
}

#[test]
fn allows_caches_and_records_identity() {
    let (_d, out, g) = fixture_guard();
    let cache = out.join(r"Users\Alice\AppData\Local\Temp\tmp0001.tmp");
    let Verdict::Allow(gp) = g.check(cache.to_str().unwrap()) else {
        panic!("一時ファイルは許可される");
    };
    assert_eq!(gp.identity().size, 11_000);
    assert_ne!(gp.identity().file_id, 0);
    assert!(!gp.is_dir() && !gp.is_link());
    assert!(!gp.needs_individual_check());
    let dir = out.join(r"Users\Alice\AppData\Local\Google\Chrome\User Data\Default\Cache");
    let Verdict::Allow(gd) = g.check(dir.to_str().unwrap()) else {
        panic!("ブラウザキャッシュは許可される");
    };
    assert!(gd.is_dir());
}

#[test]
fn denies_personal_folders_work_folders_and_profiles() {
    let (_d, out, g) = fixture_guard();
    for (p, kind) in [
        (r"Users\Alice\Documents\契約書.pdf", "KnownFolder"),
        (r"Users\Alice\Desktop", "KnownFolder"),
        (r"Users\Alice", "Profile"),
        (r"Work\proj\plan.xlsx", "UserFolder"),
        (r"Users\Alice\source\webapp\src\main.ts", "GitRepo"),
        (r"Users\Alice\source\webapp", "GitRepo"),
    ] {
        let v = g.check(out.join(p).to_str().unwrap());
        assert_eq!(deny_kind(&v).as_deref(), Some(kind), "{p}");
    }
}

#[test]
fn duplicate_check_allows_default_protection_only_inside_allowed_folders() {
    let (_d, out, g) = fixture_guard();
    let docs = n(&out.join(r"Users\Alice\Documents"));
    let work = n(&out.join("Work"));
    let allowed = [docs, work];
    let pdf = out.join(r"Users\Alice\Documents\契約書.pdf");
    let xlsx = out.join(r"Work\proj\plan.xlsx");
    for p in [&pdf, &xlsx] {
        let p = p.to_str().unwrap();
        assert!(g.check_duplicate(p, &allowed).allowed(), "{p}");
        // 通常の判定は変わらない
        assert!(!g.check(p).allowed(), "{p}");
        // 許可が無ければ重複でも拒否
        assert!(!g.check_duplicate(p, &[]).allowed(), "{p}");
    }
    // 許可フォルダの外の既定保護・絶対保護・Git リポジトリは拒否のまま
    let profile_allowed = [n(&out.join(r"Users\Alice"))];
    for (p, kind) in [
        (r"Users\Alice\Desktop", "KnownFolder"),
        (r"Users\Alice\source\webapp\src\main.ts", "GitRepo"),
    ] {
        let v = g.check_duplicate(out.join(p).to_str().unwrap(), &allowed);
        assert_eq!(deny_kind(&v).as_deref(), Some(kind), "{p}");
    }
    let v = g.check_duplicate(out.join(r"Users\Alice").to_str().unwrap(), &profile_allowed);
    assert_eq!(deny_kind(&v).as_deref(), Some("Profile"));
    let v = g.check_duplicate(
        out.join(r"Users\Alice\source\webapp\src\main.ts")
            .to_str()
            .unwrap(),
        &profile_allowed,
    );
    assert_eq!(deny_kind(&v).as_deref(), Some("GitRepo"));
}

#[test]
fn duplicate_check_ignores_volume_roots_and_junction_escapes() {
    let (_d, out, g) = fixture_guard();
    let pdf = out.join(r"Users\Alice\Documents\契約書.pdf");
    let root = NormalizedPath::new(&pdf.to_str().unwrap()[..3]).unwrap();
    assert!(root.parent().is_none());
    assert!(
        !g.check_duplicate(pdf.to_str().unwrap(), &[root]).allowed(),
        "ドライブ直下の許可は無視する"
    );
    // ジャンクションのある場所を許可しても、実体が許可フォルダの外（ドキュメント）なら拒否
    let local = [n(&out.join(r"Users\Alice\AppData\Local"))];
    let via = out.join(r"Users\Alice\AppData\Local\DocsJunction\契約書.pdf");
    assert_eq!(
        deny_kind(&g.check_duplicate(via.to_str().unwrap(), &local)).as_deref(),
        Some("KnownFolder")
    );
}

#[test]
fn git_dev_caches_that_are_ignored_are_allowed() {
    let (_d, out, g) = fixture_guard();
    for p in [
        r"Users\Alice\source\webapp\node_modules",
        r"Users\Alice\source\webapp\target\debug\app.exe",
    ] {
        assert!(g.check(out.join(p).to_str().unwrap()).allowed(), "{p}");
    }
}

#[test]
fn junction_into_protected_folder_is_denied_but_link_itself_is_allowed() {
    let (_d, out, g) = fixture_guard();
    let link = out.join(r"Users\Alice\AppData\Local\DocsJunction");
    // ジャンクション経由で中のファイルを指しても、実体パスで保護に当たる
    let via = link.join("契約書.pdf");
    assert_eq!(
        deny_kind(&g.check(via.to_str().unwrap())).as_deref(),
        Some("KnownFolder")
    );
    // リンクそのものは消してよい（中は辿らない）
    let Verdict::Allow(gp) = g.check(link.to_str().unwrap()) else {
        panic!("リンク自体は許可");
    };
    assert!(gp.is_link());
    assert_eq!(gp.path(), &n(&link));
}

#[test]
fn junction_to_work_folder_is_denied() {
    let (_d, out, g) = fixture_guard();
    let link = out.join("WorkLink");
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(out.join("Work"))
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let via = link.join("proj").join("plan.xlsx");
    assert_eq!(
        deny_kind(&g.check(via.to_str().unwrap())).as_deref(),
        Some("UserFolder")
    );
}

#[test]
fn case_dots_and_prefix_variants_resolve_to_protected() {
    let (_d, out, g) = fixture_guard();
    let base = out.to_str().unwrap();
    for p in [
        format!(r"{base}\USERS\alice\documents\契約書.PDF"),
        format!(r"{base}\Users\Alice\Documents.\契約書.pdf"),
        format!(r"{base}\Users\Alice\AppData\..\Documents\契約書.pdf"),
        format!(r"\\?\{base}\Users\Alice\Documents\契約書.pdf"),
        format!(
            "{}/Users/Alice/Documents/契約書.pdf",
            base.replace('\\', "/")
        ),
    ] {
        assert!(!g.check(&p).allowed(), "{p}");
    }
}

#[test]
fn short_8dot3_names_resolve_to_protected() {
    use windows::Win32::Storage::FileSystem::GetShortPathNameW;
    let (_d, out, g) = fixture_guard();
    let long = out.join(r"Work\proj\plan.xlsx");
    let wide = HSTRING::from(long.as_os_str());
    let mut buf = vec![0u16; 1024];
    // SAFETY: wide は NUL 終端、buf は要素数付きのスライス。
    let len = unsafe { GetShortPathNameW(&wide, Some(&mut buf)) } as usize;
    let short = String::from_utf16_lossy(&buf[..len]);
    if len == 0 || short.eq_ignore_ascii_case(long.to_str().unwrap()) {
        eprintln!("このボリュームでは 8.3 名が無効なので飛ばす");
        return;
    }
    assert!(!g.check(&short).allowed(), "{short}");
}

#[test]
fn important_extensions_need_individual_check() {
    let (_d, out, g) = fixture_guard();
    std::fs::write(out.join("loose.pdf"), b"%PDF").unwrap();
    let Verdict::Allow(gp) = g.check(out.join("loose.pdf").to_str().unwrap()) else {
        panic!("保護外の PDF は許可（ただし個別チェック）");
    };
    assert!(gp.needs_individual_check());
}

#[test]
fn missing_and_invalid_paths_are_denied() {
    let (_d, out, g) = fixture_guard();
    assert!(matches!(
        g.check(out.join("nope").to_str().unwrap()),
        Verdict::Deny(DenyReason::Unavailable(_))
    ));
    assert!(matches!(
        g.check("relative\\x"),
        Verdict::Deny(DenyReason::InvalidPath(_))
    ));
    assert!(matches!(
        g.check(r"\\.\C:"),
        Verdict::Deny(DenyReason::InvalidPath(_))
    ));
}

// ---- プロパティテスト（PLAN.md「テスト計画：保護ガード」） ----

fn protected_bases() -> Vec<&'static str> {
    vec![
        r"C:\Windows",
        r"C:\Windows\System32",
        r"C:\Program Files",
        r"C:\Program Files (x86)",
        r"C:\ProgramData\Sweeper",
        r"C:\$Recycle.Bin",
        r"C:\System Volume Information",
        r"C:\Users\bob\Documents",
        r"C:\Users\bob\Desktop",
        r"C:\Users\alice\OneDrive - Contoso",
        r"D:\Work",
        r"E:\Docs",
    ]
}

fn segment() -> impl Strategy<Value = String> {
    "[A-Za-z0-9_ ()-]{1,10}"
        .prop_map(|s| s.trim_end_matches([' ', '.']).to_owned())
        .prop_filter("空でない", |s| !s.is_empty())
}

/// 同じ場所を指す別表記にする（大小文字・区切り・`.`・`..`・末尾ドット/空白・`\\?\`）。
fn noisy(path: &str, case: u8, slash: bool, dots: bool, trailing: bool, verbatim: bool) -> String {
    let mut out = String::new();
    let comps: Vec<&str> = path.split('\\').collect();
    for (i, c) in comps.iter().enumerate() {
        let mut c = match case % 3 {
            0 => c.to_string(),
            1 => c.to_uppercase(),
            _ => c.to_lowercase(),
        };
        if i > 0 {
            if trailing && !verbatim {
                c.push_str(". ");
            }
            if dots && !verbatim {
                out.push_str(r"\.\zz\..");
            }
            out.push(if slash && !verbatim { '/' } else { '\\' });
        }
        out.push_str(&c);
    }
    if verbatim { format!(r"\\?\{out}") } else { out }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn noisy_paths_into_protected_areas_are_always_denied(
        base in prop::sample::select(protected_bases()),
        suffix in prop::collection::vec(segment(), 0..4),
        case in 0u8..3,
        slash in any::<bool>(),
        dots in any::<bool>(),
        trailing in any::<bool>(),
        verbatim in any::<bool>(),
    ) {
        let g = Guard::new(sample_set());
        let mut p = base.to_owned();
        for s in &suffix {
            p.push('\\');
            p.push_str(s);
        }
        let input = noisy(&p, case, slash, dots, trailing, verbatim);
        // 字句の正規化が拒否するもの（不正なパス）も「許可されない」ので可
        if let Ok(np) = NormalizedPath::new(&input) {
            prop_assert!(g.check_lexical(&np).is_err(), "{input} が許可された");
        }
        // 実ファイル判定は存在しない or 保護で必ず拒否
        prop_assert!(!g.check(&input).allowed(), "{input} が許可された");
    }

    #[test]
    fn ancestors_of_protected_folders_are_denied(
        base in prop::sample::select(protected_bases()),
        cut in 0usize..3,
    ) {
        let g = Guard::new(sample_set());
        let mut p = NormalizedPath::new(base).unwrap();
        for _ in 0..cut {
            if let Some(parent) = p.parent() { p = parent; }
        }
        prop_assert!(g.check_lexical(&p).is_err(), "{p} が許可された");
    }

    #[test]
    fn ordinary_paths_outside_protection_are_allowed_lexically(
        drive in prop::sample::select(vec!["C", "D", "F"]),
        top in prop::sample::select(vec!["Games", "Temp", "Cache", "Downloads2"]),
        suffix in prop::collection::vec(segment(), 1..4),
    ) {
        let g = Guard::new(sample_set());
        let p = format!(r"{drive}:\{top}\{}", suffix.join("\\"));
        // レジストリハイブ名だけは除く
        prop_assume!(!suffix.iter().any(|s| s.to_lowercase().starts_with("ntuser.") || s.to_lowercase().starts_with("usrclass.dat")));
        let np = NormalizedPath::new(&p).unwrap();
        prop_assert!(g.check_lexical(&np).is_ok(), "{p} が拒否された");
    }
}

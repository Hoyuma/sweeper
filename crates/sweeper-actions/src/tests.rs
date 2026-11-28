//! 実行エンジンの安全テスト。すべて tempdir の中だけで行う（CLAUDE.md「絶対ルール」）。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use sweeper_core::NormalizedPath;
use sweeper_fixtures::{Options, generate};
use sweeper_guard::{Guard, ProtectKind, ProtectionSet, Verdict};
use sweeper_journal::{EntryResult, Journal, Method};

use crate::executor::{Action, Outcome, PlanItem, Skip, execute, recover};
use crate::quarantine::{Location, QuarantineStore, RestoreInfo};
use crate::*;

/// 一時フォルダの実体パス（\\?\ なし）。
fn real(p: &Path) -> PathBuf {
    let c = fs::canonicalize(p).unwrap();
    PathBuf::from(c.to_str().unwrap().trim_start_matches(r"\\?\"))
}

fn guard(protected: &[&Path]) -> Guard {
    Guard::new(ProtectionSet {
        default_dirs: protected
            .iter()
            .map(|p| {
                (
                    NormalizedPath::new(p.to_str().unwrap()).unwrap(),
                    ProtectKind::UserFolder,
                )
            })
            .collect(),
        ..Default::default()
    })
}

fn guarded(g: &Guard, p: &Path) -> GuardedPath {
    match g.check(p.to_str().unwrap()) {
        Verdict::Allow(x) => x,
        Verdict::Deny(r) => panic!("{} が拒否された: {r}", p.display()),
    }
}

fn plan_item(g: &Guard, p: &Path, action: Action) -> PlanItem {
    let gp = guarded(g, p);
    PlanItem {
        path: gp.path().as_str().to_owned(),
        action,
        expected: *gp.identity(),
        alloc: gp.identity().alloc,
        requires_closed: vec![],
        reboot_ok: false,
        source: "test".into(),
        dup_allowed: vec![],
    }
}

fn hash(p: &Path) -> blake3::Hash {
    blake3::hash(&fs::read(p).unwrap())
}

fn old_file(p: &Path, size: usize, days: u64) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, vec![7u8; size]).unwrap();
    let f = fs::File::options().write(true).open(p).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(days * 86400))
        .unwrap();
}

fn filetime_hours_ago(h: u64) -> i64 {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap();
    (now.as_nanos() / 100) as i64 + 116_444_736_000_000_000 - (h as i64) * 36_000_000_000
}

fn mklink_j(link: &Path, target: &Path) {
    let ok = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(ok);
}

#[test]
fn delete_contents_respects_age_and_keeps_folder() {
    let d = tempfile::tempdir().unwrap();
    let root = real(d.path());
    let cache = root.join("Temp");
    old_file(&cache.join("old.tmp"), 5000, 3);
    old_file(&cache.join("sub").join("old2.tmp"), 100, 3);
    fs::write(cache.join("new.tmp"), b"fresh").unwrap();
    let g = guard(&[]);
    let r = delete_contents(&guarded(&g, &cache), Some(filetime_hours_ago(24)), &g);
    assert_eq!(r.files, 2);
    assert_eq!(r.dirs, 1, "空になったサブフォルダは消える");
    assert!(cache.is_dir(), "フォルダ自体は残す");
    assert!(cache.join("new.tmp").is_file(), "新しいファイルは残す");
    assert!(!cache.join("old.tmp").exists());
    assert_eq!(r.skipped, 1);
    assert_eq!(r.skipped_examples[0].1, SkipReason::TooNew);
}

#[test]
fn junction_inside_cache_is_removed_but_target_is_untouched() {
    let d = tempfile::tempdir().unwrap();
    let root = real(d.path());
    let docs = root.join("Documents");
    fs::create_dir_all(&docs).unwrap();
    fs::write(docs.join("契約書.pdf"), b"important").unwrap();
    let before = hash(&docs.join("契約書.pdf"));
    let cache = root.join("Cache");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("a.bin"), b"x").unwrap();
    mklink_j(&cache.join("link-to-docs"), &docs);

    let g = guard(&[&docs]);
    let r = delete_contents(&guarded(&g, &cache), None, &g);
    assert_eq!(r.files, 2, "ファイル 1 件＋リンク 1 件");
    assert!(!cache.join("link-to-docs").exists(), "リンクは消える");
    assert_eq!(hash(&docs.join("契約書.pdf")), before, "リンク先は無傷");

    // フォルダごと消す場合も同じ
    let cache2 = root.join("Cache2");
    fs::create_dir_all(&cache2).unwrap();
    mklink_j(&cache2.join("j"), &docs);
    let r = delete(&guarded(&g, &cache2), &g);
    assert!(!cache2.exists());
    assert_eq!(r.dirs, 1);
    assert_eq!(hash(&docs.join("契約書.pdf")), before);
}

#[test]
fn files_in_use_are_skipped_and_the_rest_continues() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = tempfile::tempdir().unwrap();
    let root = real(d.path());
    let cache = root.join("Cache");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("locked.bin"), b"locked").unwrap();
    fs::write(cache.join("free.bin"), b"free").unwrap();
    // 共有なしで開いておく（削除不可）
    let _hold = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(cache.join("locked.bin"))
        .unwrap();
    let g = guard(&[]);
    let r = delete_contents(&guarded(&g, &cache), None, &g);
    assert_eq!(r.files, 1);
    assert_eq!(r.skipped, 1);
    assert_eq!(r.skipped_examples[0].1, SkipReason::InUse);
    assert!(cache.join("locked.bin").exists());
}

#[test]
fn identity_check_detects_changes() {
    let d = tempfile::tempdir().unwrap();
    let root = real(d.path());
    let f = root.join("a.bin");
    fs::write(&f, b"one").unwrap();
    let g = guard(&[]);
    let before = *guarded(&g, &f).identity();
    assert!(verify_identity(&before, &before).is_ok());
    fs::write(&f, b"one-two").unwrap();
    let after = *guarded(&g, &f).identity();
    assert_eq!(verify_identity(&before, &after), Err(Changed::Modified));
    let mut other = after;
    other.file_id += 1;
    assert_eq!(verify_identity(&after, &other), Err(Changed::Replaced));
}

#[test]
fn executor_revalidates_and_journals_every_item() {
    let d = tempfile::tempdir().unwrap();
    let root = real(d.path());
    let docs = root.join("Docs");
    old_file(&docs.join("plan.xlsx"), 10, 1);
    old_file(&root.join("cache").join("a.bin"), 8000, 1);
    old_file(&root.join("changed.bin"), 10, 1);
    old_file(&root.join("app-cache").join("x"), 10, 1);

    // 計画時はガードなしで作り、実行時は Docs を保護するガードで再検証する（保護の追加を想定）
    let open = guard(&[]);
    let items = vec![
        plan_item(
            &open,
            &root.join("cache"),
            Action::DeleteContents { cutoff: None },
        ),
        plan_item(&open, &docs.join("plan.xlsx"), Action::Delete),
        plan_item(&open, &root.join("changed.bin"), Action::Delete),
        PlanItem {
            requires_closed: vec![
                std::env::current_exe()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            ],
            ..plan_item(
                &open,
                &root.join("app-cache"),
                Action::DeleteContents { cutoff: None },
            )
        },
    ];
    fs::write(root.join("changed.bin"), b"modified after plan").unwrap();

    let strict = guard(&[&docs]);
    let j = Journal::open_in_memory().unwrap();
    let store = QuarantineStore::new(Location::Fixed(root.join("q")), false);
    let mut seen = Vec::new();
    let sum = execute(&items, &strict, &j, &store, &AtomicBool::new(false), |p| {
        seen.push(p.outcome)
    })
    .unwrap();

    assert!(matches!(seen[0], Outcome::Done { freed, .. } if freed >= 8000));
    assert!(matches!(
        &seen[1],
        Outcome::Skipped {
            reason: Skip::Denied { .. }
        }
    ));
    assert!(matches!(
        &seen[2],
        Outcome::Skipped {
            reason: Skip::Changed {
                what: Changed::Modified
            }
        }
    ));
    assert!(matches!(
        &seen[3],
        Outcome::Skipped {
            reason: Skip::AppRunning { .. }
        }
    ));
    assert!(docs.join("plan.xlsx").is_file(), "保護されたファイルは残る");
    assert!(root.join("changed.bin").is_file(), "変わったファイルは残る");
    assert_eq!((sum.done, sum.skipped), (1, 3));
    let entries = j
        .entries(&sweeper_journal::OperationId(sum.operation_id.clone()))
        .unwrap();
    assert_eq!(entries.len(), 4);
    assert!(entries.iter().all(|e| e.result != EntryResult::Pending));
}

#[test]
fn duplicate_allowance_applies_to_quarantine_only() {
    // 保護フォルダ内の重複：許可フォルダ付きの隔離は通り、同じ許可でも完全削除は拒否される（ADR-0010）
    let d = tempfile::tempdir().unwrap();
    let root = real(d.path());
    let photos = root.join("Photos");
    fs::create_dir_all(&photos).unwrap();
    let a = photos.join("a.jpg");
    let b = photos.join("b.jpg");
    fs::write(&a, b"same").unwrap();
    fs::write(&b, b"same").unwrap();
    let g = guard(&[&photos]);
    let allowed = NormalizedPath::new(photos.to_str().unwrap()).unwrap();
    let item = |p: &Path, action: Action| {
        let Verdict::Allow(gp) =
            g.check_duplicate(p.to_str().unwrap(), std::slice::from_ref(&allowed))
        else {
            panic!("許可フォルダ内は計画できる");
        };
        PlanItem {
            path: gp.path().as_str().to_owned(),
            action,
            expected: *gp.identity(),
            alloc: gp.identity().alloc,
            requires_closed: vec![],
            reboot_ok: false,
            source: "duplicate".into(),
            dup_allowed: vec![allowed.as_str().to_owned()],
        }
    };
    let j = Journal::open_in_memory().unwrap();
    let store = QuarantineStore::new(Location::Fixed(root.join("q")), false);
    let mut outcomes = Vec::new();
    execute(
        &[item(&a, Action::Quarantine), item(&b, Action::Delete)],
        &g,
        &j,
        &store,
        &AtomicBool::new(false),
        |p| outcomes.push(p.outcome),
    )
    .unwrap();
    assert!(
        matches!(outcomes[0], Outcome::Quarantined { .. }),
        "{outcomes:?}"
    );
    assert!(
        matches!(
            &outcomes[1],
            Outcome::Skipped {
                reason: Skip::Denied { .. }
            }
        ),
        "{outcomes:?}"
    );
    assert!(!a.exists());
    assert!(b.is_file(), "完全削除には許可が効かない");
}

#[test]
fn quarantine_then_restore_preserves_hash_acl_and_times() {
    let d = tempfile::tempdir().unwrap();
    let root = real(d.path());
    let f = root.join("Downloads").join("old-installer.exe");
    old_file(&f, 123_456, 200);
    let dir = root.join("Downloads").join("unzipped");
    old_file(&dir.join("readme.txt"), 50, 200);
    // 独自の ACL（継承を切って Everyone フルコントロール）を付けておく
    sweeper_core::acl::set_dacl_sddl(&f, "D:(A;;FA;;;WD)(A;;FA;;;SY)", true).unwrap();
    let before_hash = hash(&f);
    let before_meta = fs::metadata(&f).unwrap();
    let before_sddl = sweeper_core::acl::get_dacl_sddl(&f).unwrap();

    let g = guard(&[]);
    let j = Journal::open_in_memory().unwrap();
    let store = QuarantineStore::new(Location::Fixed(root.join("q")), false);
    let items = vec![
        plan_item(&g, &f, Action::Quarantine),
        plan_item(&g, &dir, Action::Quarantine),
    ];
    let sum = execute(&items, &g, &j, &store, &AtomicBool::new(false), |_| {}).unwrap();
    assert_eq!(sum.quarantined, 2);
    assert!(!f.exists() && !dir.exists());

    let q = j
        .entries_with(Method::Quarantine, EntryResult::Done)
        .unwrap();
    assert_eq!(q.len(), 2);
    for e in &q {
        let info: RestoreInfo = serde_json::from_str(e.restore_info.as_deref().unwrap()).unwrap();
        assert!(Path::new(&info.stored).exists());
        store.restore(&info).unwrap();
    }
    assert_eq!(hash(&f), before_hash);
    assert_eq!(sweeper_core::acl::get_dacl_sddl(&f).unwrap(), before_sddl);
    let after = fs::metadata(&f).unwrap();
    assert_eq!(after.modified().unwrap(), before_meta.modified().unwrap());
    assert_eq!(after.created().unwrap(), before_meta.created().unwrap());
    assert!(dir.join("readme.txt").is_file());
}

#[test]
fn restore_refuses_to_overwrite_and_purge_deletes() {
    let d = tempfile::tempdir().unwrap();
    let root = real(d.path());
    let f = root.join("a.bin");
    fs::write(&f, b"original").unwrap();
    let g = guard(&[]);
    let store = QuarantineStore::new(Location::Fixed(root.join("q")), false);
    let info = store.quarantine(&guarded(&g, &f), "op1", 1).unwrap();
    fs::write(&f, b"new file with same name").unwrap();
    assert!(matches!(
        store.restore(&info),
        Err(QuarantineError::Conflict(_))
    ));
    assert_eq!(
        fs::read(&f).unwrap(),
        b"new file with same name",
        "上書きしない"
    );
    let r = store.purge(&info).unwrap();
    assert_eq!(r.files, 1);
    assert!(!Path::new(&info.stored).exists());
    assert!(
        !root.join("q").join("op1").exists(),
        "空の記録フォルダも片付く"
    );
}

#[test]
fn tampered_restore_records_cannot_touch_outside_quarantine() {
    let d = tempfile::tempdir().unwrap();
    let root = real(d.path());
    let victim = root.join("victim.txt");
    fs::write(&victim, b"keep me").unwrap();
    let store = QuarantineStore::new(Location::Fixed(root.join("q")), false);
    let forged = RestoreInfo {
        original: root.join("x").display().to_string(),
        stored: victim.display().to_string(),
        sddl: "D:".into(),
        created: 0,
        modified: 0,
        accessed: 0,
        attributes: 0,
        is_dir: false,
        size: 0,
        alloc: 0,
        quarantined_at: 0,
    };
    assert!(matches!(
        store.purge(&forged),
        Err(QuarantineError::BadRecord(_))
    ));
    assert!(matches!(
        store.restore(&forged),
        Err(QuarantineError::BadRecord(_))
    ));
    assert!(victim.is_file());
}

#[test]
fn recovery_resolves_pending_entries() {
    let d = tempfile::tempdir().unwrap();
    let root = real(d.path());
    let store = QuarantineStore::new(Location::Fixed(root.join("q")), false);
    let g = guard(&[]);
    let j = Journal::open_in_memory().unwrap();
    let op = j
        .begin_operation(sweeper_journal::OperationKind::Cleanup)
        .unwrap();
    fn new(t: &str, m: Method) -> sweeper_journal::NewEntry<'_> {
        sweeper_journal::NewEntry {
            target: t,
            target_kind: sweeper_journal::TargetKind::File,
            method: m,
            size_bytes: None,
            alloc_bytes: None,
            file_id: None,
        }
    }
    // 1) 隔離の途中で停止：記録は書いたが移動済み
    let moved = root.join("moved.bin");
    fs::write(&moved, b"m").unwrap();
    let e1 = j
        .add_entry(&op, &new(moved.to_str().unwrap(), Method::Quarantine))
        .unwrap();
    let info = store.prepare(&guarded(&g, &moved), &op.0, e1).unwrap();
    j.set_entry_result(
        e1,
        EntryResult::Pending,
        None,
        Some(&serde_json::to_string(&info).unwrap()),
    )
    .unwrap();
    store.commit(&guarded(&g, &moved), &info).unwrap();
    // 2) 削除の前に停止：元のまま
    let kept = root.join("kept.bin");
    fs::write(&kept, b"k").unwrap();
    let e2 = j
        .add_entry(&op, &new(kept.to_str().unwrap(), Method::Delete))
        .unwrap();

    // 3) フォルダの削除の途中で停止：フォルダは残っているが、中身が減っている可能性がある
    let half = root.join("half");
    fs::create_dir(&half).unwrap();
    let e3 = j
        .add_entry(
            &op,
            &sweeper_journal::NewEntry {
                target_kind: sweeper_journal::TargetKind::Dir,
                ..new(half.to_str().unwrap(), Method::Delete)
            },
        )
        .unwrap();

    assert_eq!(recover(&j, &store).unwrap(), 3);
    assert_eq!(j.entry(e1).unwrap().unwrap().result, EntryResult::Done);
    let r2 = j.entry(e2).unwrap().unwrap();
    assert_eq!(r2.result, EntryResult::Skipped);
    assert_eq!(r2.reason.as_deref(), Some("中断（処理前に停止）"));
    let r3 = j.entry(e3).unwrap().unwrap();
    assert_eq!(r3.result, EntryResult::Skipped);
    assert!(r3.reason.unwrap().contains("一部は削除済みの可能性"));
    assert!(j.unfinished_operations().unwrap().is_empty());
}

#[test]
fn cleaning_all_fixture_caches_never_touches_protected_files() {
    let d = tempfile::tempdir().unwrap();
    let out = d.path().join("tree");
    let m = generate(
        &out,
        &Options {
            bulk_files: 200,
            ..Default::default()
        },
    )
    .unwrap();
    let out = real(&out);
    let hashes: Vec<_> = m.protected.iter().map(|p| (p.clone(), hash(p))).collect();
    // 個人フォルダとプロファイルを守るガード（P2 の既定と同じ構成）
    let g = Guard::new(ProtectionSet {
        profiles_roots: vec![NormalizedPath::new(out.join("Users").to_str().unwrap()).unwrap()],
        ..Default::default()
    });
    let mut items: Vec<PlanItem> = m
        .caches
        .iter()
        .chain(&m.dev_caches)
        .map(|c| plan_item(&g, &real(c), Action::DeleteContents { cutoff: None }))
        .collect();
    // わざと保護対象も混ぜる（画面のバグを想定）→ 計画時点で拒否されるので、強引に作った計画も実行時に拒否される
    // （Login Data などはガードではなく「ルールが対象にしない」ことで守られるので、ここでは混ぜない）
    let guard_protected = m.protected.iter().filter(|p| {
        let s = p.to_string_lossy();
        ["\\Desktop\\", "\\Documents\\", "\\Pictures\\", "\\source\\"]
            .iter()
            .any(|k| s.contains(k))
    });
    for p in guard_protected {
        let gp = guard(&[]).check(p.to_str().unwrap());
        if let Verdict::Allow(gp) = gp {
            items.push(PlanItem {
                path: gp.path().as_str().to_owned(),
                action: Action::Delete,
                expected: *gp.identity(),
                alloc: 0,
                requires_closed: vec![],
                reboot_ok: false,
                source: "bug".into(),
                dup_allowed: vec![],
            });
        }
    }
    let j = Journal::open_in_memory().unwrap();
    let store = QuarantineStore::new(Location::Fixed(out.join("q")), false);
    let sum = execute(&items, &g, &j, &store, &AtomicBool::new(false), |_| {}).unwrap();
    assert!(sum.done >= m.caches.len());
    for (p, h) in hashes {
        assert!(p.is_file(), "{} が消えた", p.display());
        assert_eq!(hash(&p), h, "{} が変わった", p.display());
    }
    // ジャンクションの先（Documents）も無傷
    for (link, target) in &m.junctions {
        assert!(target.is_dir());
        let _ = link;
    }
}

#[test]
fn reboot_delete_requires_admin() {
    let d = tempfile::tempdir().unwrap();
    let root = real(d.path());
    let f = root.join("thumbcache_1.db");
    fs::write(&f, b"x").unwrap();
    let r = delete_on_reboot(&guarded(&guard(&[]), &f));
    if sweeper_core::env::is_elevated().unwrap_or(false) {
        r.unwrap();
    } else {
        assert!(r.is_err(), "非管理者では予約できない");
    }
    assert!(f.exists(), "今は消えない");
}

#[test]
fn git_checkout_inside_cleaned_folder_is_kept() {
    // レビュー指摘：%TEMP% の中にある Git リポジトリは、%TEMP% の中身の削除でも残す
    let d = tempfile::tempdir().unwrap();
    let root = real(d.path());
    let temp = root.join("Temp");
    old_file(&temp.join("junk.tmp"), 100, 3);
    let repo = temp.join("checkout");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::write(repo.join(".git").join("HEAD"), b"ref: refs/heads/main\n").unwrap();
    old_file(&repo.join("src").join("main.rs"), 50, 3);
    let g = guard(&[]);
    let r = delete_contents(&guarded(&g, &temp), None, &g);
    assert!(!temp.join("junk.tmp").exists());
    assert!(
        repo.join("src").join("main.rs").is_file(),
        "リポジトリの中身は残る"
    );
    assert!(
        r.skipped_examples
            .iter()
            .any(|(_, why)| *why == SkipReason::Protected)
    );
}

#[test]
fn quarantined_directory_records_subtree_allocation() {
    let d = tempfile::tempdir().unwrap();
    let root = real(d.path());
    let dir = root.join("big");
    old_file(&dir.join("a.bin"), 300_000, 1);
    let g = guard(&[]);
    let store = QuarantineStore::new(Location::Fixed(root.join("q")), false);
    let info = store.quarantine(&guarded(&g, &dir), "op", 1).unwrap();
    assert!(info.alloc >= 300_000, "{}", info.alloc);
}

#[test]
fn interrupted_system_operations_are_marked_unknown() {
    // レビュー指摘：実行前に記録したシステム操作が中断したら「完了」ではなく「結果不明」にする
    let d = tempfile::tempdir().unwrap();
    let store = QuarantineStore::new(Location::Fixed(real(d.path()).join("q")), false);
    let j = Journal::open_in_memory().unwrap();
    let op = j
        .begin_operation(sweeper_journal::OperationKind::System)
        .unwrap();
    let e = j
        .add_entry(
            &op,
            &sweeper_journal::NewEntry {
                target: "powercfg hibernate Off",
                target_kind: sweeper_journal::TargetKind::Setting,
                method: Method::Setting,
                size_bytes: None,
                alloc_bytes: None,
                file_id: None,
            },
        )
        .unwrap();
    recover(&j, &store).unwrap();
    assert_eq!(j.entry(e).unwrap().unwrap().result, EntryResult::Failed);
}

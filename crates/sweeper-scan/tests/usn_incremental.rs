//! USN 差分更新の結果がフルスキャンと一致すること。管理者のときだけ実行する（CI は管理者）。
//! 変更はすべて tempdir の中で行う。削除・移動は tempfile クレート（Drop と persist）に任せ、
//! このクレートからファイル削除 API を直接呼ばない（CLAUDE.md）。

use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use sweeper_core::NormalizedPath;
use sweeper_core::env::is_elevated;
use sweeper_index::IndexMeta;
use sweeper_scan::Scan;
use sweeper_scan::usn::{Outcome, apply_changes, query_journal};

#[test]
fn incremental_update_matches_full_rescan() {
    if !is_elevated().unwrap_or(false) {
        eprintln!("管理者ではないので USN のテストを飛ばす");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    fs::create_dir(root.join("keep")).unwrap();
    fs::write(root.join("keep").join("a.txt"), vec![1u8; 10_000]).unwrap();
    let mut old = tempfile::NamedTempFile::new_in(&root).unwrap();
    std::io::Write::write_all(&mut old, &[2u8; 5_000]).unwrap();
    let mut mover = tempfile::NamedTempFile::new_in(root.join("keep")).unwrap();
    std::io::Write::write_all(&mut mover, &[5u8; 3_000]).unwrap();
    fs::write(root.join("grow.bin"), vec![3u8; 100]).unwrap();
    let norm = NormalizedPath::new(root.to_str().unwrap()).unwrap();

    let Some(state) = query_journal(&norm).unwrap() else {
        eprintln!("USN ジャーナルが無効なので飛ばす");
        return;
    };
    let scan = Scan::new(norm.clone());
    scan.run();
    let mut ix = scan.index().read().unwrap().clone();
    let meta = IndexMeta {
        volume_serial: 0,
        journal_id: state.journal_id,
        next_usn: state.next_usn,
        saved_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
    };

    // 変更：作成・削除・改名・移動・サイズ変更・フォルダ作成
    drop(old); // 削除
    fs::create_dir(root.join("new")).unwrap();
    fs::write(root.join("new").join("b.bin"), vec![4u8; 70_000]).unwrap();
    mover.persist(root.join("new").join("moved.bin")).unwrap(); // 別フォルダへの移動と改名
    fs::write(root.join("grow.bin"), vec![3u8; 200_000]).unwrap(); // サイズ変更

    match apply_changes(&mut ix, &meta).unwrap() {
        Outcome::Applied { changes, .. } => assert!(changes > 0),
        Outcome::NeedsFullScan(r) => panic!("差分で済むはず: {r}"),
    }
    let fresh = Scan::new(norm);
    fresh.run();
    let f = fresh.index().read().unwrap();
    assert_eq!(ix.totals().files, f.totals().files);
    assert_eq!(ix.totals().dirs, f.totals().dirs);
    assert_eq!(ix.totals().size, f.totals().size);
    let names = |i: &sweeper_index::Index| {
        let mut v: Vec<String> = i
            .children(sweeper_index::ROOT)
            .map(|c| i.name(c).to_owned())
            .collect();
        v.sort();
        v
    };
    assert_eq!(names(&ix), names(&f));
}

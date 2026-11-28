//! MFT 直読みと通常走査の等価性（PLAN.md「テスト計画」）。
//!
//! 管理者でないと MFT を読めないので、非管理者では何もせずに成功する（CI は管理者で実行される）。
//! テスト用ツリーを一時フォルダ（＝システムドライブ）に作り、ドライブ全体の MFT スキャン結果から
//! そのフォルダの部分木を取り出して、通常走査の結果と比べる。

use std::sync::atomic::{AtomicBool, AtomicU64};
use std::time::Duration;

use sweeper_core::NormalizedPath;
use sweeper_core::env::is_elevated;
use sweeper_fixtures::{Options, generate};
use sweeper_index::{Index, NodeId, ROOT, Totals};
use sweeper_scan::Scan;
use sweeper_scan::mft::{MftProgress, scan_volume};

fn find(ix: &Index, names: &[String]) -> Option<NodeId> {
    let mut cur = ROOT;
    for n in names {
        cur = ix
            .children(cur)
            .find(|&c| ix.name(c).eq_ignore_ascii_case(n))?;
    }
    Some(cur)
}

#[test]
fn mft_matches_normal_scan_on_fixture_tree() {
    if !is_elevated().unwrap_or(false) {
        eprintln!("管理者ではないので MFT の等価性テストを飛ばす");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("tree");
    generate(
        &out,
        &Options {
            bulk_files: 3000,
            ..Default::default()
        },
    )
    .unwrap();
    // 実体パス（8.3 名を含まない）に直す
    let out = std::fs::canonicalize(&out).unwrap();
    let norm = NormalizedPath::new(out.to_str().unwrap()).unwrap();
    let drive = NormalizedPath::new(norm.root()).unwrap();
    let names: Vec<String> = norm.components().map(str::to_owned).collect();

    let walk = Scan::new(norm.clone());
    let walk_summary = walk.run();
    let w = walk_summary.totals;

    // MFT はディスク上の内容を読むので、遅延書き込みが反映されるまで少し待つことがある
    let mut last: Option<Totals> = None;
    for _ in 0..20 {
        let ix = scan_volume(
            &drive,
            &MftProgress {
                records: &AtomicU64::new(0),
                cancel: &AtomicBool::new(false),
            },
        )
        .expect("MFT を読める");
        if let Some(id) = find(&ix, &names) {
            let m = ix.totals_of(id);
            if m.files == w.files && m.size == w.size && m.dirs == w.dirs {
                return;
            }
            last = Some(m);
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    panic!("MFT と通常走査が一致しない: mft={last:?} walk={w:?}");
}

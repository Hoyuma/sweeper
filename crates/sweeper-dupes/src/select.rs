//! 重複グループからどれを消すかの選択。**グループ内の全部を選ぶことはできない（必ず 1 つ残す）**。

use serde::{Deserialize, Serialize};

use crate::DupGroup;

/// 自動選択の軸（PLAN.md「自動選択の軸」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Strategy {
    /// 保護フォルダ内のものを残す
    KeepProtected,
    /// いちばん古いものを残す
    KeepOldest,
    /// ダウンロード内のものを消す
    DeleteDownloads,
}

/// 消すものに true を付ける。どの軸でも必ず 1 つは false（残す）になる。
pub fn auto_select(g: &DupGroup, s: Strategy) -> Vec<bool> {
    let n = g.files.len();
    if n < 2 {
        return vec![false; n];
    }
    // 残すもの（keep）を 1 つ決めてから、軸に応じて消すものを選ぶ
    let oldest = (0..n)
        .min_by_key(|&i| {
            (
                g.files[i].modified.unwrap_or(i64::MAX),
                g.files[i].path.len(),
            )
        })
        .unwrap_or(0);
    let mut sel = match s {
        Strategy::KeepProtected => {
            let keep = (0..n).find(|&i| g.files[i].protected).unwrap_or(oldest);
            // 保護フォルダ内のものは自動では選ばない
            (0..n)
                .map(|i| i != keep && !g.files[i].protected)
                .collect::<Vec<_>>()
        }
        Strategy::KeepOldest => (0..n).map(|i| i != oldest).collect(),
        Strategy::DeleteDownloads => (0..n).map(|i| g.files[i].in_downloads).collect(),
    };
    // 保護フォルダ内のものはどの軸でも自動では選ばない
    for (i, f) in g.files.iter().enumerate() {
        if f.protected {
            sel[i] = false;
        }
    }
    // 全部が選ばれていたら、いちばん古いものを残す
    if sel.iter().all(|&x| x) {
        sel[oldest] = false;
    }
    sel
}

/// 選択が許されるか（少なくとも 1 つ残っているか）。画面と実行計画の両方で確かめる。
pub fn validate_selection(group_size: usize, selected: usize) -> bool {
    group_size >= 2 && selected < group_size
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DupFile;

    fn g(files: &[(&str, i64, bool, bool)]) -> DupGroup {
        DupGroup {
            hash: "h".into(),
            size: 10,
            wasted: 10 * (files.len() as u64 - 1),
            files: files
                .iter()
                .map(|(p, m, prot, dl)| DupFile {
                    path: (*p).into(),
                    modified: Some(*m),
                    protected: *prot,
                    allowed: false,
                    in_downloads: *dl,
                })
                .collect(),
        }
    }

    #[test]
    fn strategies() {
        let x = g(&[
            ("docs/a", 3, true, false),
            ("dl/a1", 1, false, true),
            ("dl/a2", 2, false, true),
        ]);
        assert_eq!(
            auto_select(&x, Strategy::KeepProtected),
            vec![false, true, true]
        );
        // いちばん古いものは dl/a1。ただし保護フォルダ内は自動では選ばない
        assert_eq!(
            auto_select(&x, Strategy::KeepOldest),
            vec![false, false, true]
        );
        assert_eq!(
            auto_select(&x, Strategy::DeleteDownloads),
            vec![false, true, true]
        );
    }

    #[test]
    fn never_selects_the_whole_group() {
        // 全部ダウンロード内でも 1 つ（いちばん古い）は残る
        let all_dl = g(&[
            ("dl/1", 5, false, true),
            ("dl/2", 1, false, true),
            ("dl/3", 9, false, true),
        ]);
        for s in [
            Strategy::KeepProtected,
            Strategy::KeepOldest,
            Strategy::DeleteDownloads,
        ] {
            let sel = auto_select(&all_dl, s);
            assert!(sel.iter().any(|&x| !x), "{s:?} で全部選ばれた");
            assert!(validate_selection(3, sel.iter().filter(|&&x| x).count()));
        }
        assert!(
            !auto_select(&all_dl, Strategy::DeleteDownloads)[1],
            "いちばん古いものが残る"
        );
        assert!(!validate_selection(3, 3));
        assert!(
            !validate_selection(1, 0),
            "1 件だけのグループは重複ではない"
        );
    }

    #[test]
    fn exhaustive_small_groups_always_keep_one() {
        // 2〜5 件の全ての属性の組み合わせで、どの軸でも少なくとも 1 つ残る
        for n in 2..=5usize {
            for mask in 0..(1u32 << (2 * n)) {
                let files: Vec<(String, i64, bool, bool)> = (0..n)
                    .map(|i| {
                        (
                            format!("f{i}"),
                            (i as i64 * 7) % 3,
                            mask >> (2 * i) & 1 == 1,
                            mask >> (2 * i + 1) & 1 == 1,
                        )
                    })
                    .collect();
                let refs: Vec<(&str, i64, bool, bool)> = files
                    .iter()
                    .map(|(p, m, a, b)| (p.as_str(), *m, *a, *b))
                    .collect();
                let grp = g(&refs);
                for s in [
                    Strategy::KeepProtected,
                    Strategy::KeepOldest,
                    Strategy::DeleteDownloads,
                ] {
                    let sel = auto_select(&grp, s);
                    assert!(sel.iter().any(|&x| !x));
                    // 保護フォルダ内のものは選ばれない
                    assert!(
                        grp.files
                            .iter()
                            .zip(&sel)
                            .all(|(f, &x)| !(f.protected && x))
                    );
                }
            }
        }
    }
}

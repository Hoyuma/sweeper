//! ツリーの変更（USN 差分の適用、片付け後の即時反映）。
//!
//! どの操作も祖先の合計を正しく保つ。外したノードはアリーナに残るが、`REMOVED` を付けて
//! 親との連結を切るので、クエリや検索からは辿れない。

use crate::{Index, NONE, NodeId, ROOT, Totals, flags};

impl Index {
    /// ノードが祖先の合計に寄与している量（ハードリンクの 2 本目は 0）。
    fn contribution(&self, id: NodeId) -> Totals {
        let n = &self.nodes[id as usize];
        if n.flags & flags::DIR != 0 {
            Totals {
                size: n.size,
                alloc: n.alloc,
                cloud: n.cloud,
                files: n.files,
                dirs: n.dirs + 1,
            }
        } else if n.flags & flags::HARDLINK_DUP != 0 {
            Totals::default()
        } else {
            Totals {
                size: n.size,
                alloc: n.alloc,
                cloud: n.cloud,
                files: 1,
                dirs: 0,
            }
        }
    }

    /// `from` から上の祖先すべてに `t` を足す（`sub` なら引く）。
    fn apply_to_ancestors(&mut self, from: NodeId, t: Totals, sub: bool) {
        let mut cur = from;
        while cur != NONE {
            let n = &mut self.nodes[cur as usize];
            if sub {
                n.size = n.size.saturating_sub(t.size);
                n.alloc = n.alloc.saturating_sub(t.alloc);
                n.cloud = n.cloud.saturating_sub(t.cloud);
                n.files = n.files.saturating_sub(t.files);
                n.dirs = n.dirs.saturating_sub(t.dirs);
            } else {
                n.size += t.size;
                n.alloc += t.alloc;
                n.cloud += t.cloud;
                n.files += t.files;
                n.dirs += t.dirs;
            }
            cur = n.parent;
        }
    }

    /// 親の子リストから外す。
    fn unlink(&mut self, id: NodeId) {
        let parent = self.nodes[id as usize].parent;
        if parent == NONE {
            return;
        }
        let next = self.nodes[id as usize].next_sibling;
        if self.nodes[parent as usize].first_child == id {
            self.nodes[parent as usize].first_child = next;
        } else {
            let mut cur = self.nodes[parent as usize].first_child;
            while cur != NONE {
                if self.nodes[cur as usize].next_sibling == id {
                    self.nodes[cur as usize].next_sibling = next;
                    break;
                }
                cur = self.nodes[cur as usize].next_sibling;
            }
        }
        self.nodes[id as usize].next_sibling = NONE;
    }

    /// ノード（とその配下）をツリーから外す。ルートは外せない。外したら true。
    pub fn remove(&mut self, id: NodeId) -> bool {
        if id == ROOT || !self.is_live(id) {
            return false;
        }
        let t = self.contribution(id);
        let parent = self.nodes[id as usize].parent;
        self.apply_to_ancestors(parent, t, true);
        self.unlink(id);
        let n = &mut self.nodes[id as usize];
        n.parent = NONE;
        n.flags |= flags::REMOVED;
        if let Some(map) = self.frn_map.as_mut() {
            let frn = self.frns[id as usize];
            if let Some(v) = map.get_mut(&frn) {
                v.retain(|&x| x != id);
            }
        }
        true
    }

    /// ノードを別の親へ移し、名前を変える（同じ親なら改名だけ）。
    pub fn move_node(&mut self, id: NodeId, new_parent: NodeId, new_name: &str) -> bool {
        if id == ROOT
            || !self.is_live(id)
            || !self.is_live(new_parent)
            || self.nodes[new_parent as usize].flags & flags::DIR == 0
            || new_parent == id
            || self.is_descendant(new_parent, id)
        {
            return false;
        }
        if self.name(id) != new_name {
            let off = u32::try_from(self.names.len()).expect("名前プールが 4GB を超えた");
            let Ok(len) = u16::try_from(new_name.len()) else {
                return false;
            };
            self.names.push_str(new_name);
            let n = &mut self.nodes[id as usize];
            n.name_off = off;
            n.name_len = len;
        }
        let old_parent = self.nodes[id as usize].parent;
        if old_parent == new_parent {
            return true;
        }
        let t = self.contribution(id);
        self.apply_to_ancestors(old_parent, t, true);
        self.unlink(id);
        let first = self.nodes[new_parent as usize].first_child;
        let n = &mut self.nodes[id as usize];
        n.parent = new_parent;
        n.next_sibling = first;
        self.nodes[new_parent as usize].first_child = id;
        self.apply_to_ancestors(new_parent, t, false);
        true
    }

    /// ファイルのサイズ等を更新する（ディレクトリには使わない）。
    pub fn update_file(
        &mut self,
        id: NodeId,
        size: u64,
        alloc: u64,
        modified: i64,
        placeholder: bool,
    ) -> bool {
        if !self.is_live(id) || self.nodes[id as usize].flags & flags::DIR != 0 {
            return false;
        }
        let parent = self.nodes[id as usize].parent;
        let before = self.contribution(id);
        {
            let n = &mut self.nodes[id as usize];
            if placeholder {
                n.flags |= flags::PLACEHOLDER;
                n.size = 0;
                n.cloud = size;
            } else {
                n.flags &= !flags::PLACEHOLDER;
                n.size = size;
                n.cloud = 0;
            }
            n.alloc = alloc;
            n.modified = modified;
        }
        let after = self.contribution(id);
        self.apply_to_ancestors(parent, before, true);
        self.apply_to_ancestors(parent, after, false);
        true
    }

    /// ツリーにつながっている（外されていない）ノードか。
    pub fn is_live(&self, id: NodeId) -> bool {
        if !self.contains(id) {
            return false;
        }
        let mut cur = id;
        loop {
            let n = &self.nodes[cur as usize];
            if n.flags & flags::REMOVED != 0 {
                return false;
            }
            if cur == ROOT {
                return true;
            }
            if n.parent == NONE {
                return false;
            }
            cur = n.parent;
        }
    }

    /// 絶対パスからノードを探す（大小文字無視）。ツリーの外なら `None`。
    pub fn find_path(&self, p: &sweeper_core::NormalizedPath) -> Option<NodeId> {
        if !p.starts_with(&self.root_path) {
            return None;
        }
        let skip = self.root_path.components().count();
        let mut cur = ROOT;
        for comp in p.components().skip(skip) {
            let up = comp.to_lowercase();
            cur = self
                .children(cur)
                .find(|&c| self.name(c).to_lowercase() == up)?;
        }
        Some(cur)
    }

    /// フォルダの中身を、別に走査した結果（`fresh` のルート直下）で置き換える（中身の削除後の即時反映）。
    pub fn replace_contents(&mut self, dir: NodeId, fresh: &Index) -> bool {
        if !self.is_live(dir) || self.nodes[dir as usize].flags & flags::DIR == 0 {
            return false;
        }
        let old: Vec<NodeId> = self.children(dir).collect();
        for c in old {
            self.remove(c);
        }
        let mut queue: std::collections::VecDeque<(NodeId, NodeId)> = [(ROOT, dir)].into();
        while let Some((src, dst)) = queue.pop_front() {
            for c in fresh.children(src) {
                let n = &fresh.nodes[c as usize];
                let is_dir = n.flags & flags::DIR != 0;
                let placeholder = n.flags & flags::PLACEHOLDER != 0;
                let id = self.add(
                    dst,
                    &crate::Entry {
                        name: fresh.name(c),
                        flags: n.flags,
                        // フォルダは配下の合計を持つので、自身の値として 0 を渡す（add が足し込み直す）
                        size: if is_dir {
                            0
                        } else if placeholder {
                            n.cloud
                        } else {
                            n.size
                        },
                        alloc: if is_dir { 0 } else { n.alloc },
                        modified: n.modified,
                        frn: fresh.frns[c as usize],
                    },
                );
                if is_dir {
                    queue.push_back((c, id));
                }
            }
        }
        true
    }

    /// ファイル参照番号を設定する（ルートなど、追加時に分からなかったもの）。
    pub fn set_frn(&mut self, id: NodeId, frn: u64) {
        self.frns[id as usize] = frn;
        if let Some(map) = self.frn_map.as_mut() {
            map.entry(frn).or_default().push(id);
        }
    }

    /// ノードのファイル参照番号（不明なら 0）。
    pub fn frn(&self, id: NodeId) -> u64 {
        self.frns[id as usize]
    }

    /// ファイル参照番号からノードを探す（初回に索引を作る）。外したノードは返さない。
    pub fn nodes_by_frn(&mut self, frn: u64) -> Vec<NodeId> {
        if frn == 0 {
            return Vec::new();
        }
        if self.frn_map.is_none() {
            let mut map: std::collections::HashMap<u64, Vec<NodeId>> =
                std::collections::HashMap::with_capacity(self.nodes.len());
            for (i, &f) in self.frns.iter().enumerate() {
                if f != 0 && self.nodes[i].flags & flags::REMOVED == 0 {
                    map.entry(f).or_default().push(i as NodeId);
                }
            }
            self.frn_map = Some(map);
        }
        let ids = self
            .frn_map
            .as_ref()
            .and_then(|m| m.get(&frn))
            .cloned()
            .unwrap_or_default();
        ids.into_iter().filter(|&i| self.is_live(i)).collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::{Entry, Index, ROOT, flags};
    use sweeper_core::NormalizedPath;

    fn entry(name: &str, dir: bool, size: u64, frn: u64) -> Entry<'_> {
        Entry {
            name,
            flags: if dir { flags::DIR } else { 0 },
            size,
            alloc: size,
            modified: 0,
            frn,
        }
    }

    fn sample() -> (Index, [u32; 4]) {
        let mut ix = Index::new(NormalizedPath::new(r"C:\").unwrap());
        let a = ix.add(ROOT, &entry("a", true, 0, 10));
        let b = ix.add(ROOT, &entry("b", true, 0, 11));
        let f = ix.add(a, &entry("f.bin", false, 100, 12));
        let g = ix.add(a, &entry("g.bin", false, 50, 13));
        (ix, [a, b, f, g])
    }

    #[test]
    fn remove_subtracts_from_ancestors_and_hides_node() {
        let (mut ix, [a, _b, f, g]) = sample();
        assert!(ix.remove(f));
        assert_eq!(ix.totals().size, 50);
        assert_eq!(ix.totals().files, 1);
        assert!(!ix.is_live(f));
        assert_eq!(ix.children(a).collect::<Vec<_>>(), vec![g]);
        assert!(!ix.remove(f), "二度目は何もしない");
        // ディレクトリごと外すと配下も辿れなくなる
        assert!(ix.remove(a));
        assert_eq!(
            ix.totals(),
            crate::Totals {
                dirs: 1,
                ..Default::default()
            }
        );
        assert!(!ix.is_live(g));
        assert_eq!(ix.search(ROOT, "g.bin", 10).total, 0);
        assert!(!ix.remove(ROOT));
    }

    #[test]
    fn move_and_rename_keep_totals_consistent() {
        let (mut ix, [a, b, f, _g]) = sample();
        assert!(ix.move_node(f, b, "moved.bin"));
        assert_eq!(ix.totals_of(a).size, 50);
        assert_eq!(ix.totals_of(b).size, 100);
        assert_eq!(ix.totals().size, 150);
        assert_eq!(ix.path(f).as_str(), r"C:\b\moved.bin");
        // 番号の大きいフォルダへ移したノードも、検索と拡張子集計に出る（レビュー指摘）
        let late = ix.add(ROOT, &entry("late", true, 0, 30));
        assert!(late > f);
        assert!(ix.move_node(f, late, "moved.bin"));
        assert_eq!(ix.search(late, "moved", 10).total, 1);
        assert_eq!(ix.extension_summary(late, 10)[0].files, 1);
        // 自分の配下へは動かせない
        assert!(!ix.move_node(a, a, "x"));
        let sub = ix.add(a, &entry("sub", true, 0, 20));
        assert!(!ix.move_node(a, sub, "x"));
        // 同じ親で改名
        assert!(ix.move_node(a, ROOT, "renamed"));
        assert_eq!(ix.path(a).as_str(), r"C:\renamed");
        assert_eq!(ix.totals().dirs, 4);
    }

    #[test]
    fn update_file_adjusts_totals() {
        let (mut ix, [a, _b, f, _g]) = sample();
        assert!(ix.update_file(f, 1000, 4096, 5, false));
        assert_eq!(ix.totals_of(a).size, 1050);
        assert!(ix.update_file(f, 1000, 0, 5, true));
        assert_eq!(ix.totals_of(a).size, 50);
        assert_eq!(ix.totals_of(a).cloud, 1000);
        assert!(!ix.update_file(a, 1, 1, 1, false), "ディレクトリは対象外");
    }

    #[test]
    fn find_path_and_replace_contents() {
        let (mut ix, [a, _b, f, _g]) = sample();
        let p = |s: &str| NormalizedPath::new(s).unwrap();
        assert_eq!(ix.find_path(&p(r"c:\A\F.BIN")), Some(f));
        assert_eq!(ix.find_path(&p(r"C:\")), Some(ROOT));
        assert_eq!(ix.find_path(&p(r"C:\a\nope")), None);
        assert_eq!(ix.find_path(&p(r"D:\a")), None);
        // a の中身を「sub の kept.bin だけ残った」状態に置き換える
        let mut fresh = Index::new(p(r"C:\a"));
        let sub = fresh.add(ROOT, &entry("sub", true, 0, 40));
        fresh.add(sub, &entry("kept.bin", false, 7, 41));
        assert!(ix.replace_contents(a, &fresh));
        assert_eq!(ix.totals_of(a).size, 7);
        assert_eq!(ix.totals_of(a).dirs, 1);
        assert_eq!(ix.totals().size, 7);
        assert!(ix.find_path(&p(r"C:\a\sub\kept.bin")).is_some());
        assert!(ix.find_path(&p(r"C:\a\f.bin")).is_none());
    }

    #[test]
    fn frn_lookup_tracks_changes() {
        let (mut ix, [_a, b, f, _g]) = sample();
        assert_eq!(ix.nodes_by_frn(12), vec![f]);
        let h = ix.add(b, &entry("h", false, 1, 99));
        assert_eq!(ix.nodes_by_frn(99), vec![h]);
        ix.remove(f);
        assert!(ix.nodes_by_frn(12).is_empty());
        ix.set_frn(ROOT, 5);
        assert_eq!(ix.nodes_by_frn(5), vec![ROOT]);
        assert!(ix.nodes_by_frn(0).is_empty());
    }
}

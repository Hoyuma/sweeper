//! 画面向けのクエリ。結果はページ単位で返し、ツリー全体は送らない。

use serde::{Deserialize, Serialize};

use crate::{Index, NodeId, ROOT, flags};

/// 並べ替えの基準。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SortKey {
    /// ディスク上のサイズ（既定）
    #[default]
    Alloc,
    Size,
    Name,
    Files,
    Modified,
}

/// 子 1 件分の行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildRow {
    pub id: NodeId,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub alloc: u64,
    pub cloud: u64,
    pub files: u32,
    pub dirs: u32,
    /// UNIX 時刻（ミリ秒）。不明なら `None`
    pub modified: Option<i64>,
    pub link: bool,
    pub placeholder: bool,
    pub unreadable: bool,
    pub hardlink: bool,
    pub skipped: bool,
}

/// ページ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub items: Vec<T>,
    /// 条件に合う全件数
    pub total: usize,
    pub offset: usize,
}

/// パンくずの 1 要素。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Breadcrumb {
    pub id: NodeId,
    pub name: String,
}

/// FILETIME（1601 年起点・100ns）→ UNIX ミリ秒。
pub fn filetime_to_unix_ms(ft: i64) -> Option<i64> {
    const EPOCH_DIFF_100NS: i64 = 116_444_736_000_000_000;
    (ft > 0).then(|| (ft - EPOCH_DIFF_100NS) / 10_000)
}

impl Index {
    /// 1 ノード分の行。
    pub fn row(&self, id: NodeId) -> ChildRow {
        let n = &self.nodes[id as usize];
        let f = n.flags;
        ChildRow {
            id,
            name: self.name(id).to_owned(),
            is_dir: f & flags::DIR != 0,
            size: n.size,
            alloc: n.alloc,
            cloud: n.cloud,
            files: n.files,
            dirs: n.dirs,
            modified: filetime_to_unix_ms(n.modified),
            link: f & flags::LINK != 0,
            placeholder: f & flags::PLACEHOLDER != 0,
            unreadable: f & flags::UNREADABLE != 0,
            hardlink: f & flags::HARDLINK_DUP != 0,
            skipped: f & flags::SKIPPED != 0,
        }
    }

    /// 子をソートしてページで返す。`desc` は降順（サイズ系は既定で降順を想定）。
    pub fn query_children(
        &self,
        id: NodeId,
        sort: SortKey,
        desc: bool,
        offset: usize,
        limit: usize,
    ) -> Page<ChildRow> {
        if !self.contains(id) {
            return Page {
                items: Vec::new(),
                total: 0,
                offset,
            };
        }
        let mut ids: Vec<NodeId> = self.children(id).collect();
        let node = |c: NodeId| &self.nodes[c as usize];
        match sort {
            SortKey::Alloc => ids.sort_by_key(|&c| (node(c).alloc, node(c).size)),
            SortKey::Size => ids.sort_by_key(|&c| (node(c).size, node(c).alloc)),
            SortKey::Files => ids.sort_by_key(|&c| node(c).files),
            SortKey::Modified => ids.sort_by_key(|&c| node(c).modified),
            SortKey::Name => ids.sort_by_cached_key(|&c| self.name(c).to_lowercase()),
        }
        if desc {
            ids.reverse();
        }
        let total = ids.len();
        let items = ids
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|c| self.row(c))
            .collect();
        Page {
            items,
            total,
            offset,
        }
    }

    /// ルートから `id` までのパンくず（ルートの名前はルートパス）。
    pub fn breadcrumbs(&self, id: NodeId) -> Vec<Breadcrumb> {
        let mut out = Vec::new();
        let mut cur = Some(id);
        while let Some(c) = cur {
            let name = if c == ROOT {
                self.root_path().as_str().to_owned()
            } else {
                self.name(c).to_owned()
            };
            out.push(Breadcrumb { id: c, name });
            cur = self.parent(c);
        }
        out.reverse();
        out
    }

    /// 名前の部分一致検索（大小文字無視）。`under` 配下だけを探し、割当サイズの大きい順に返す。
    pub fn search(&self, under: NodeId, needle: &str, limit: usize) -> Page<ChildRow> {
        let needle = needle.to_lowercase();
        if needle.is_empty() || !self.contains(under) {
            return Page {
                items: Vec::new(),
                total: 0,
                offset: 0,
            };
        }
        // 差分更新で移動したノードは親より前の番号のことがあるので、番号の範囲ではなく部分木を辿る
        let mut hits: Vec<NodeId> = self
            .descendants(under)
            .filter(|&i| self.name(i).to_lowercase().contains(&needle))
            .collect();
        hits.sort_by_key(|&i| std::cmp::Reverse(self.nodes[i as usize].alloc));
        let total = hits.len();
        Page {
            items: hits.into_iter().take(limit).map(|i| self.row(i)).collect(),
            total,
            offset: 0,
        }
    }

    /// `under` の子孫（自身を除く）を深さ優先で列挙する。外したノードは辿らない。
    pub fn descendants(&self, under: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut stack: Vec<NodeId> = if self.contains(under) {
            self.children(under).collect()
        } else {
            Vec::new()
        };
        std::iter::from_fn(move || {
            let id = stack.pop()?;
            stack.extend(self.children(id));
            Some(id)
        })
    }

    /// `id` が `ancestor` の子孫（自身を除く）か。
    pub fn is_descendant(&self, id: NodeId, ancestor: NodeId) -> bool {
        let mut cur = self.parent(id);
        while let Some(c) = cur {
            if c == ancestor {
                return true;
            }
            cur = self.parent(c);
        }
        false
    }

    /// `under` 配下の拡張子別集計（割当サイズの大きい順、上位 `limit` 件）。
    pub fn extension_summary(&self, under: NodeId, limit: usize) -> Vec<ExtensionRow> {
        use std::collections::HashMap;
        let mut map: HashMap<String, ExtensionRow> = HashMap::new();
        if !self.contains(under) {
            return Vec::new();
        }
        for id in self.descendants(under) {
            let n = &self.nodes[id as usize];
            if n.flags & (flags::DIR | flags::HARDLINK_DUP) != 0 {
                continue;
            }
            let name = self.name(id);
            let ext = name
                .rsplit_once('.')
                .filter(|(stem, ext)| !stem.is_empty() && !ext.is_empty() && ext.len() <= 16)
                .map(|(_, e)| e.to_lowercase())
                .unwrap_or_default();
            let row = map.entry(ext.clone()).or_insert_with(|| ExtensionRow {
                ext,
                files: 0,
                size: 0,
                alloc: 0,
            });
            row.files += 1;
            row.size += n.size;
            row.alloc += n.alloc;
        }
        let mut rows: Vec<_> = map.into_values().collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.alloc));
        rows.truncate(limit);
        rows
    }
}

/// 拡張子別集計の 1 行（拡張子なしは空文字）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionRow {
    pub ext: String,
    pub files: u32,
    pub size: u64,
    pub alloc: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::sample;

    #[test]
    fn children_sorted_by_alloc_desc_with_paging() {
        let ix = sample();
        let page = ix.query_children(ROOT, SortKey::Alloc, true, 0, 10);
        let names: Vec<_> = page.items.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Windows", "Users", "pagefile.sys"]);
        assert_eq!(page.total, 3);
        let p2 = ix.query_children(ROOT, SortKey::Alloc, true, 1, 1);
        assert_eq!(p2.items.len(), 1);
        assert_eq!(p2.items[0].name, "Users");
        assert_eq!(p2.total, 3);
    }

    #[test]
    fn sort_by_name_is_case_insensitive() {
        let ix = sample();
        let page = ix.query_children(ROOT, SortKey::Name, false, 0, 10);
        let names: Vec<_> = page.items.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["pagefile.sys", "Users", "Windows"]);
    }

    #[test]
    fn unknown_node_returns_empty_page() {
        let ix = sample();
        assert_eq!(
            ix.query_children(9999, SortKey::Alloc, true, 0, 10).total,
            0
        );
    }

    #[test]
    fn breadcrumbs_start_at_root_path() {
        let ix = sample();
        let users = ix.children(ROOT).find(|&c| ix.name(c) == "Users").unwrap();
        let me = ix.children(users).next().unwrap();
        let crumbs: Vec<_> = ix.breadcrumbs(me).into_iter().map(|b| b.name).collect();
        assert_eq!(crumbs, [r"C:\", "Users", "me"]);
    }

    #[test]
    fn search_finds_descendants_only() {
        let ix = sample();
        let users = ix.children(ROOT).find(|&c| ix.name(c) == "Users").unwrap();
        assert_eq!(ix.search(ROOT, "SYS", 10).total, 2);
        assert_eq!(ix.search(users, "sys", 10).total, 0);
        assert_eq!(ix.search(users, "B.B", 10).items[0].name, "b.bin");
    }

    #[test]
    fn extension_summary_groups_by_lowercase_ext() {
        let ix = sample();
        let rows = ix.extension_summary(ROOT, 10);
        assert_eq!(rows[0].ext, "sys");
        assert_eq!(rows[0].files, 2);
        assert!(rows.iter().any(|r| r.ext == "txt"));
    }

    #[test]
    fn filetime_conversion() {
        // 1970-01-01 は FILETIME で 116444736000000000
        assert_eq!(filetime_to_unix_ms(116_444_736_000_000_000), Some(0));
        assert_eq!(filetime_to_unix_ms(0), None);
    }

    #[test]
    fn row_serializes_camel_case() {
        let ix = sample();
        let v = serde_json::to_value(ix.row(ROOT)).unwrap();
        assert_eq!(v["isDir"], true);
        assert!(v.get("modified").is_some());
    }
}

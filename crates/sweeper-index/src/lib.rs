//! メモリ上のファイルツリー（PLAN.md「インデックスと差分更新」）。
//!
//! - `Vec<Node>` のアリーナ。名前は 1 本の文字列プールに詰める（1 ノード 100 バイト以下が目標）
//! - 子は「最初の子 → 次の兄弟」の連結リスト。子は必ず親より後ろに追加される
//! - ファイルを追加すると祖先へ合計を足し込むので、スキャン途中でも集計は常に正しい
//! - 画面にはツリー全体を送らず、[`Index::query_children`] などでページ単位に返す
//!
//! ファイルシステムには一切触れない（読み書きとも）。

mod mutate;
mod persist;
mod query;

pub use persist::{IndexMeta, PersistError};
pub use query::{Breadcrumb, ChildRow, ExtensionRow, Page, SortKey, filetime_to_unix_ms};

use serde::Serialize;
use sweeper_core::NormalizedPath;

/// ノード番号。0 がスキャンのルート。
pub type NodeId = u32;

/// ルートのノード番号。
pub const ROOT: NodeId = 0;

const NONE: NodeId = NodeId::MAX;

/// ノードの属性。
pub mod flags {
    /// ディレクトリ
    pub const DIR: u16 = 1 << 0;
    /// リパースポイント（ジャンクション・シンボリックリンク等）。中は辿っていない
    pub const LINK: u16 = 1 << 1;
    /// クラウドのプレースホルダー（ローカルに実体がない）。容量は `cloud` に別集計
    pub const PLACEHOLDER: u16 = 1 << 2;
    /// 一覧を読めなかったディレクトリ（アクセス拒否など）
    pub const UNREADABLE: u16 = 1 << 3;
    /// ハードリンクの 2 本目以降。実体は別の場所で数え済みなので合計に入れない
    pub const HARDLINK_DUP: u16 = 1 << 4;
    /// 意図的に中を読まなかったディレクトリ（開くとダウンロードが始まるクラウドフォルダ等）
    pub const SKIPPED: u16 = 1 << 5;
    /// ツリーから外した（削除・移動前の残骸）。アリーナには残るが辿れない
    pub const REMOVED: u16 = 1 << 6;
}

/// 1 ノード。ファイルなら自身の値、ディレクトリなら配下の合計を持つ。
#[derive(Debug, Clone)]
struct Node {
    parent: NodeId,
    first_child: NodeId,
    next_sibling: NodeId,
    name_off: u32,
    name_len: u16,
    flags: u16,
    /// ファイルサイズ（論理）。ディレクトリは配下の合計
    size: u64,
    /// ディスク上のサイズ（割当）。回収見込みはこちらで計算する
    alloc: u64,
    /// クラウドのプレースホルダーの論理サイズ（容量は占めない）
    cloud: u64,
    /// 配下のファイル数（自身がファイルなら 1）
    files: u32,
    /// 配下のディレクトリ数（自身は含めない）
    dirs: u32,
    /// 更新日時（FILETIME、100ns 単位・1601 年起点）
    modified: i64,
}

/// [`Index::add`] に渡す 1 エントリ。
#[derive(Debug, Clone)]
pub struct Entry<'a> {
    pub name: &'a str,
    pub flags: u16,
    pub size: u64,
    pub alloc: u64,
    /// FILETIME
    pub modified: i64,
    /// ファイル参照番号（NTFS の File ID。USN 差分の突き合わせに使う。不明なら 0）
    pub frn: u64,
}

impl Entry<'_> {
    fn is_dir(&self) -> bool {
        self.flags & flags::DIR != 0
    }
}

/// ツリー全体の合計。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub size: u64,
    pub alloc: u64,
    pub cloud: u64,
    pub files: u32,
    pub dirs: u32,
}

/// スキャン 1 回分のツリー。
#[derive(Debug, Clone)]
pub struct Index {
    root_path: NormalizedPath,
    nodes: Vec<Node>,
    names: String,
    /// ノードごとのファイル参照番号（nodes と同じ長さ）
    frns: Vec<u64>,
    /// frn → ノード（USN 差分の適用時に作る）
    frn_map: Option<std::collections::HashMap<u64, Vec<NodeId>>>,
}

impl Index {
    /// ルートだけのツリーを作る。
    pub fn new(root_path: NormalizedPath) -> Self {
        let mut index = Self {
            root_path,
            nodes: Vec::new(),
            names: String::new(),
            frns: vec![0],
            frn_map: None,
        };
        index.nodes.push(Node {
            parent: NONE,
            first_child: NONE,
            next_sibling: NONE,
            name_off: 0,
            name_len: 0,
            flags: flags::DIR,
            size: 0,
            alloc: 0,
            cloud: 0,
            files: 0,
            dirs: 0,
            modified: 0,
        });
        index
    }

    /// ノード数（ルートを含む）。
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// ルートしかないか。
    pub fn is_empty(&self) -> bool {
        self.nodes.len() == 1
    }

    /// スキャンのルートパス。
    pub fn root_path(&self) -> &NormalizedPath {
        &self.root_path
    }

    /// `parent` の子として追加し、祖先の合計を更新する。
    ///
    /// # Panics
    /// `parent` が存在しないかディレクトリでないとき。名前が 65535 バイトを超えるとき。
    pub fn add(&mut self, parent: NodeId, e: &Entry<'_>) -> NodeId {
        let p = &self.nodes[parent as usize];
        assert!(p.flags & flags::DIR != 0, "親がディレクトリではない");
        let id = NodeId::try_from(self.nodes.len()).expect("ノード数が u32 を超えた");
        let name_off = u32::try_from(self.names.len()).expect("名前プールが 4GB を超えた");
        let name_len = u16::try_from(e.name.len()).expect("名前が長すぎる");
        self.names.push_str(e.name);

        let is_dir = e.is_dir();
        let placeholder = !is_dir && e.flags & flags::PLACEHOLDER != 0;
        let counted = e.flags & flags::HARDLINK_DUP == 0;
        let (size, cloud) = match (is_dir, placeholder) {
            (true, _) => (0, 0),
            (false, true) => (0, e.size),
            (false, false) => (e.size, 0),
        };
        let first_sibling = p.first_child;
        self.nodes.push(Node {
            parent,
            first_child: NONE,
            next_sibling: first_sibling,
            name_off,
            name_len,
            flags: e.flags,
            size,
            alloc: e.alloc,
            cloud,
            files: u32::from(!is_dir),
            dirs: 0,
            modified: e.modified,
        });
        self.nodes[parent as usize].first_child = id;
        self.frns.push(e.frn);
        if let (Some(map), true) = (self.frn_map.as_mut(), e.frn != 0) {
            map.entry(e.frn).or_default().push(id);
        }

        // 祖先へ足し込む（ハードリンクの 2 本目は数えない）
        let mut cur = parent;
        while cur != NONE {
            let n = &mut self.nodes[cur as usize];
            if is_dir {
                n.dirs += 1;
                n.alloc += e.alloc;
            } else if counted {
                n.files += 1;
                n.size += size;
                n.alloc += e.alloc;
                n.cloud += cloud;
            }
            cur = n.parent;
        }
        id
    }

    /// 属性を追加する（読めなかった・飛ばした等）。
    pub fn set_flags(&mut self, id: NodeId, f: u16) {
        self.nodes[id as usize].flags |= f;
    }

    /// 存在するノードか。
    pub fn contains(&self, id: NodeId) -> bool {
        (id as usize) < self.nodes.len()
    }

    /// 名前（ルートは空文字）。
    pub fn name(&self, id: NodeId) -> &str {
        let n = &self.nodes[id as usize];
        &self.names[n.name_off as usize..n.name_off as usize + n.name_len as usize]
    }

    /// 属性。
    pub fn flags(&self, id: NodeId) -> u16 {
        self.nodes[id as usize].flags
    }

    /// 更新日時（FILETIME）。
    pub fn modified(&self, id: NodeId) -> i64 {
        self.nodes[id as usize].modified
    }

    /// 親（ルートは `None`）。
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        let p = self.nodes[id as usize].parent;
        (p != NONE).then_some(p)
    }

    /// 子の一覧（順序は追加の逆順）。
    pub fn children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut cur = self.nodes[id as usize].first_child;
        std::iter::from_fn(move || {
            (cur != NONE).then(|| {
                let id = cur;
                cur = self.nodes[id as usize].next_sibling;
                id
            })
        })
    }

    /// ノードの合計（ファイルなら自身の値）。
    pub fn totals_of(&self, id: NodeId) -> Totals {
        let n = &self.nodes[id as usize];
        Totals {
            size: n.size,
            alloc: n.alloc,
            cloud: n.cloud,
            files: n.files,
            dirs: n.dirs,
        }
    }

    /// ツリー全体の合計。
    pub fn totals(&self) -> Totals {
        self.totals_of(ROOT)
    }

    /// ルートからの名前の列（ルート自身は含めない）。
    pub fn names_from_root(&self, id: NodeId) -> Vec<&str> {
        let mut names = Vec::new();
        let mut cur = id;
        while let Some(p) = self.parent(cur) {
            names.push(self.name(cur));
            cur = p;
        }
        names.reverse();
        names
    }

    /// 絶対パス。
    pub fn path(&self, id: NodeId) -> NormalizedPath {
        let mut p = self.root_path.clone();
        for name in self.names_from_root(id) {
            // 名前は列挙で得た実名なので join が失敗することはない（失敗したら打ち切る）
            match p.join(name) {
                Ok(next) => p = next,
                Err(_) => break,
            }
        }
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, size: u64) -> Entry<'_> {
        Entry {
            name,
            flags: 0,
            size,
            alloc: size.div_ceil(4096) * 4096,
            modified: 0,
            frn: 0,
        }
    }

    fn dir(name: &str) -> Entry<'_> {
        Entry {
            name,
            flags: flags::DIR,
            size: 0,
            alloc: 0,
            modified: 0,
            frn: 0,
        }
    }

    pub(crate) fn sample() -> Index {
        let mut ix = Index::new(NormalizedPath::new(r"C:\").unwrap());
        let users = ix.add(ROOT, &dir("Users"));
        let me = ix.add(users, &dir("me"));
        ix.add(me, &file("a.txt", 100));
        ix.add(me, &file("b.bin", 10_000));
        let win = ix.add(ROOT, &dir("Windows"));
        ix.add(win, &file("big.sys", 1_000_000));
        ix.add(ROOT, &file("pagefile.sys", 500));
        ix
    }

    #[test]
    fn totals_propagate_to_all_ancestors() {
        let ix = sample();
        let t = ix.totals();
        assert_eq!(t.files, 4);
        assert_eq!(t.dirs, 3);
        assert_eq!(t.size, 100 + 10_000 + 1_000_000 + 500);
        assert_eq!(t.alloc, 4096 + 12_288 + 1_003_520 + 4096);
        let users = ix.children(ROOT).find(|&c| ix.name(c) == "Users").unwrap();
        assert_eq!(ix.totals_of(users).files, 2);
        assert_eq!(ix.totals_of(users).dirs, 1);
    }

    #[test]
    fn paths_and_parents() {
        let ix = sample();
        let users = ix.children(ROOT).find(|&c| ix.name(c) == "Users").unwrap();
        let me = ix.children(users).next().unwrap();
        let a = ix.children(me).find(|&c| ix.name(c) == "a.txt").unwrap();
        assert_eq!(ix.path(a).as_str(), r"C:\Users\me\a.txt");
        assert_eq!(ix.path(ROOT).as_str(), r"C:\");
        assert_eq!(ix.parent(a), Some(me));
        assert_eq!(ix.parent(ROOT), None);
        assert_eq!(ix.names_from_root(a), ["Users", "me", "a.txt"]);
    }

    #[test]
    fn hardlink_duplicates_are_not_counted_twice() {
        let mut ix = Index::new(NormalizedPath::new(r"D:\").unwrap());
        ix.add(ROOT, &file("one", 8192));
        let mut dup = file("two", 8192);
        dup.flags = flags::HARDLINK_DUP;
        let id = ix.add(ROOT, &dup);
        assert_eq!(ix.totals().files, 1);
        assert_eq!(ix.totals().alloc, 8192);
        // ノード自身は自分のサイズを持つ（画面ではハードリンクと表示する）
        assert_eq!(ix.totals_of(id).size, 8192);
    }

    #[test]
    fn placeholders_are_counted_separately() {
        let mut ix = Index::new(NormalizedPath::new(r"D:\").unwrap());
        ix.add(
            ROOT,
            &Entry {
                name: "cloud.mp4",
                flags: flags::PLACEHOLDER,
                size: 5_000_000,
                alloc: 0,
                modified: 0,
                frn: 0,
            },
        );
        let t = ix.totals();
        assert_eq!((t.size, t.alloc, t.cloud, t.files), (0, 0, 5_000_000, 1));
    }

    #[test]
    fn node_stays_small() {
        // PLAN.md：1 ファイルあたり 100 バイト以下（名前プール込み）
        assert!(size_of::<Node>() <= 72, "{}", size_of::<Node>());
    }

    #[test]
    fn unicode_names_roundtrip() {
        let mut ix = Index::new(NormalizedPath::new(r"C:\").unwrap());
        let d = ix.add(ROOT, &dir("資料"));
        let f = ix.add(d, &file("見積書 (1).docx", 1));
        assert_eq!(ix.name(f), "見積書 (1).docx");
        assert_eq!(ix.path(f).as_str(), r"C:\資料\見積書 (1).docx");
    }
}

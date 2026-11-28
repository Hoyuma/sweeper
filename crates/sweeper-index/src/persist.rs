//! インデックスの保存と読み込み（PLAN.md「インデックスと差分更新」）。
//!
//! 独自の単純なバイナリ形式（リトルエンディアン）。版が違う・壊れているファイルは読まずにエラーにし、
//! 呼び出し側はフルスキャンにする。外したノード（REMOVED）は保存しない。

use std::io::{self, Read, Write};

use serde::Serialize;
use sweeper_core::NormalizedPath;

use crate::{Index, NONE, Node, NodeId, ROOT, flags};

const MAGIC: &[u8; 4] = b"SWIX";
const VERSION: u32 = 1;

/// 保存時の付帯情報。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexMeta {
    /// ボリュームのシリアル番号
    pub volume_serial: u32,
    /// USN ジャーナルの ID（0 なら差分更新できない）
    pub journal_id: u64,
    /// この時点までの変更が反映済み
    pub next_usn: i64,
    /// 保存日時（UNIX ミリ秒）
    pub saved_at: i64,
}

#[derive(Debug, thiserror::Error)]
pub enum PersistError {
    #[error("入出力エラー: {0}")]
    Io(#[from] io::Error),
    #[error("インデックスの形式が違います（{0}）")]
    Format(&'static str),
}

impl Index {
    /// 書き出す。生きているノードだけを親→子の順に詰め直して保存する。
    pub fn save<W: Write>(&self, w: &mut W, meta: &IndexMeta) -> Result<(), PersistError> {
        // 生きているノードを幅優先で並べ直す（子は必ず親より後ろ）
        let mut order: Vec<NodeId> = vec![ROOT];
        let mut i = 0;
        while i < order.len() {
            let id = order[i];
            order.extend(self.children(id));
            i += 1;
        }
        let mut remap = vec![NONE; self.nodes.len()];
        for (new, &old) in order.iter().enumerate() {
            remap[old as usize] = new as NodeId;
        }

        w.write_all(MAGIC)?;
        w.write_all(&VERSION.to_le_bytes())?;
        w.write_all(&meta.volume_serial.to_le_bytes())?;
        w.write_all(&meta.journal_id.to_le_bytes())?;
        w.write_all(&meta.next_usn.to_le_bytes())?;
        w.write_all(&meta.saved_at.to_le_bytes())?;
        write_str(w, self.root_path.as_str())?;
        w.write_all(&(order.len() as u32).to_le_bytes())?;
        let mut names = String::new();
        for &old in &order {
            let n = &self.nodes[old as usize];
            let parent = if n.parent == NONE {
                NONE
            } else {
                remap[n.parent as usize]
            };
            let name = self.name(old);
            w.write_all(&parent.to_le_bytes())?;
            w.write_all(&(names.len() as u32).to_le_bytes())?;
            w.write_all(&(name.len() as u16).to_le_bytes())?;
            w.write_all(&n.flags.to_le_bytes())?;
            w.write_all(&n.size.to_le_bytes())?;
            w.write_all(&n.alloc.to_le_bytes())?;
            w.write_all(&n.cloud.to_le_bytes())?;
            w.write_all(&n.files.to_le_bytes())?;
            w.write_all(&n.dirs.to_le_bytes())?;
            w.write_all(&n.modified.to_le_bytes())?;
            w.write_all(&self.frns[old as usize].to_le_bytes())?;
            names.push_str(name);
        }
        write_str(w, &names)?;
        Ok(())
    }

    /// 読み込む。
    pub fn load<R: Read>(r: &mut R) -> Result<(Index, IndexMeta), PersistError> {
        let mut magic = [0u8; 4];
        r.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(PersistError::Format("識別子が違う"));
        }
        if read_u32(r)? != VERSION {
            return Err(PersistError::Format("版が違う"));
        }
        let meta = IndexMeta {
            volume_serial: read_u32(r)?,
            journal_id: read_u64(r)?,
            next_usn: read_u64(r)? as i64,
            saved_at: read_u64(r)? as i64,
        };
        let root = NormalizedPath::new(&read_str(r)?)
            .map_err(|_| PersistError::Format("ルートパスが不正"))?;
        let count = read_u32(r)? as usize;
        if count == 0 || count > 200_000_000 {
            return Err(PersistError::Format("ノード数が不正"));
        }
        let mut nodes = Vec::with_capacity(count);
        let mut frns = Vec::with_capacity(count);
        for i in 0..count {
            let parent = read_u32(r)?;
            if (i == 0) != (parent == NONE) || (parent != NONE && parent as usize >= i) {
                return Err(PersistError::Format("親の参照が不正"));
            }
            nodes.push(Node {
                parent,
                first_child: NONE,
                next_sibling: NONE,
                name_off: read_u32(r)?,
                name_len: read_u16(r)?,
                flags: read_u16(r)? & !flags::REMOVED,
                size: read_u64(r)?,
                alloc: read_u64(r)?,
                cloud: read_u64(r)?,
                files: read_u32(r)?,
                dirs: read_u32(r)?,
                modified: read_u64(r)? as i64,
            });
            frns.push(read_u64(r)?);
        }
        let names = read_str(r)?;
        for n in &nodes {
            let end = n.name_off as usize + n.name_len as usize;
            if end > names.len()
                || !names.is_char_boundary(n.name_off as usize)
                || !names.is_char_boundary(end)
            {
                return Err(PersistError::Format("名前の範囲が不正"));
            }
        }
        // 子リストを組み直す（逆順に繋ぐと元の順序になる）
        for i in (1..count).rev() {
            let p = nodes[i].parent as usize;
            if nodes[p].flags & flags::DIR == 0 {
                return Err(PersistError::Format("親がディレクトリではない"));
            }
            nodes[i].next_sibling = nodes[p].first_child;
            nodes[p].first_child = i as NodeId;
        }
        Ok((
            Index {
                root_path: root,
                nodes,
                names,
                frns,
                frn_map: None,
            },
            meta,
        ))
    }
}

fn write_str<W: Write>(w: &mut W, s: &str) -> io::Result<()> {
    w.write_all(&(s.len() as u64).to_le_bytes())?;
    w.write_all(s.as_bytes())
}

fn read_str<R: Read>(r: &mut R) -> Result<String, PersistError> {
    let len = read_u64(r)? as usize;
    if len > 1 << 34 {
        return Err(PersistError::Format("文字列が長すぎる"));
    }
    let mut buf = Vec::new();
    r.take(len as u64).read_to_end(&mut buf)?;
    if buf.len() != len {
        return Err(PersistError::Format("途中で終わっている"));
    }
    String::from_utf8(buf).map_err(|_| PersistError::Format("UTF-8 ではない"))
}

fn read_u16<R: Read>(r: &mut R) -> io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_le_bytes(b))
}
fn read_u32<R: Read>(r: &mut R) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
fn read_u64<R: Read>(r: &mut R) -> io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Entry, SortKey};

    fn e(name: &str, dir: bool, size: u64, frn: u64) -> Entry<'_> {
        Entry {
            name,
            flags: if dir { flags::DIR } else { 0 },
            size,
            alloc: size,
            modified: 7,
            frn,
        }
    }

    #[test]
    fn roundtrip_preserves_tree_and_meta() {
        let mut ix = Index::new(NormalizedPath::new(r"D:\").unwrap());
        let a = ix.add(ROOT, &e("資料", true, 0, 1));
        ix.add(a, &e("x.bin", false, 10, 2));
        let gone = ix.add(a, &e("gone.tmp", false, 99, 3));
        ix.add(ROOT, &e("y.txt", false, 5, 4));
        ix.remove(gone);
        let meta = IndexMeta {
            volume_serial: 0xABCD,
            journal_id: 42,
            next_usn: 1234,
            saved_at: 99,
        };
        let mut buf = Vec::new();
        ix.save(&mut buf, &meta).unwrap();
        let (back, m) = Index::load(&mut buf.as_slice()).unwrap();
        assert_eq!(m, meta);
        assert_eq!(back.totals(), ix.totals());
        assert_eq!(back.len(), 4, "外したノードは保存しない");
        let rows = back.query_children(ROOT, SortKey::Name, false, 0, 10);
        assert_eq!(rows.items[0].name, "y.txt");
        let dir = rows.items[1].id;
        assert_eq!(
            back.path(back.children(dir).next().unwrap()).as_str(),
            r"D:\資料\x.bin"
        );
        let mut back = back;
        assert_eq!(back.nodes_by_frn(2).len(), 1);
    }

    #[test]
    fn rejects_corrupt_files() {
        let ix = Index::new(NormalizedPath::new(r"C:\").unwrap());
        let mut buf = Vec::new();
        ix.save(&mut buf, &IndexMeta::default()).unwrap();
        assert!(Index::load(&mut &b"NOPE"[..]).is_err());
        let mut bad_ver = buf.clone();
        bad_ver[4] = 99;
        assert!(Index::load(&mut bad_ver.as_slice()).is_err());
        for cut in [5, 20, buf.len() - 1] {
            assert!(Index::load(&mut &buf[..cut]).is_err(), "{cut} で切れたもの");
        }
    }
}

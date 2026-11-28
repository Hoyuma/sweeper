//! 全体ハッシュのキャッシュ（SQLite）。File ID＋サイズ＋更新日時が同じなら計算し直さない。

use std::path::Path;
use std::sync::Mutex;

use rusqlite::{Connection, OptionalExtension, params};

/// キャッシュのキー。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub volume: u32,
    pub frn: u64,
    pub size: u64,
    pub modified: i64,
}

pub struct HashCache {
    conn: Mutex<Connection>,
}

impl HashCache {
    pub fn open(path: impl AsRef<Path>) -> rusqlite::Result<Self> {
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> rusqlite::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> rusqlite::Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS hashes (
                volume   INTEGER NOT NULL,
                frn      INTEGER NOT NULL,
                size     INTEGER NOT NULL,
                modified INTEGER NOT NULL,
                blake3   TEXT NOT NULL,
                PRIMARY KEY (volume, frn)
            )",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// 一致する（サイズ・更新日時も同じ）ときだけ返す。
    pub fn get(&self, k: &Key) -> Option<String> {
        let c = self.conn.lock().ok()?;
        c.query_row(
            "SELECT blake3 FROM hashes WHERE volume = ?1 AND frn = ?2 AND size = ?3 AND modified = ?4",
            params![k.volume, k.frn as i64, k.size as i64, k.modified],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn put(&self, k: &Key, hash: &str) {
        if let Ok(c) = self.conn.lock() {
            let _ = c.execute(
                "INSERT OR REPLACE INTO hashes (volume, frn, size, modified, blake3) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![k.volume, k.frn as i64, k.size as i64, k.modified, hash],
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_only_when_size_and_mtime_match() {
        let c = HashCache::open_in_memory().unwrap();
        let k = Key {
            volume: 1,
            frn: 42,
            size: 100,
            modified: 7,
        };
        assert!(c.get(&k).is_none());
        c.put(&k, "abc");
        assert_eq!(c.get(&k).as_deref(), Some("abc"));
        assert!(
            c.get(&Key { modified: 8, ..k }).is_none(),
            "更新されたら計算し直す"
        );
        assert!(c.get(&Key { size: 101, ..k }).is_none());
        c.put(&Key { modified: 8, ..k }, "def");
        assert_eq!(c.get(&Key { modified: 8, ..k }).as_deref(), Some("def"));
    }
}

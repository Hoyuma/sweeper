//! 操作ジャーナル（PLAN.md「復元ポイントと操作ジャーナル」）。
//!
//! 書き込み順序（電源断に備える）：
//! 1. [`Journal::begin_operation`] で操作を `running` として記録
//! 2. 1 件ごとに、**実行前に** [`Journal::add_entry`] で `pending` として記録
//! 3. 実行後に [`Journal::set_entry_result`] で結果と復元情報を書く
//! 4. [`Journal::finish_operation`] で操作を閉じる
//!
//! 起動時に [`Journal::unfinished_operations`] を見れば、中断した操作と未確定の件が分かる。

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use thiserror::Error;

/// 最新のスキーマ版。マイグレーションを足したら増やす。
pub const SCHEMA_VERSION: i32 = 1;

const MIGRATIONS: &[&str] = &[include_str!("schema.sql")];

#[derive(Debug, Error)]
pub enum JournalError {
    #[error("ジャーナル DB のエラー: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("ジャーナル DB の版 {found} はこのアプリ（{supported}）より新しいため開けません")]
    TooNew { found: i32, supported: i32 },
    #[error("操作が見つかりません: {0}")]
    UnknownOperation(String),
    #[error("記録が見つかりません: {0}")]
    UnknownEntry(i64),
}

pub type Result<T, E = JournalError> = std::result::Result<T, E>;

macro_rules! str_enum {
    ($(#[$m:meta])* $name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
        #[serde(rename_all = "lowercase")]
        pub enum $name { $($variant),+ }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $s),+ }
            }
            fn parse(s: &str) -> rusqlite::Result<Self> {
                match s {
                    $($s => Ok(Self::$variant),)+
                    other => Err(rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        format!("{} の値が不正: {other}", stringify!($name)).into(),
                    )),
                }
            }
        }
    };
}

str_enum!(
    /// 操作の種類
    OperationKind { Cleanup => "cleanup", Uninstall => "uninstall", System => "system", Restore => "restore", Purge => "purge" }
);
str_enum!(
    /// 操作の状態
    OperationStatus { Running => "running", Completed => "completed", Partial => "partial", Failed => "failed", Cancelled => "cancelled" }
);
str_enum!(
    /// 対象の種類
    TargetKind { File => "file", Dir => "dir", Registry => "registry", App => "app", Setting => "setting", Command => "command" }
);
str_enum!(
    /// 処理方法
    Method { Delete => "delete", Quarantine => "quarantine", Handler => "handler", Command => "command", Uninstall => "uninstall", Setting => "setting" }
);
str_enum!(
    /// 1 件の結果
    EntryResult { Pending => "pending", Done => "done", Skipped => "skipped", Failed => "failed", Restored => "restored", Purged => "purged" }
);

/// 操作 ID（UUIDv7 文字列）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct OperationId(pub String);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Operation {
    pub id: OperationId,
    pub kind: OperationKind,
    pub status: OperationStatus,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub summary: Option<String>,
}

/// 実行前に記録する 1 件。
#[derive(Debug, Clone)]
pub struct NewEntry<'a> {
    pub target: &'a str,
    pub target_kind: TargetKind,
    pub method: Method,
    pub size_bytes: Option<u64>,
    pub alloc_bytes: Option<u64>,
    pub file_id: Option<&'a str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: i64,
    pub operation_id: OperationId,
    pub target: String,
    pub target_kind: TargetKind,
    pub method: Method,
    pub result: EntryResult,
    pub size_bytes: Option<u64>,
    pub alloc_bytes: Option<u64>,
    pub file_id: Option<String>,
    pub reason: Option<String>,
    pub restore_info: Option<String>,
    pub recorded_at: i64,
    pub updated_at: i64,
}

pub struct Journal {
    conn: Connection,
}

impl Journal {
    /// ファイルを開く（無ければ作る）。親フォルダは呼び出し側で用意する。
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    /// テスト用のメモリ上 DB。
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        // WAL ＋ synchronous=FULL：コミット済みの記録は電源断でも失われない
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let mut j = Self { conn };
        j.migrate()?;
        Ok(j)
    }

    fn migrate(&mut self) -> Result<()> {
        let current: i32 = self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        if current > SCHEMA_VERSION {
            return Err(JournalError::TooNew {
                found: current,
                supported: SCHEMA_VERSION,
            });
        }
        let tx = self.conn.transaction()?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", (i + 1) as i32)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 現在のスキーマ版。
    pub fn schema_version(&self) -> Result<i32> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?)
    }

    pub fn begin_operation(&self, kind: OperationKind) -> Result<OperationId> {
        let id = OperationId(uuid::Uuid::now_v7().to_string());
        self.conn.execute(
            "INSERT INTO operations (id, kind, status, started_at) VALUES (?1, ?2, 'running', ?3)",
            params![id.0, kind.as_str(), now_ms()],
        )?;
        Ok(id)
    }

    pub fn finish_operation(
        &self,
        id: &OperationId,
        status: OperationStatus,
        summary: Option<&str>,
    ) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE operations SET status = ?2, finished_at = ?3, summary = ?4 WHERE id = ?1",
            params![id.0, status.as_str(), now_ms(), summary],
        )?;
        if n == 0 {
            return Err(JournalError::UnknownOperation(id.0.clone()));
        }
        Ok(())
    }

    /// 実行前に `pending` として 1 件記録する。
    pub fn add_entry(&self, op: &OperationId, e: &NewEntry<'_>) -> Result<i64> {
        let now = now_ms();
        self.conn
            .execute(
                "INSERT INTO entries (operation_id, target, target_kind, method, result,
                                  size_bytes, alloc_bytes, file_id, recorded_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'pending', ?5, ?6, ?7, ?8, ?8)",
                params![
                    op.0,
                    e.target,
                    e.target_kind.as_str(),
                    e.method.as_str(),
                    e.size_bytes.map(to_i64),
                    e.alloc_bytes.map(to_i64),
                    e.file_id,
                    now
                ],
            )
            .map_err(|err| match err {
                rusqlite::Error::SqliteFailure(f, _)
                    if f.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY =>
                {
                    JournalError::UnknownOperation(op.0.clone())
                }
                other => other.into(),
            })?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn set_entry_result(
        &self,
        entry_id: i64,
        result: EntryResult,
        reason: Option<&str>,
        restore_info: Option<&str>,
    ) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE entries SET result = ?2, reason = ?3,
                    restore_info = COALESCE(?4, restore_info), updated_at = ?5
             WHERE id = ?1",
            params![entry_id, result.as_str(), reason, restore_info, now_ms()],
        )?;
        if n == 0 {
            return Err(JournalError::UnknownEntry(entry_id));
        }
        Ok(())
    }

    pub fn operation(&self, id: &OperationId) -> Result<Option<Operation>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, kind, status, started_at, finished_at, summary FROM operations WHERE id = ?1",
                params![id.0],
                row_to_operation,
            )
            .optional()?)
    }

    /// 新しい順に最大 `limit` 件。
    pub fn recent_operations(&self, limit: u32) -> Result<Vec<Operation>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, status, started_at, finished_at, summary FROM operations
             ORDER BY started_at DESC, id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit], row_to_operation)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 中断した（`running` のまま残った）操作。起動時の復帰処理に使う。
    pub fn unfinished_operations(&self) -> Result<Vec<Operation>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, status, started_at, finished_at, summary FROM operations
             WHERE status = 'running' ORDER BY started_at",
        )?;
        let rows = stmt.query_map([], row_to_operation)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn entries(&self, op: &OperationId) -> Result<Vec<Entry>> {
        self.query_entries("WHERE operation_id = ?1 ORDER BY id", params![op.0])
    }

    /// 1 件。
    pub fn entry(&self, id: i64) -> Result<Option<Entry>> {
        Ok(self
            .query_entries("WHERE id = ?1", params![id])?
            .into_iter()
            .next())
    }

    /// 方法と結果で絞り込む（例：隔離中＝quarantine かつ done）。古い順。
    pub fn entries_with(&self, method: Method, result: EntryResult) -> Result<Vec<Entry>> {
        self.query_entries(
            "WHERE method = ?1 AND result = ?2 ORDER BY id",
            params![method.as_str(), result.as_str()],
        )
    }

    /// 結果が出ないまま残った記録（電源断などで中断）。起動時の復帰処理に使う。
    pub fn pending_entries(&self) -> Result<Vec<Entry>> {
        self.query_entries("WHERE result = 'pending' ORDER BY id", [])
    }

    fn query_entries(&self, filter: &str, p: impl rusqlite::Params) -> Result<Vec<Entry>> {
        let sql = format!(
            "SELECT id, operation_id, target, target_kind, method, result, size_bytes, alloc_bytes,
                    file_id, reason, restore_info, recorded_at, updated_at
             FROM entries {filter}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(p, |r| {
            Ok(Entry {
                id: r.get(0)?,
                operation_id: OperationId(r.get(1)?),
                target: r.get(2)?,
                target_kind: TargetKind::parse(&r.get::<_, String>(3)?)?,
                method: Method::parse(&r.get::<_, String>(4)?)?,
                result: EntryResult::parse(&r.get::<_, String>(5)?)?,
                size_bytes: r.get::<_, Option<i64>>(6)?.map(to_u64),
                alloc_bytes: r.get::<_, Option<i64>>(7)?.map(to_u64),
                file_id: r.get(8)?,
                reason: r.get(9)?,
                restore_info: r.get(10)?,
                recorded_at: r.get(11)?,
                updated_at: r.get(12)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn row_to_operation(r: &rusqlite::Row<'_>) -> rusqlite::Result<Operation> {
    Ok(Operation {
        id: OperationId(r.get(0)?),
        kind: OperationKind::parse(&r.get::<_, String>(1)?)?,
        status: OperationStatus::parse(&r.get::<_, String>(2)?)?,
        started_at: r.get(3)?,
        finished_at: r.get(4)?,
        summary: r.get(5)?,
    })
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// SQLite の INTEGER は i64。u64 の上限付近は飽和させる（8 EiB 超のファイルは実在しない）。
fn to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_queries_for_quarantine_and_recovery() {
        let j = Journal::open_in_memory().unwrap();
        let op = j.begin_operation(OperationKind::Cleanup).unwrap();
        let e = |t| NewEntry {
            target: t,
            target_kind: TargetKind::File,
            method: Method::Quarantine,
            size_bytes: Some(1),
            alloc_bytes: Some(1),
            file_id: None,
        };
        let a = j.add_entry(&op, &e("a")).unwrap();
        let b = j.add_entry(&op, &e("b")).unwrap();
        j.set_entry_result(a, EntryResult::Done, None, Some("{}"))
            .unwrap();
        let q = j
            .entries_with(Method::Quarantine, EntryResult::Done)
            .unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].target, "a");
        assert_eq!(j.pending_entries().unwrap()[0].id, b);
        assert_eq!(
            j.entry(a).unwrap().unwrap().restore_info.as_deref(),
            Some("{}")
        );
        assert!(j.entry(999).unwrap().is_none());
    }

    fn entry(target: &str) -> NewEntry<'_> {
        NewEntry {
            target,
            target_kind: TargetKind::File,
            method: Method::Quarantine,
            size_bytes: Some(1234),
            alloc_bytes: Some(4096),
            file_id: Some("0x0001000000000abc"),
        }
    }

    #[test]
    fn migrates_to_latest() {
        let j = Journal::open_in_memory().unwrap();
        assert_eq!(j.schema_version().unwrap(), SCHEMA_VERSION);
    }

    #[test]
    fn full_lifecycle() {
        let j = Journal::open_in_memory().unwrap();
        let op = j.begin_operation(OperationKind::Cleanup).unwrap();
        let a = j.add_entry(&op, &entry(r"C:\t\a.tmp")).unwrap();
        let b = j.add_entry(&op, &entry(r"C:\t\b.tmp")).unwrap();
        j.set_entry_result(a, EntryResult::Done, None, Some(r#"{"q":"x"}"#))
            .unwrap();
        j.set_entry_result(b, EntryResult::Skipped, Some("使用中"), None)
            .unwrap();
        j.finish_operation(&op, OperationStatus::Partial, Some(r#"{"done":1}"#))
            .unwrap();

        let o = j.operation(&op).unwrap().unwrap();
        assert_eq!(o.status, OperationStatus::Partial);
        assert!(o.finished_at.is_some());

        let es = j.entries(&op).unwrap();
        assert_eq!(es.len(), 2);
        assert_eq!(es[0].result, EntryResult::Done);
        assert_eq!(es[0].restore_info.as_deref(), Some(r#"{"q":"x"}"#));
        assert_eq!(es[0].alloc_bytes, Some(4096));
        assert_eq!(es[1].result, EntryResult::Skipped);
        assert_eq!(es[1].reason.as_deref(), Some("使用中"));
        assert!(j.unfinished_operations().unwrap().is_empty());
    }

    #[test]
    fn restore_info_is_kept_when_later_update_omits_it() {
        let j = Journal::open_in_memory().unwrap();
        let op = j.begin_operation(OperationKind::Cleanup).unwrap();
        let a = j.add_entry(&op, &entry("C:\\x")).unwrap();
        j.set_entry_result(a, EntryResult::Done, None, Some("{}"))
            .unwrap();
        j.set_entry_result(a, EntryResult::Restored, None, None)
            .unwrap();
        assert_eq!(
            j.entries(&op).unwrap()[0].restore_info.as_deref(),
            Some("{}")
        );
    }

    #[test]
    fn unknown_ids_are_errors() {
        let j = Journal::open_in_memory().unwrap();
        let ghost = OperationId("nope".into());
        assert!(matches!(
            j.add_entry(&ghost, &entry("C:\\x")),
            Err(JournalError::UnknownOperation(_))
        ));
        assert!(matches!(
            j.finish_operation(&ghost, OperationStatus::Completed, None),
            Err(JournalError::UnknownOperation(_))
        ));
        assert!(matches!(
            j.set_entry_result(999, EntryResult::Done, None, None),
            Err(JournalError::UnknownEntry(999))
        ));
    }

    #[test]
    fn interrupted_operation_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.db");
        let op = {
            let j = Journal::open(&path).unwrap();
            let op = j.begin_operation(OperationKind::Uninstall).unwrap();
            j.add_entry(&op, &entry(r"C:\app")).unwrap();
            op
            // ここで「電源断」：finish せずに閉じる
        };
        let j = Journal::open(&path).unwrap();
        let unfinished = j.unfinished_operations().unwrap();
        assert_eq!(unfinished.len(), 1);
        assert_eq!(unfinished[0].id, op);
        assert_eq!(j.entries(&op).unwrap()[0].result, EntryResult::Pending);
    }

    #[test]
    fn refuses_newer_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.db");
        {
            let c = Connection::open(&path).unwrap();
            c.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }
        assert!(matches!(
            Journal::open(&path),
            Err(JournalError::TooNew { .. })
        ));
    }

    #[test]
    fn recent_operations_newest_first() {
        let j = Journal::open_in_memory().unwrap();
        let a = j.begin_operation(OperationKind::Cleanup).unwrap();
        let b = j.begin_operation(OperationKind::Purge).unwrap();
        let ops = j.recent_operations(10).unwrap();
        assert_eq!(ops.len(), 2);
        // UUIDv7 は同一ミリ秒でも単調増加するので id で順序が決まる
        assert_eq!(ops[0].id, b);
        assert_eq!(ops[1].id, a);
    }

    #[test]
    fn check_constraints_reject_bad_values() {
        let j = Journal::open_in_memory().unwrap();
        let r = j.conn.execute(
            "INSERT INTO operations (id, kind, status, started_at) VALUES ('x', 'bogus', 'running', 0)",
            [],
        );
        assert!(r.is_err());
    }
}

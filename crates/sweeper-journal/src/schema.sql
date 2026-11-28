-- ジャーナル スキーマ v1
-- 時刻はすべて UTC の Unix ミリ秒。JSON 列は文字列で保存する。

-- 1 回の操作（片付けリストの実行、アンインストール、システム操作、復元、期限切れ削除）
CREATE TABLE operations (
    id          TEXT PRIMARY KEY,               -- UUIDv7（時刻順に並ぶ）
    kind        TEXT NOT NULL CHECK (kind IN ('cleanup', 'uninstall', 'system', 'restore', 'purge')),
    status      TEXT NOT NULL CHECK (status IN ('running', 'completed', 'partial', 'failed', 'cancelled')),
    started_at  INTEGER NOT NULL,
    finished_at INTEGER,
    summary     TEXT                             -- JSON：件数・合計サイズなど
);
CREATE INDEX operations_started ON operations (started_at);
CREATE INDEX operations_status ON operations (status);

-- 操作内の 1 件。実行前に pending で書き、結果で更新する（電源断時に pending から復帰する）
CREATE TABLE entries (
    id            INTEGER PRIMARY KEY,
    operation_id  TEXT NOT NULL REFERENCES operations (id) ON DELETE CASCADE,
    target        TEXT NOT NULL,                 -- パス、レジストリキー、アプリ ID、設定名など
    target_kind   TEXT NOT NULL CHECK (target_kind IN ('file', 'dir', 'registry', 'app', 'setting', 'command')),
    method        TEXT NOT NULL CHECK (method IN ('delete', 'quarantine', 'handler', 'command', 'uninstall', 'setting')),
    result        TEXT NOT NULL CHECK (result IN ('pending', 'done', 'skipped', 'failed', 'restored', 'purged')),
    size_bytes    INTEGER,                       -- ファイルサイズ
    alloc_bytes   INTEGER,                       -- ディスク上のサイズ（回収量の計算に使う）
    file_id       TEXT,                          -- スキャン時の File ID（再検証用）
    reason        TEXT,                          -- スキップ・失敗の理由
    restore_info  TEXT,                          -- JSON：隔離先、SDDL、タイムスタンプ、旧設定値など
    recorded_at   INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL
);
CREATE INDEX entries_operation ON entries (operation_id);
CREATE INDEX entries_result ON entries (result);

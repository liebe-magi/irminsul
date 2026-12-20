-- 物理削除時に FTS5 索引から該当本文を確実に除去する。
CREATE TRIGGER unindex_memory AFTER DELETE ON memories BEGIN
    INSERT INTO fulltext(fulltext, rowid, searchable) VALUES ('delete', old.rowid, old.searchable);
END;

-- 忘却した記録の監査控え。本文やトピック名は複製しない。
CREATE TABLE forgotten_records (
    memory_id TEXT PRIMARY KEY NOT NULL,
    chain_id TEXT NOT NULL,
    forgotten_at TEXT NOT NULL,
    forgotten_by TEXT NOT NULL,
    reason TEXT NOT NULL
) STRICT;

-- DB 固有のランダムソルト等のメタデータ。
CREATE TABLE IF NOT EXISTS forget_meta (
    key TEXT PRIMARY KEY NOT NULL,
    value BLOB NOT NULL
) STRICT;

-- 同じ主張の再抽出・再送による復活を防ぐ DB 固有ソルト付き一方向ハッシュ。本文は保持しない。
CREATE TABLE forgotten_claims (
    claim_hash TEXT PRIMARY KEY NOT NULL CHECK(length(claim_hash) = 64),
    forgotten_at TEXT NOT NULL
) STRICT;

PRAGMA user_version = 5;

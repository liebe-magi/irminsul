CREATE TABLE memories (
    id TEXT PRIMARY KEY NOT NULL,
    topic TEXT NOT NULL,
    fact TEXT NOT NULL CHECK(json_valid(fact)),
    searchable TEXT NOT NULL,
    valid_from TEXT,
    valid_until TEXT,
    recorded_at TEXT NOT NULL,
    recorded_by TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    withdrawn INTEGER NOT NULL DEFAULT 0,
    previous_id TEXT REFERENCES memories(id),
    chain_id TEXT NOT NULL,
    revisions TEXT NOT NULL DEFAULT '[]' CHECK(json_valid(revisions)),
    CHECK(valid_from IS NULL OR valid_until IS NULL OR valid_from < valid_until)
) STRICT;

CREATE INDEX memories_topic ON memories(topic);
CREATE INDEX memories_chain ON memories(chain_id);
CREATE TABLE aliases (
    alias TEXT NOT NULL,
    topic TEXT NOT NULL,
    PRIMARY KEY(alias, topic)
) STRICT;

-- 検索用テキストは不変。撤回と有効期間は必ず正本で判定する。
CREATE VIRTUAL TABLE fulltext USING fts5(searchable, content='memories', tokenize='trigram');
CREATE TRIGGER index_memory AFTER INSERT ON memories BEGIN
    INSERT INTO fulltext(rowid, searchable) VALUES (new.rowid, new.searchable);
END;

CREATE TABLE receipts (
    actor TEXT NOT NULL,
    request_id TEXT NOT NULL,
    digest BLOB NOT NULL,
    response TEXT NOT NULL,
    PRIMARY KEY(actor, request_id)
) STRICT;
PRAGMA user_version = 1;

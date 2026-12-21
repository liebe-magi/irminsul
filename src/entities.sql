-- 旧 topic は分類のまま残す。未分類は旧スキーマで入力禁止だった空文字で表す。
CREATE TABLE entities (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    normalized TEXT NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    merged_into TEXT REFERENCES entities(id) ON DELETE SET NULL
) STRICT;

CREATE TABLE entity_aliases (
    entity_id TEXT NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    alias TEXT NOT NULL,
    PRIMARY KEY(entity_id, alias)
) STRICT;

CREATE TABLE entity_events (
    entity_id TEXT NOT NULL REFERENCES entities(id) ON DELETE CASCADE,
    version INTEGER NOT NULL,
    operation TEXT NOT NULL,
    other_id TEXT REFERENCES entities(id) ON DELETE CASCADE,
    reason TEXT,
    actor TEXT NOT NULL,
    at TEXT NOT NULL,
    PRIMARY KEY(entity_id, version)
) STRICT;

-- 統合時にも元の紐付けは変更しない。解除すると元の ID ごとに検索範囲が戻る。
CREATE VIEW entity_roots AS
WITH RECURSIVE tree(id, root) AS (
    SELECT id, id FROM entities WHERE merged_into IS NULL
    UNION ALL
    SELECT e.id, t.root FROM entities e JOIN tree t ON e.merged_into=t.id
) SELECT * FROM tree;

CREATE VIEW entity_names AS
    SELECT id, normalized AS name FROM entities
    UNION ALL SELECT entity_id, alias FROM entity_aliases;

CREATE TABLE mentions (
    id TEXT PRIMARY KEY NOT NULL,
    memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
    label TEXT,
    normalized TEXT
) STRICT;
CREATE INDEX mentions_memory ON mentions(memory_id);

-- 紐付けは記録本体と独立に版管理する。NULL は対象が未確定の状態。
CREATE TABLE assignments (
    mention_id TEXT NOT NULL REFERENCES mentions(id) ON DELETE CASCADE,
    version INTEGER NOT NULL,
    entity_id TEXT REFERENCES entities(id),
    actor TEXT NOT NULL,
    at TEXT NOT NULL,
    PRIMARY KEY(mention_id, version)
) STRICT;
CREATE INDEX assignments_entity ON assignments(entity_id);
CREATE VIEW current_mentions AS
    SELECT m.rowid AS position, m.id, m.memory_id, m.label, m.normalized, a.entity_id, a.version
    FROM mentions m JOIN assignments a ON a.mention_id=m.id
    WHERE a.version=(SELECT max(version) FROM assignments WHERE mention_id=m.id);

PRAGMA user_version = 6;

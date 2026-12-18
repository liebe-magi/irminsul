-- 記録日時が変わらない撤回や期間変更も、元の操作と同じトランザクションで拾う。
CREATE TABLE dream_changes (
    seq INTEGER PRIMARY KEY,
    memory_id TEXT NOT NULL REFERENCES memories(id),
    version INTEGER NOT NULL
) STRICT;

-- 旧版では変更ごとの順序が分からないため、現存する各記録の最新版から始める。
INSERT INTO dream_changes(memory_id, version)
    SELECT id, version FROM memories ORDER BY rowid;

CREATE TRIGGER dream_insert AFTER INSERT ON memories BEGIN
    INSERT INTO dream_changes(memory_id, version) VALUES (new.id, new.version);
END;
CREATE TRIGGER dream_revision AFTER UPDATE OF version ON memories BEGIN
    INSERT INTO dream_changes(memory_id, version) VALUES (new.id, new.version);
END;

CREATE TABLE dream_runs (
    through_seq INTEGER PRIMARY KEY REFERENCES dream_changes(seq),
    actor TEXT NOT NULL,
    completed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
) STRICT;

PRAGMA user_version = 2;

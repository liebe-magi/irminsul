-- 物理削除で末尾が消えても、確定済みの変更番号を再利用しない。
DROP TRIGGER dream_insert;
DROP TRIGGER dream_revision;
ALTER TABLE dream_runs RENAME TO old_dream_runs;
ALTER TABLE dream_changes RENAME TO old_dream_changes;

CREATE TABLE dream_changes (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    memory_id TEXT NOT NULL REFERENCES memories(id),
    version INTEGER NOT NULL
) STRICT;
INSERT INTO dream_changes SELECT * FROM old_dream_changes ORDER BY seq;

CREATE TABLE dream_runs (
    through_seq INTEGER PRIMARY KEY REFERENCES dream_changes(seq),
    actor TEXT NOT NULL,
    completed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
) STRICT;
INSERT INTO dream_runs SELECT * FROM old_dream_runs;
DROP TABLE old_dream_runs;
DROP TABLE old_dream_changes;

CREATE TRIGGER dream_insert AFTER INSERT ON memories BEGIN
    INSERT INTO dream_changes(memory_id, version) VALUES (new.id, new.version);
END;
CREATE TRIGGER dream_revision AFTER UPDATE OF version ON memories BEGIN
    INSERT INTO dream_changes(memory_id, version) VALUES (new.id, new.version);
END;
PRAGMA user_version = 10;

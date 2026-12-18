-- 作業中の Markdown は読み込まず、明示的に登録したページだけを配信する。
CREATE TABLE wiki_pages (
    topic TEXT PRIMARY KEY NOT NULL,
    markdown TEXT NOT NULL,
    questions TEXT NOT NULL CHECK(json_valid(questions)),
    searchable TEXT NOT NULL,
    published_at TEXT NOT NULL,
    published_by TEXT NOT NULL
) STRICT;

CREATE TABLE wiki_sources (
    topic TEXT NOT NULL REFERENCES wiki_pages(topic) ON DELETE CASCADE,
    memory_id TEXT NOT NULL REFERENCES memories(id),
    version INTEGER NOT NULL,
    PRIMARY KEY(topic, memory_id)
) STRICT;

-- ページの置換は削除と追加を一つのトランザクションで行う。
CREATE VIRTUAL TABLE wiki_fulltext USING fts5(searchable, content='wiki_pages', tokenize='trigram');
CREATE TRIGGER wiki_insert AFTER INSERT ON wiki_pages BEGIN
    INSERT INTO wiki_fulltext(rowid, searchable) VALUES (new.rowid, new.searchable);
END;
CREATE TRIGGER wiki_delete AFTER DELETE ON wiki_pages BEGIN
    INSERT INTO wiki_fulltext(wiki_fulltext, rowid, searchable) VALUES ('delete', old.rowid, old.searchable);
END;

-- 有効期間が登録後に終了した場合は、版が同じでも「現在」の説明を再確認する。
CREATE VIEW wiki_dependencies AS
SELECT s.topic, s.memory_id, s.version, m.version AS current_version,
       m.withdrawn, m.valid_until,
       m.withdrawn OR m.version <> s.version AS invalid,
       CASE WHEN m.valid_until > p.published_at THEN m.valid_until END AS expires_at
FROM wiki_sources s
JOIN wiki_pages p ON p.topic=s.topic
JOIN memories m ON m.id=s.memory_id;

PRAGMA user_version = 3;

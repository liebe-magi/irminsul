CREATE TABLE article_checks (
    page_id TEXT PRIMARY KEY REFERENCES article_heads(id) ON DELETE CASCADE,
    page_version INTEGER NOT NULL,
    result TEXT NOT NULL CHECK(result IN ('checked','revise','unreviewed')),
    generation INTEGER NOT NULL DEFAULT 1,
    actor TEXT NOT NULL,
    at TEXT NOT NULL
) STRICT;

-- 点検はその版だけに適用する。個々の採否は前回の要更新・保留を再確認するため残す。
CREATE TRIGGER clear_article_check AFTER UPDATE OF version ON article_heads
WHEN old.version <> new.version BEGIN
    DELETE FROM article_checks WHERE page_id=old.id;
END;

CREATE TABLE article_decisions (
    page_id TEXT NOT NULL REFERENCES article_heads(id) ON DELETE CASCADE,
    memory_id TEXT NOT NULL REFERENCES memories(id) ON DELETE CASCADE,
    page_version INTEGER NOT NULL,
    memory_version INTEGER NOT NULL,
    context TEXT NOT NULL,
    decision TEXT NOT NULL,
    reason TEXT,
    generation INTEGER NOT NULL DEFAULT 1,
    actor TEXT NOT NULL,
    at TEXT NOT NULL,
    PRIMARY KEY(page_id,memory_id),
    CHECK ((decision='unreviewed' AND reason IS NULL)
        OR (reason IS NOT NULL AND (
           (decision='excluded' AND reason IN ('other_question','no_impact'))
        OR (decision='deferred' AND reason IN ('insufficient_evidence','identity'))
        OR (decision='needs_update' AND reason IN ('answer','scope','confidence','link')))))
) STRICT;
CREATE INDEX decisions_by_memory ON article_decisions(memory_id);
PRAGMA user_version=12;

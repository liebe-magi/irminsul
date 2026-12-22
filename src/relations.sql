-- 旧版の期間も保存する。根拠の現行版から当時の判断を再計算しない。
CREATE TABLE relation_versions (
    id TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(version > 0),
    from_id TEXT NOT NULL REFERENCES entities(id),
    to_id TEXT NOT NULL REFERENCES entities(id),
    kind TEXT NOT NULL,
    basis TEXT NOT NULL CHECK(basis IN ('stated','inference','planned')),
    valid_from TEXT,
    valid_until TEXT,
    occurred_at TEXT,
    reason TEXT,
    retracted INTEGER NOT NULL DEFAULT 0,
    actor TEXT NOT NULL,
    recorded_at TEXT NOT NULL,
    PRIMARY KEY(id,version),
    CHECK(from_id<>to_id),
    CHECK(valid_until IS NULL OR valid_from < valid_until),
    CHECK(occurred_at IS NULL OR (valid_from IS NULL AND valid_until IS NULL))
) STRICT;

CREATE TABLE relation_sources (
    id TEXT NOT NULL,
    version INTEGER NOT NULL,
    memory_id TEXT NOT NULL REFERENCES memories(id),
    memory_version INTEGER NOT NULL,
    PRIMARY KEY(id,version,memory_id),
    FOREIGN KEY(id,version) REFERENCES relation_versions(id,version) ON DELETE CASCADE
) STRICT;
CREATE INDEX relations_by_memory ON relation_sources(memory_id);

-- 複数の根拠に同じ対象が出る場合も、その対象を同定した言及をすべて検証する。
CREATE TABLE relation_bindings (
    id TEXT NOT NULL,
    version INTEGER NOT NULL,
    mention_id TEXT NOT NULL,
    assignment_version INTEGER NOT NULL,
    PRIMARY KEY(id,version,mention_id),
    FOREIGN KEY(id,version) REFERENCES relation_versions(id,version) ON DELETE CASCADE,
    FOREIGN KEY(mention_id,assignment_version) REFERENCES assignments(mention_id,version)
) STRICT;

-- 同定のやり直しは再照合が必要。対象の改名・統合は現在の検索先だけを変える。
CREATE VIEW resolved_relations AS
SELECT v.*,
       f.root AS from_root, t.root AS to_root,
       CASE
          WHEN v.retracted THEN 'retracted'
          WHEN f.root=t.root THEN 'same_entity'
          WHEN EXISTS (SELECT 1 FROM relation_bindings b JOIN assignments a ON a.mention_id=b.mention_id
              WHERE b.id=v.id AND b.version=v.version AND a.version>b.assignment_version)
              THEN 'assignment_changed'
          WHEN EXISTS (SELECT 1 FROM relation_sources s JOIN memories m ON m.id=s.memory_id
              WHERE s.id=v.id AND s.version=v.version AND (m.withdrawn OR m.version<>s.memory_version))
              THEN 'evidence_changed'
          ELSE 'verified'
       END AS state
FROM relation_versions v
JOIN entity_roots f ON f.id=v.from_id
JOIN entity_roots t ON t.id=v.to_id;

CREATE VIEW latest_relations AS
SELECT * FROM resolved_relations r
WHERE version=(SELECT max(version) FROM relation_versions WHERE id=r.id);

PRAGMA user_version = 7;

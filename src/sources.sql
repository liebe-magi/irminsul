-- 記憶は保管先が変わっても不変の ID と、引用時の版を参照する。
CREATE TABLE documents (
    id TEXT PRIMARY KEY NOT NULL,
    storage TEXT NOT NULL,
    key TEXT NOT NULL,
    UNIQUE(storage, key)
) STRICT;

CREATE TABLE document_versions (
    id TEXT NOT NULL REFERENCES documents(id),
    version INTEGER NOT NULL CHECK(version > 0),
    sha256 TEXT NOT NULL CHECK(length(sha256) = 64),
    registered_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
    registered_by TEXT NOT NULL,
    reviewed_at TEXT,
    reviewed_by TEXT,
    PRIMARY KEY(id, version)
) STRICT;

-- 撤回の根拠など、置換後の記憶だけからは辿れない引用も含める。
CREATE VIEW document_links AS
SELECT id AS memory_id, json_extract(fact,'$.source.document.id') AS document_id,
       json_extract(fact,'$.source.document.version') AS document_version
FROM memories WHERE json_extract(fact,'$.source.document') IS NOT NULL
UNION ALL
SELECT m.id, json_extract(r.value,'$.source.document.id'),
       json_extract(r.value,'$.source.document.version')
FROM memories m, json_each(m.revisions) r
WHERE json_extract(r.value,'$.source.document') IS NOT NULL;

PRAGMA user_version = 4;

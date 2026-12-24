-- 語の版と点検順は別。関係の版を進めずに語の説明を補える。
CREATE TABLE kind_versions (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    version INTEGER NOT NULL CHECK(version > 0),
    status TEXT NOT NULL CHECK(status IN ('unreviewed','active','retired')),
    definition TEXT CHECK(json_valid(definition)),
    aliases TEXT NOT NULL CHECK(json_valid(aliases)),
    successor TEXT,
    searchable TEXT NOT NULL,
    reason TEXT NOT NULL,
    actor TEXT NOT NULL,
    recorded_at TEXT NOT NULL,
    UNIQUE(kind,version),
    CHECK(status <> 'active' OR definition IS NOT NULL),
    CHECK(successor IS NULL OR (status='retired' AND successor<>kind))
) STRICT;

CREATE VIEW latest_kinds AS SELECT * FROM kind_versions k
WHERE version=(SELECT max(version) FROM kind_versions WHERE kind=k.kind);

-- 正規名と別名を同じ名前空間で予約する。
CREATE TABLE kind_names (
    name TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    version INTEGER NOT NULL,
    FOREIGN KEY(kind,version) REFERENCES kind_versions(kind,version)
) STRICT;
CREATE INDEX names_by_kind ON kind_names(kind);

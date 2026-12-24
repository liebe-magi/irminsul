CREATE INDEX relations_by_kind ON relation_versions(kind,recorded_at DESC,id,version);
CREATE INDEX relations_by_pair ON relation_versions(from_id,to_id,kind,basis);

INSERT INTO kind_versions(kind,version,status,aliases,searchable,reason,actor,recorded_at)
SELECT DISTINCT kind,1,'unreviewed','[]','','schema_11','migration',strftime('%Y-%m-%dT%H:%M:%fZ','now')
FROM relation_versions ORDER BY kind;
INSERT INTO kind_names SELECT kind,kind,version FROM kind_versions;

CREATE TABLE vocabulary_progress (
    id INTEGER PRIMARY KEY CHECK(id=1),
    through_seq INTEGER NOT NULL CHECK(through_seq>=0),
    sample_after TEXT NOT NULL,
    generation INTEGER NOT NULL CHECK(generation>=0)
) STRICT;
INSERT INTO vocabulary_progress VALUES(1,0,'',0);
PRAGMA user_version=11;

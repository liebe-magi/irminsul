-- 本文は公開時の版に固定する。旧版を消しても直前の版が復活しないよう公開位置を別に持つ。
CREATE TABLE article_heads (
    id TEXT PRIMARY KEY NOT NULL,
    version INTEGER NOT NULL,
    topic TEXT UNIQUE,
    legacy INTEGER NOT NULL,
    searchable TEXT NOT NULL,
    FOREIGN KEY(id,version) REFERENCES article_editions(id,version) DEFERRABLE INITIALLY DEFERRED
) STRICT;
CREATE TABLE article_editions (
    id TEXT NOT NULL,
    version INTEGER NOT NULL,
    body TEXT NOT NULL CHECK(json_valid(body)),
    actor TEXT NOT NULL,
    at TEXT NOT NULL,
    PRIMARY KEY(id,version)
) STRICT;
-- 廃止・忘却した ID を再使用すると、以前の節を引用する説明が意図せず復活する。
CREATE TABLE wiki_ids(id TEXT PRIMARY KEY NOT NULL) STRICT;
CREATE TABLE article_keys (
    page_id TEXT NOT NULL REFERENCES article_heads(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    target TEXT NOT NULL,
    PRIMARY KEY(page_id,kind,target)
) STRICT;
CREATE INDEX article_by_target ON article_keys(kind,target,page_id);
CREATE VIRTUAL TABLE article_fts USING fts5(searchable,content='article_heads',tokenize='trigram');
CREATE TRIGGER article_add AFTER INSERT ON article_heads BEGIN
    INSERT INTO article_fts(rowid,searchable) VALUES(new.rowid,new.searchable);
END;
CREATE TRIGGER article_replace AFTER UPDATE OF searchable ON article_heads BEGIN
    INSERT INTO article_fts(article_fts,rowid,searchable) VALUES('delete',old.rowid,old.searchable);
    INSERT INTO article_fts(rowid,searchable) VALUES(new.rowid,new.searchable);
END;
CREATE TRIGGER article_delete AFTER DELETE ON article_heads BEGIN
    INSERT INTO article_fts(article_fts,rowid,searchable) VALUES('delete',old.rowid,old.searchable);
END;
PRAGMA user_version=8;

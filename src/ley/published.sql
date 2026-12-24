CREATE TABLE meta(line TEXT NOT NULL,generation TEXT NOT NULL);
CREATE TABLE heads(doc TEXT PRIMARY KEY,version INTEGER,stamp TEXT NOT NULL);
CREATE TABLE editions(doc TEXT,version INTEGER,sections INTEGER,PRIMARY KEY(doc,version));
CREATE TABLE sections(doc TEXT,version INTEGER,section INTEGER,title TEXT,heading TEXT,body TEXT,searchable TEXT,
    PRIMARY KEY(doc,version,section));
CREATE VIRTUAL TABLE terms USING fts5(searchable,tokenize='trigram');
CREATE TRIGGER add_section AFTER INSERT ON sections BEGIN
    INSERT INTO terms(rowid,searchable) VALUES(new.rowid,new.searchable);
END;
CREATE TRIGGER remove_section AFTER DELETE ON sections BEGIN
    DELETE FROM terms WHERE rowid=old.rowid;
END;
CREATE TABLE nodes(id TEXT PRIMARY KEY,kind TEXT,data TEXT);
CREATE TABLE leaves(node TEXT REFERENCES nodes(id) ON DELETE CASCADE,doc TEXT,version INTEGER,section INTEGER,
    PRIMARY KEY(node,doc,version,section));
CREATE INDEX reverse_citation ON leaves(doc);

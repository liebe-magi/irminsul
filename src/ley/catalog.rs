use super::*;
use chrono::{DateTime, Utc};
use irminsul::store::normalize;
use irminsul::vocabulary;
use pulldown_cmark::{Event, Parser, Tag};
use rusqlite::{Connection, OptionalExtension, params};
use std::{fs, os::unix::fs::DirBuilderExt};

pub const PUBLIC: &str = "published.sqlite3";
const ARCHIVE: &str = "archive.sqlite3";

pub fn init(admin: &Path, public: &Path) -> Result<Value> {
    for dir in [admin, public] {
        let parent = dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        workspace::data_dir(parent)?;
        if dir.try_exists()? {
            return Err("expected a new directory".into());
        }
    }
    for dir in [admin, public] {
        fs::DirBuilder::new().mode(0o700).create(dir)?;
    }
    let admin = workspace::data_dir(admin)?;
    let public = workspace::data_dir(public)?;
    if public.starts_with(&admin) || admin.starts_with(&public) {
        return Err("use separate directories".into());
    }
    let id = Uuid::new_v4();
    let db = Connection::open(admin.join(ARCHIVE))?;
    db.execute_batch(include_str!("../kind_tables.sql"))?;
    db.execute_batch("CREATE TABLE config(line TEXT,path TEXT);
        CREATE TABLE archive(doc TEXT,version INTEGER,title TEXT,body TEXT,digest TEXT,base TEXT,PRIMARY KEY(doc,version));")?;
    fs::write(
        admin.join("DREAMING.md"),
        include_str!("../../assets/ley-dreaming.md"),
    )?;
    db.execute(
        "INSERT INTO config VALUES(?,?)",
        params![id.to_string(), public.to_str().ok_or("invalid path")?],
    )?;
    let db = Connection::open(public.join(PUBLIC))?;
    db.execute_batch(include_str!("published.sql"))?;
    db.execute(
        "INSERT INTO meta VALUES(?,?)",
        params![id.to_string(), Uuid::new_v4().to_string()],
    )?;
    Ok(json!({"line":id}))
}

fn split(body: &str) -> Vec<(String, &str)> {
    let mut headings = Vec::<(usize, String)>::new();
    let mut result = Vec::new();
    let mut start = 0;
    let mut label = String::new();
    let mut events = Parser::new(body).into_offset_iter();
    while let Some((event, span)) = events.next() {
        if let Event::Start(Tag::Heading { level, .. }) = event {
            if !body[start..span.start].trim().is_empty() {
                result.push((label, &body[start..span.start]));
            }
            start = span.start;
            let mut text = String::new();
            for (event, _) in events.by_ref() {
                match event {
                    Event::Text(s) | Event::Code(s) => text.push_str(&s),
                    Event::End(pulldown_cmark::TagEnd::Heading(_)) => break,
                    _ => (),
                }
            }
            headings.retain(|(n, _)| *n < level as usize);
            headings.push((level as usize, text));
            label = headings
                .iter()
                .map(|(_, s)| s.as_str())
                .collect::<Vec<_>>()
                .join(" / ");
        }
    }
    result.push((label, &body[start..]));
    result
}

fn head(db: &Connection, doc: &str) -> Result<Option<String>> {
    Ok(db
        .query_row("SELECT stamp FROM live.heads WHERE doc=?", [doc], |r| {
            r.get(0)
        })
        .optional()?)
}
pub fn manage(dir: &Path, op: &str, args: &[&str]) -> Result<Value> {
    // Do not hold a publication lock while waiting for the editor's input.
    let batch = if op == "compile" {
        input()?
    } else {
        Vec::new()
    };
    let mut archive = workspace::open(&dir.join(ARCHIVE), true)?;
    match (op, args) {
        ("kinds", [keyword]) => {
            return Ok(json!(vocabulary::matches(
                &archive,
                &normalize(keyword),
                20,
                0
            )?));
        }
        ("kind-edit", []) => return Ok(vocabulary::edit(&mut archive, "ley", input()?)?),
        _ => (),
    }
    let (line, path): (String, String) =
        archive.query_row("SELECT line,path FROM config", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    let path = Path::new(&path).join(PUBLIC);
    if !path.is_file() {
        return Err("publication missing".into());
    }
    archive.execute("ATTACH DATABASE ? AS live", [path.to_str().unwrap()])?;
    let db = archive.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if db.query_row("SELECT line FROM live.meta", [], |r| r.get::<_, String>(0))? != line {
        return Err("wrong publication".into());
    }
    let doc = match args.first() {
        Some(key) => Uuid::parse_str(key)?.to_string(),
        None => String::new(),
    };
    let out = match (op, args) {
        ("stage", [_, title, path]) => {
            if !path.to_lowercase().ends_with(".md")
                || title.trim().is_empty()
                || title.contains('\0')
            {
                return Err("expected title and Markdown".into());
            }
            let body = fs::read_to_string(path)?;
            if body.trim().is_empty() || body.contains('\0') {
                return Err("invalid Markdown".into());
            }
            let digest = crate::skill::sha256_hex(body.as_bytes());
            let stamp = head(&db, &doc)?;
            // A withdrawn edition or a draft based on an obsolete head needs a
            // fresh approval. A retry of the current edition keeps its number.
            let (v,same):(i64,bool)=db.query_row(
                "SELECT version, title=?1 AND digest=?2 AND
                (base IS ?3 OR EXISTS(SELECT 1 FROM live.heads h WHERE h.doc=?4 AND h.version=archive.version))
                FROM archive WHERE doc=?4 ORDER BY version DESC LIMIT 1",
                params![title,digest,stamp,doc],|r|Ok((r.get(0)?,r.get(1)?))
            ).optional()?.unwrap_or((0,false));
            let version = if same { v } else { v + 1 };
            if !same {
                db.execute(
                    "INSERT INTO archive VALUES(?,?,?,?,?,?)",
                    params![doc, version, title, body, digest, stamp],
                )?;
            }
            json!({"line":line,"document":doc,"version":version,"sha256":digest})
        }
        ("preview" | "publish", [_, v]) => {
            let version = v.parse::<i64>()?;
            let (title, body, digest, base): (String, String, String, Option<String>) = db
                .query_row(
                    "SELECT title,body,digest,base FROM archive WHERE doc=? AND version=?",
                    params![doc, version],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )?;
            if digest != crate::skill::sha256_hex(body.as_bytes()) {
                return Err("archive mismatch".into());
            }
            let sections = split(&body);
            if op == "preview" {
                let preview = sections
                    .iter()
                    .enumerate()
                    .map(|(i, (h, b))| json!({"section":i+1,"heading":h,"body":b}))
                    .collect::<Vec<_>>();
                return Ok(json!({"line":line,"document":doc,"version":version,
                    "title":title,"sha256":digest,"sections":preview}));
            }
            if base != head(&db, &doc)? {
                if db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM live.heads WHERE doc=? AND version=?)",
                    params![doc, version],
                    |r| r.get::<_, bool>(0),
                )? {
                    return Ok(json!({"document":doc,"published":version}));
                }
                return Err("publication changed; stage and review again".into());
            }
            invalidate(&db, &doc)?;
            for (i, (heading, body)) in sections.iter().enumerate() {
                db.execute(
                    "INSERT INTO live.sections VALUES(?,?,?,?,?,?,?)",
                    params![
                        doc,
                        version,
                        i as i64 + 1,
                        title,
                        heading,
                        body,
                        normalize(&format!("{title}\n{heading}\n{body}"))
                    ],
                )?;
            }
            db.execute(
                "INSERT OR REPLACE INTO live.heads VALUES(?,?,?)",
                params![doc, version, Uuid::new_v4().to_string()],
            )?;
            db.execute(
                "INSERT INTO live.editions VALUES(?,?,?)",
                params![doc, version, sections.len() as i64],
            )?;
            json!({"document":doc,"published":version})
        }
        ("stop", [_, v]) => {
            let version = v.parse::<i64>()?;
            if db.execute(
                "UPDATE live.heads SET version=NULL,stamp=? WHERE doc=? AND version=?",
                params![Uuid::new_v4().to_string(), doc, version],
            )? != 1
            {
                return Err("version conflict".into());
            }
            invalidate(&db, &doc)?;
            json!({"document":doc,"stopped":version})
        }
        ("dream", []) => {
            let mut stmt=db.prepare("SELECT doc,version,section,title,heading,body FROM live.sections ORDER BY doc,section")?;
            let sections = stmt
                .query_map([], row_section)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            return Ok(json!({"line":line,"sections":sections,"nodes":nodes(&db,"live")?}));
        }
        ("compile", []) => compile(&db, line.parse()?, batch)?,
        ("retract", [_]) => {
            let count = db.execute(
                "WITH RECURSIVE affected(id) AS (
                    SELECT ? UNION SELECT n.id FROM live.nodes n, json_each(n.data,'$.requires') p
                    JOIN affected a ON p.value=a.id
                ) DELETE FROM live.nodes WHERE id IN affected",
                [&doc],
            )?;
            if count == 0 {
                return Err("unknown node".into());
            }
            json!({"withdrawn":count})
        }
        _ => return Err(HELP.into()),
    };
    if op != "stage" {
        db.execute(
            "UPDATE live.meta SET generation=?",
            [Uuid::new_v4().to_string()],
        )?;
    }
    db.commit()?;
    Ok(out)
}

fn invalidate(db: &Connection, doc: &str) -> Result<()> {
    // Each node materializes its transitive leaf citations at approval time.
    db.execute(
        "DELETE FROM live.nodes WHERE id IN (SELECT node FROM live.leaves WHERE doc=?)",
        [doc],
    )?;
    db.execute("DELETE FROM live.sections WHERE doc=?", [doc])?;
    Ok(())
}

fn metadata(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    Ok(json!({
        "document":r.get::<_,String>(0)?, "version":r.get::<_,i64>(1)?,
        "section":r.get::<_,i64>(2)?, "title":r.get::<_,String>(3)?,
        "heading":r.get::<_,String>(4)?
    }))
}
fn row_section(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let mut item = metadata(r)?;
    item["body"] = json!(r.get::<_, String>(5)?);
    Ok(item)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    id: Uuid,
    kind: String,
    label: String,
    #[serde(default, skip_serializing)]
    define_kind: Option<vocabulary::Definition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    valid_from: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    valid_until: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    markdown: Option<String>,
    #[serde(default)]
    citations: Vec<Citation>,
    #[serde(default)]
    requires: Vec<Uuid>,
}

fn compile(db: &Connection, line: Uuid, mut batch: Vec<Node>) -> Result<Value> {
    for node in &mut batch {
        if node.label.trim().is_empty()
            || node
                .valid_from
                .zip(node.valid_until)
                .is_some_and(|(a, b)| a >= b)
            || (node.kind != "relation" && node.define_kind.is_some())
            || !matches!(node.kind.as_str(), "claim" | "entity" | "relation" | "wiki")
            || node
                .markdown
                .as_ref()
                .is_some_and(|s| node.kind != "wiki" || s.trim().is_empty())
        {
            return Err("invalid node".into());
        }
        let id = node.id.to_string();
        if node.kind == "relation"
            && (node.requires.len() < 2
                || node.requires[0] == node.requires[1]
                || (node.citations.is_empty() && node.requires.len() == 2))
        {
            return Err("relation needs distinct endpoints and evidence".into());
        }
        if node.kind == "relation" {
            node.label = vocabulary::resolve(db, "ley", &node.label, node.define_kind.take())?;
        }
        let mut citations = node.citations.clone();
        for (index, parent) in node.requires.iter().enumerate() {
            let key = parent.to_string();
            let kind: String =
                db.query_row("SELECT kind FROM live.nodes WHERE id=?", [&key], |r| {
                    r.get(0)
                })?;
            if node.kind == "relation" && index < 2 && kind != "entity" {
                return Err("expected entity".into());
            }
            let mut stmt =
                db.prepare("SELECT doc,version,section FROM live.leaves WHERE node=?")?;
            let mut rows = stmt.query([key])?;
            while let Some(r) = rows.next()? {
                citations.push(Citation {
                    line,
                    document: r.get::<_, String>(0)?.parse()?,
                    version: r.get(1)?,
                    section: r.get(2)?,
                });
            }
        }
        if citations.is_empty() {
            return Err("missing evidence".into());
        }
        db.execute(
            "INSERT INTO live.nodes VALUES(?,?,?)",
            params![id, node.kind, serde_json::to_string(&node)?],
        )?;
        for c in citations {
            if c.line!=line||!db.query_row(
                "SELECT EXISTS(SELECT 1 FROM live.sections WHERE doc=? AND version=? AND section=?)",
                params![c.document.to_string(),c.version,c.section],|r|r.get::<_,bool>(0)
            )?{
                return Err("stale or foreign evidence".into())
            }
            db.execute(
                "INSERT OR IGNORE INTO live.leaves VALUES(?,?,?,?)",
                params![id, c.document.to_string(), c.version, c.section],
            )?;
        }
    }
    Ok(json!({"compiled":batch.len()}))
}
fn nodes(db: &Connection, schema: &str) -> Result<Vec<Node>> {
    let mut stmt = db.prepare(&format!("SELECT data FROM {schema}.nodes ORDER BY rowid"))?;
    let mut out = Vec::new();
    for data in stmt.query_map([], |r| r.get::<_, String>(0))? {
        out.push(serde_json::from_str(&data?)?);
    }
    Ok(out)
}

fn visible_nodes(db: &Connection) -> Result<Vec<Node>> {
    // Parents are approved before children. A future or expired premise
    // hides descendants even when the cited document itself is current.
    let now = Utc::now();
    let mut visible = std::collections::HashSet::new();
    let mut current = nodes(db, "main")?;
    current.retain(|n| {
        n.valid_from.is_none_or(|from| from <= now)
            && n.valid_until.is_none_or(|until| now < until)
            && n.requires.iter().all(|id| visible.contains(id))
            && visible.insert(n.id)
    });
    Ok(current)
}

pub fn read(dir: &Path, request: Read) -> Result<Value> {
    let mut conn = workspace::open(&dir.join(PUBLIC), false)?;
    let db = conn.transaction()?;
    let (id, generation): (String, String) =
        db.query_row("SELECT line,generation FROM meta", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    let line: Uuid = id.parse()?;
    let denied = json!({"status":"inaccessible"});
    match request {
        Read::Get(c) if c.line == line => {
            let doc = c.document.to_string();
            let version: Option<i64> = db
                .query_row(
                    "SELECT version FROM heads WHERE doc=? AND version IS NOT NULL",
                    [&doc],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(version) = version else {
                return Ok(denied);
            };
            if version != c.version {
                if !db.query_row("SELECT EXISTS(SELECT 1 FROM editions WHERE doc=? AND version=? AND ? BETWEEN 1 AND sections)",
                    params![doc,c.version,c.section],|r|r.get::<_,bool>(0))?{return Ok(denied);}
                return Ok(json!({"status":"stale","version":version}));
            }
            let section = db
                .query_row(
                    "SELECT doc,version,section,title,heading,body FROM sections
                 WHERE doc=? AND version=? AND section=?",
                    params![doc, version, c.section],
                    row_section,
                )
                .optional()?;
            Ok(match section {
                Some(section) => json!({"status":"ok","line":line,"source":section}),
                None => denied,
            })
        }
        Read::Search(q) if q.line == line => {
            let keyword = normalize(&q.keyword);
            let limit = q.limit.unwrap_or(5);
            if keyword.is_empty()
                || keyword.contains('\0')
                || keyword.len() > 1024
                || !(1..=50).contains(&limit)
            {
                return Err("invalid search".into());
            }
            let mut offset = 0;
            if let Some(cursor) = q.cursor {
                if cursor.generation.to_string() != generation || cursor.offset < 0 {
                    return Ok(json!({"status":"restart"}));
                }
                offset = cursor.offset;
            }
            let (filter, term) = if keyword.chars().count() < 3 {
                ("instr(searchable,?1)>0", keyword.clone())
            } else {
                (
                    "rowid IN (SELECT rowid FROM terms WHERE terms MATCH ?1)",
                    format!("\"{}\"", keyword.replace('"', "\"\"")),
                )
            };
            let mut stmt = db.prepare(&format!(
                "SELECT doc,version,section,title,heading,
                 substr(body,max(1,instr(body,?4)-64),180) FROM sections
                 WHERE {filter} ORDER BY doc,section LIMIT ?2 OFFSET ?3"
            ))?;
            let mut matches = stmt
                .query_map(
                    params![term, limit as i64 + 1, offset, q.keyword.trim()],
                    |r| {
                        let mut item = metadata(r)?;
                        item["line"] = json!(line);
                        item["excerpt"] = json!(r.get::<_, String>(5)?);
                        Ok(item)
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let next = (matches.len() > limit)
                .then(|| json!({"generation":generation,"offset":offset+limit as i64}));
            matches.truncate(limit);
            Ok(json!({"status":"ok","line":line,"matches":matches,"cursor":next}))
        }
        Read::Map { line: target } if line == target => {
            let mut stmt = db.prepare(
                "SELECT doc,version,section,title,heading FROM sections ORDER BY doc,section",
            )?;
            let sections = stmt
                .query_map([], metadata)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(json!({"status":"ok","line":line,"nodes":visible_nodes(&db)?,"sections":sections}))
        }
        _ => Ok(denied),
    }
}

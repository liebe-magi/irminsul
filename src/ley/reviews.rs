//! Private review metadata, never part of the ordinary personal search index.
use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};

const FILE: &str = "ley-reviews.sqlite3";

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
struct Dependency {
    id: Uuid,
    version: i64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Decision {
    id: Uuid,
    version: i64,
    label: String,
    #[serde(default)]
    citations: Vec<Citation>,
    #[serde(default)]
    requires: Vec<Dependency>,
}

fn open(dir: &Path) -> Result<Connection> {
    let path = dir.join(FILE);
    if !path.try_exists()? {
        let tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.persist_noclobber(&path)?;
    }
    let db = workspace::open(&path, true)?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS decisions(id TEXT PRIMARY KEY,version INTEGER,data TEXT,state TEXT);")?;
    Ok(db)
}

fn current(db: &Connection) -> Result<HashMap<Uuid, Decision>> {
    let mut stmt = db.prepare("SELECT data FROM decisions")?;
    let mut all = HashMap::new();
    for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
        let d: Decision = serde_json::from_str(&row?)?;
        all.insert(d.id, d);
    }
    Ok(all)
}

fn evidence(all: &HashMap<Uuid, Decision>, root: &Decision) -> Option<HashSet<Citation>> {
    let mut seen = HashSet::new();
    let mut stack = vec![root];
    let mut citations = HashSet::new();
    while let Some(d) = stack.pop() {
        if !seen.insert(d.id) {
            continue;
        }
        citations.extend(d.citations.iter().cloned());
        for dep in &d.requires {
            let target = all.get(&dep.id)?;
            if dep.id == root.id || dep.version != target.version {
                return None;
            }
            stack.push(target);
        }
    }
    Some(citations)
}

async fn check(
    lines: &[client::Line],
    http: &reqwest::Client,
    refs: HashSet<Citation>,
) -> HashMap<Citation, String> {
    let mut states = HashMap::new();
    for c in refs {
        let status = if let Some(line) = lines.iter().find(|l| l.id == c.line && l.allow_references)
        {
            let value = client::request(http, line, Read::Get(c.clone())).await;
            value["status"].as_str().unwrap_or("unavailable").to_owned()
        } else {
            "inaccessible".to_owned()
        };
        states.insert(c, status);
    }
    states
}
#[tokio::main]
pub(super) async fn track(dir: &Path, d: Decision) -> Result<Value> {
    if d.label.trim().is_empty() || d.label.chars().count() > 100 {
        return Err("invalid private label".into());
    }
    let mut db = open(dir)?;
    let all = current(&db)?;
    let refs = evidence(&all, &d)
        .filter(|s| !s.is_empty())
        .ok_or("invalid dependencies")?;
    let states = check(&client::lines(dir)?, &client::http()?, refs).await;
    if states.values().any(|s| s != "ok") {
        return Err("evidence not current or references not allowed".into());
    }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for dep in &d.requires {
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM decisions WHERE id=? AND version=? AND state='ok')",
            params![dep.id.to_string(), dep.version],
            |r| r.get::<_, bool>(0),
        )? {
            return Err("review prerequisite first".into());
        }
    }
    let old = tx
        .query_row(
            "SELECT version FROM decisions WHERE id=?",
            [d.id.to_string()],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .unwrap_or(0);
    if old + 1 != d.version {
        return Err("decision version conflict".into());
    }
    tx.execute(
        "INSERT OR REPLACE INTO decisions VALUES(?,?,?,'ok')",
        params![d.id.to_string(), d.version, serde_json::to_string(&d)?],
    )?;
    invalidate(&tx, d.id)?;
    tx.commit()?;
    Ok(json!({"id":d.id,"version":d.version}))
}

fn invalidate(db: &Connection, id: Uuid) -> Result<()> {
    db.execute("WITH RECURSIVE affected(id) AS (
      SELECT ? UNION SELECT d.id FROM decisions d, json_each(d.data,'$.requires') p JOIN affected a ON json_extract(p.value,'$.id')=a.id
    ) UPDATE decisions SET state='stale' WHERE id IN affected AND id<>?1",[id.to_string()])?;
    Ok(())
}
pub(super) fn retire(dir: &Path, id: Uuid, version: i64) -> Result<Value> {
    let mut db = open(dir)?;
    let tx = db.transaction()?;
    if tx.execute("UPDATE decisions SET state='retired',data=json_set(data,'$.citations',json('[]'),'$.requires',json('[]'),'$.label','') WHERE id=? AND version=? AND state!='retired'",params![id.to_string(),version])?!=1{
        return Err("decision version conflict".into())
    }
    invalidate(&tx, id)?;
    tx.commit()?;
    Ok(json!({"retired":id}))
}

#[tokio::main]
pub(super) async fn review(dir: &Path) -> Result<Value> {
    let mut db = open(dir)?;
    let all = current(&db)?;
    let refs = all
        .values()
        .flat_map(|d| d.citations.iter().cloned())
        .collect();
    let states = check(&client::lines(dir)?, &client::http()?, refs).await;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for d in all.values() {
        let mut status = "stale";
        if let Some(refs) = evidence(&all, d) {
            status = ["stale", "inaccessible", "incompatible", "unavailable"]
                .into_iter()
                .find(|s| refs.iter().any(|c| states[c] == *s))
                .unwrap_or("ok");
        }
        // A stale decision can only be cleared by an explicit new version.
        tx.execute("UPDATE decisions SET state=? WHERE id=? AND version=? AND state NOT IN ('stale','retired')",params![status,d.id.to_string(),d.version])?;
    }
    tx.commit()?;
    pending(dir)
}

pub(super) fn watch(dir: &Path, seconds: u64) -> Result<Value> {
    if !(1..=86400).contains(&seconds) {
        return Err("expected 1..86400 seconds".into());
    }
    client::lines(dir)?;
    loop {
        if review(dir).is_err() {
            eprintln!("Ley Lines review failed; retrying at the next interval");
        }
        std::thread::sleep(std::time::Duration::from_secs(seconds));
    }
}
pub(super) fn list(dir: &Path) -> Result<Value> {
    let path = dir.join(FILE);
    if !path.try_exists()? {
        return Ok(json!([]));
    }
    let db = workspace::open(&path, false)?;
    let mut stmt = db.prepare(
        "SELECT json_set(data,'$.status',state) FROM decisions WHERE state!='retired' ORDER BY id",
    )?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .map(|row| Ok(serde_json::from_str::<Value>(&row?)?))
        .collect::<Result<Vec<_>>>()?;
    Ok(json!(rows))
}

pub(crate) fn pending(dir: &Path) -> Result<Value> {
    let mut rows = list(dir)?;
    if let Some(items) = rows.as_array_mut() {
        items.retain(|d| d["status"] != "ok");
        for item in items {
            *item = json!({"id":item["id"],"version":item["version"],"label":item["label"],"status":item["status"]});
        }
    }
    Ok(rows)
}

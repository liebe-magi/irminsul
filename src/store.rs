use crate::model::*;
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid_input")]
    Invalid,
    #[error("not_found")]
    Missing,
    #[error("version_conflict")]
    Conflict,
    #[error("request_id_reused")]
    Reused,
    #[error("storage_error")]
    Storage(#[from] rusqlite::Error),
    #[error("invalid_data")]
    Data(#[from] serde_json::Error),
    #[error("unsupported_schema")]
    Schema,
}

pub(crate) type Result<T> = std::result::Result<T, Error>;
pub const SCHEMA: i64 = 3;

pub fn migrate(db: &mut Connection) -> Result<()> {
    db.execute_batch("PRAGMA foreign_keys = ON;")?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = tx.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?;
    if !(0..=SCHEMA).contains(&version) {
        return Err(Error::Schema);
    }
    if version < 1 {
        tx.execute_batch(include_str!("schema.sql"))?;
    }
    if version < 2 {
        tx.execute_batch(include_str!("dreaming.sql"))?;
    }
    if version < 3 {
        tx.execute_batch(include_str!("wiki.sql"))?;
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn timestamp(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

pub(crate) fn normalize(s: &str) -> String {
    s.trim().nfkc().collect::<String>().to_lowercase()
}

pub(crate) fn check(s: &str) -> Result<()> {
    if s.trim().is_empty() || s.contains('\0') {
        return Err(Error::Invalid);
    }
    Ok(())
}

// 再送判定と変更を一緒に確定する。応答控えに本文を複製しない。
fn write(
    db: &mut Connection,
    actor: &str,
    request_id: Uuid,
    input: &impl Serialize,
    apply: impl FnOnce(&Connection) -> Result<Value>,
) -> Result<Value> {
    let digest = Sha256::digest(serde_json::to_vec(input)?);
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let key = request_id.to_string();
    let receipt = tx
        .query_row(
            "SELECT digest, response FROM receipts WHERE actor=?1 AND request_id=?2",
            params![actor, key],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    if let Some((previous, response)) = receipt {
        if previous != digest[..] {
            return Err(Error::Reused);
        }
        return Ok(serde_json::from_str(&response)?);
    }
    let response = apply(&tx)?;
    tx.execute(
        "INSERT INTO receipts VALUES (?1,?2,?3,?4)",
        params![actor, key, &digest[..], response.to_string()],
    )?;
    tx.commit()?;
    Ok(response)
}

struct Entry<'a> {
    topic: &'a str,
    fact: &'a Fact,
    start: Option<String>,
    end: Option<String>,
    previous: Option<&'a str>,
    chain: Option<&'a str>,
}

impl Entry<'_> {
    fn insert(&self, db: &Connection, actor: &str, now: &str) -> Result<Value> {
        check(&self.fact.text)?;
        check(&self.fact.source.reference)?;
        let id = Uuid::new_v4().to_string();
        db.execute(
            "INSERT INTO memories(id, topic, fact, searchable, valid_from, valid_until,
             recorded_at, recorded_by, previous_id, chain_id)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                id,
                self.topic,
                serde_json::to_string(self.fact)?,
                normalize(&self.fact.text),
                self.start,
                self.end,
                now,
                actor,
                self.previous,
                self.chain.unwrap_or(&id)
            ],
        )?;
        let state = status(false, self.end.as_deref(), self.start.as_deref(), now);
        Ok(json!({"id": id, "version": 1, "status": state}))
    }
}

fn status(withdrawn: bool, end: Option<&str>, start: Option<&str>, now: &str) -> &'static str {
    if withdrawn {
        "withdrawn"
    } else if end.is_some_and(|t| t <= now) {
        "ended"
    } else if start.is_some_and(|t| t > now) {
        "scheduled"
    } else {
        "current"
    }
}

pub fn record(db: &mut Connection, actor: &str, req: Record) -> Result<Value> {
    write(db, actor, req.request_id, &req, |tx| {
        let topic = normalize(&req.topic);
        check(&topic)?;
        if Uuid::parse_str(&topic).is_ok() {
            return Err(Error::Invalid);
        }
        for alias in &req.aliases {
            let alias = normalize(alias);
            check(&alias)?;
            if Uuid::parse_str(&alias).is_ok() {
                return Err(Error::Invalid);
            }
            tx.execute(
                "INSERT OR IGNORE INTO aliases VALUES (?1,?2)",
                params![alias, topic],
            )?;
        }
        Entry {
            topic: &topic,
            fact: &req.fact,
            start: req.valid_from.map(timestamp),
            end: None,
            previous: None,
            chain: None,
        }
        .insert(tx, actor, &timestamp(Utc::now()))
    })
}

pub fn correct(db: &mut Connection, actor: &str, req: Correct) -> Result<Value> {
    write(db, actor, req.request_id, &req, |tx| {
        check(&req.reason)?;
        let id = req.id.to_string();
        let (topic, version, start, end, chain, withdrawn) = tx
            .query_row(
                "SELECT topic, version, valid_from, valid_until, chain_id, withdrawn
             FROM memories WHERE id=?1",
                [&id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, bool>(5)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Error::Missing)?;
        if version != req.version || withdrawn {
            return Err(Error::Conflict);
        }
        let now = timestamp(Utc::now());
        let mut old_end = end.clone();
        let mut new_start = start.clone();
        let (kind, source, next) = match &req.revision {
            Revision::Correct { replacement } => {
                ("correct", &replacement.source, Some(replacement))
            }
            Revision::Change { at, replacement } => {
                let at = timestamp(*at);
                if end.is_some() || start.as_ref().is_some_and(|s| s >= &at) {
                    return Err(Error::Invalid);
                }
                old_end = Some(at.clone());
                new_start = Some(at);
                ("change", &replacement.source, Some(replacement))
            }
            Revision::Retract { source } => ("retract", source, None),
        };
        check(&source.reference)?;
        let revision = json!({"kind":kind,"reason":req.reason,"source":source,"by":actor,"at":now});
        let withdrawn = !matches!(req.revision, Revision::Change { .. });
        tx.execute(
            "UPDATE memories SET version=version+1, withdrawn=?1, valid_until=?2,
                    revisions=json_insert(revisions, '$[#]', json(?3)) WHERE id=?4",
            params![withdrawn, old_end, revision.to_string(), id],
        )?;
        let new = next
            .map(|fact| {
                Entry {
                    topic: &topic,
                    fact,
                    start: new_start,
                    end,
                    previous: Some(&id),
                    chain: Some(&chain),
                }
                .insert(tx, actor, &now)
            })
            .transpose()?;
        let state = status(withdrawn, old_end.as_deref(), start.as_deref(), &now);
        Ok(json!({"old": {"id": id, "version": version+1, "status": state}, "new": new}))
    })
}

pub enum Lookup {
    Search(Search),
    Get(Get),
}

pub fn lookup(db: &Connection, lookup: Lookup) -> Result<Value> {
    let (key, at, exact, history) = match lookup {
        Lookup::Search(req) => (normalize(&req.query), req.at, false, req.history),
        Lookup::Get(req) => (normalize(&req.key), req.at, true, req.history),
    };
    check(&key)?;
    if history && at.is_some() {
        return Err(Error::Invalid);
    }
    // 正本の読み出しと Wiki の版検査の間に他の接続の訂正を挟まない。
    let tx = db.unchecked_transaction()?;
    let when = timestamp(at.unwrap_or_else(Utc::now));
    let mut needle = key.clone();
    let predicate = if exact {
        if let Ok(id) = Uuid::parse_str(&key) {
            needle = id.to_string();
            if history {
                "chain_id = (SELECT chain_id FROM memories WHERE id=?1)"
            } else {
                "id=?1"
            }
        } else {
            "topic=?1 OR topic IN (SELECT topic FROM aliases WHERE alias=?1)"
        }
    } else if key.chars().count() < 3 {
        "instr(searchable,?1) OR instr(topic,?1) OR topic IN (SELECT topic FROM aliases WHERE instr(alias,?1))"
    } else {
        // MATCH の演算子や型番中のハイフンもリテラルとして扱う。
        needle = format!("\"{}\"", key.replace('"', "\"\""));
        "rowid IN (SELECT rowid FROM fulltext WHERE fulltext MATCH ?1)
         OR instr(topic,?2) OR topic IN (SELECT topic FROM aliases WHERE instr(alias,?2))"
    };
    let sql = format!(
        "SELECT id,topic,fact,valid_from,valid_until,recorded_at,recorded_by,version,
                withdrawn,previous_id,revisions FROM memories
         WHERE ({predicate}) AND (?3 OR (
            NOT withdrawn AND (valid_from <= ?4 OR (valid_from IS NULL AND NOT ?5))
            AND (valid_until IS NULL OR ?4 < valid_until)))
         ORDER BY recorded_at, rowid"
    );
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query(params![needle, key, history, when, at.is_some()])?;
    let records = read_records(rows, &when, history)?;
    if history || at.is_some() {
        return Ok(json!({"records":records}));
    }
    let wiki = crate::wiki::lookup(&tx, &key, exact, &records, &when)?;
    Ok(json!({"records":records,"wiki":wiki}))
}

pub(crate) fn read_records(
    mut rows: rusqlite::Rows<'_>,
    when: &str,
    history: bool,
) -> Result<Vec<Value>> {
    let mut records = vec![];
    while let Some(r) = rows.next()? {
        let start = r.get::<_, Option<String>>(3)?;
        let end = r.get::<_, Option<String>>(4)?;
        let status = status(r.get(8)?, end.as_deref(), start.as_deref(), when);
        let mut record = json!({
            "id":r.get::<_,String>(0)?, "topic":r.get::<_,String>(1)?,
            "fact":serde_json::from_str::<Value>(&r.get::<_,String>(2)?)?,
            "valid_from":start,"valid_until":end,
            "recorded_at":r.get::<_,String>(5)?, "recorded_by":r.get::<_,String>(6)?,
            "version":r.get::<_,i64>(7)?, "status":status,
            "previous_id":r.get::<_,Option<String>>(9)?
        });
        if history {
            record["revisions"] = serde_json::from_str(&r.get::<_, String>(10)?)?;
        }
        records.push(record);
    }
    Ok(records)
}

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
    #[error("duplicate_claim")]
    Duplicate,
    #[error("storage_error")]
    Storage(#[from] rusqlite::Error),
    #[error("invalid_data")]
    Data(#[from] serde_json::Error),
    #[error("unsupported_schema")]
    Schema,
}

pub(crate) type Result<T> = std::result::Result<T, Error>;
pub const SCHEMA: i64 = 4;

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
    if version < 4 {
        tx.execute_batch(include_str!("sources.sql"))?;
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

fn validate_source(db: &Connection, source: &Source) -> Result<()> {
    check(&source.reference)?;
    if let Some(doc) = &source.document {
        let current: Option<i64> = db.query_row(
            "SELECT max(version) FROM document_versions WHERE id=?1",
            [doc.id.to_string()],
            |row| row.get(0),
        )?;
        if current.ok_or(Error::Missing)? != doc.version {
            return Err(Error::Conflict);
        }
    }
    Ok(())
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
        validate_source(tx, &req.fact.source)?;
        // 別の実行で同じ主張を再抽出しても、撤回済みの記憶まで復活させない。
        if let Some(doc) = &req.fact.source.document
            && tx
                .prepare(
                    "SELECT 1 FROM memories WHERE topic=?1 AND searchable=?2
                 AND json_extract(fact,'$.source.document.id')=?3
                 AND json_extract(fact,'$.source.reference')=?4 AND valid_from IS ?5
                 AND (?5 IS NOT NULL OR json_extract(fact,'$.occurred_at') IS ?6)",
                )?
                .exists(params![
                    topic,
                    normalize(&req.fact.text),
                    doc.id.to_string(),
                    req.fact.source.reference,
                    req.valid_from.map(timestamp),
                    req.fact.occurred_at.map(fact_time)
                ])?
        {
            return Err(Error::Duplicate);
        }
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
        validate_source(tx, source)?;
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

// fact は chrono の JSON 表現で保存され、小数秒の桁数が固定の期間列とは異なる。
fn fact_time(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::AutoSi, true)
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
            NOT withdrawn AND (valid_from <= ?4 OR (valid_from IS NULL AND
                (?5 IS NULL OR json_extract(fact,'$.occurred_at')=?5)))
            AND (valid_until IS NULL OR ?4 < valid_until)))
         ORDER BY recorded_at, rowid"
    );
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query(params![needle, key, history, when, at.map(fact_time)])?;
    let mut records = read_records(&tx, rows, &when, history)?;
    if at.is_some() {
        for record in &mut records {
            record["time_match"] = json!(if record["valid_from"].is_null() {
                "occurrence"
            } else {
                "interval"
            });
        }
    }
    if history || at.is_some() {
        return Ok(json!({"records":records}));
    }
    let wiki = crate::wiki::lookup(&tx, &key, exact, &records, &when)?;
    Ok(json!({"records":records,"wiki":wiki}))
}

// 未確認の最新版が引用版より新しい間だけ、回答に必要な版情報を示す。
// 原本のパスや本文は参照せず、確認後も引用時の版を維持する。
pub(crate) fn pending_sources(
    db: &Connection,
    memory_id: Option<&str>,
    wiki_topic: Option<&str>,
) -> Result<Vec<Value>> {
    let mut stmt = db.prepare_cached(
        "SELECT DISTINCT v.id, json_extract(m.fact,'$.source.document.version'), v.version
         FROM memories m JOIN document_versions v ON v.id=json_extract(m.fact,'$.source.document.id')
         WHERE m.id IN (SELECT ?1 UNION ALL SELECT memory_id FROM wiki_sources WHERE topic=?2)
           AND v.reviewed_at IS NULL AND v.version > json_extract(m.fact,'$.source.document.version')
           AND v.version=(SELECT max(version) FROM document_versions WHERE id=v.id)
         ORDER BY 1,2"
    )?;
    let mut rows = stmt.query(params![memory_id, wiki_topic])?;
    let mut updates = Vec::new();
    while let Some(row) = rows.next()? {
        updates.push(json!({"id":row.get::<_,String>(0)?,
            "cited_version":row.get::<_,i64>(1)?, "latest_version":row.get::<_,i64>(2)?}));
    }
    Ok(updates)
}

pub(crate) fn read_records(
    db: &Connection,
    mut rows: rusqlite::Rows<'_>,
    when: &str,
    history: bool,
) -> Result<Vec<Value>> {
    let mut records = vec![];
    while let Some(r) = rows.next()? {
        let start = r.get::<_, Option<String>>(3)?;
        let end = r.get::<_, Option<String>>(4)?;
        let status = status(r.get(8)?, end.as_deref(), start.as_deref(), when);
        let id: String = r.get(0)?;
        let mut record = json!({
            "id":id, "topic":r.get::<_,String>(1)?,
            "fact":serde_json::from_str::<Value>(&r.get::<_,String>(2)?)?,
            "valid_from":start,"valid_until":end,
            "recorded_at":r.get::<_,String>(5)?, "recorded_by":r.get::<_,String>(6)?,
            "version":r.get::<_,i64>(7)?, "status":status,
            "previous_id":r.get::<_,Option<String>>(9)?
        });
        if record["fact"]["source"]["document"].is_object() {
            let updates = pending_sources(db, Some(&id), None)?;
            if !updates.is_empty() {
                record["pending_sources"] = json!(updates);
            }
        }
        if history {
            record["revisions"] = serde_json::from_str(&r.get::<_, String>(10)?)?;
        }
        records.push(record);
    }
    Ok(records)
}

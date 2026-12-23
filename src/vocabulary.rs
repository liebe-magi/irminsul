//! 台帳は世界樹ごとに育てる。語の版は既存の関係や Wiki の引用から独立している。
use crate::store::{Error, Result, check, normalize, timestamp};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    meaning: String,
    from_role: String,
    to_role: String,
    distinction: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    kind: String,
    version: i64,
    reason: String,
    definition: Option<Definition>,
    aliases: Option<Vec<String>>,
    status: Option<String>,
    successor: Option<String>,
}

pub fn verify(db: &Connection) -> Result<()> {
    if !db.prepare("SELECT 1 FROM vocabulary_progress WHERE id=1 AND generation>=0
            AND sample_after IS NOT NULL AND through_seq<=coalesce((SELECT max(seq) FROM kind_versions),0)")?.exists([])?
        || db.prepare("SELECT 1 FROM relation_versions r WHERE NOT EXISTS
            (SELECT 1 FROM kind_names n WHERE n.name=r.kind AND n.kind=r.kind)")?.exists([])?
        || db.prepare("WITH expected AS (
            SELECT kind AS name,kind,version FROM latest_kinds
            UNION ALL SELECT a.value,k.kind,k.version FROM latest_kinds k,json_each(k.aliases) a
        ) SELECT 1 FROM expected e FULL JOIN kind_names n USING(name,kind,version)
            WHERE n.name IS NULL OR e.name IS NULL")?.exists([])?
    {
        return Err(Error::Schema);
    }
    Ok(())
}

fn lookup(db: &Connection, name: &str) -> Result<Option<String>> {
    check(name)?;
    Ok(db
        .query_row("SELECT kind FROM kind_names WHERE name=?1", [name], |r| {
            r.get(0)
        })
        .optional()?)
}

pub(crate) fn canonical(db: &Connection, name: &str) -> Result<String> {
    let name = normalize(name);
    if let Some(kind) = lookup(db, &name)? {
        return Ok(kind);
    }
    let candidates = matches(db, &name, 5, 0)?;
    Err(Error::UnknownKind(
        json!({"kind":name,"candidates":candidates}),
    ))
}

pub(crate) fn resolve(
    db: &Connection,
    actor: &str,
    name: &str,
    definition: Option<Definition>,
) -> Result<String> {
    if let Some(definition) = definition {
        let kind = normalize(name);
        if !kind
            .split('_')
            .all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase()))
        {
            return Err(Error::Invalid);
        }
        if lookup(db, &kind)?.is_some() {
            return Err(Error::KindNameConflict(kind));
        }
        save(
            db,
            actor,
            Edit {
                kind: kind.clone(),
                version: 0,
                reason: definition.distinction.clone(),
                definition: Some(definition),
                aliases: None,
                status: Some("active".into()),
                successor: None,
            },
        )?;
        return Ok(kind);
    }
    let kind = canonical(db, name)?;
    let current = entry(db, &kind)?;
    if current["status"] != "active" {
        return Err(Error::UnavailableKind(current));
    }
    Ok(kind)
}

pub fn edit(db: &mut Connection, actor: &str, mut edit: Edit) -> Result<Value> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    edit.kind = normalize(&edit.kind);
    let prior = entry(&tx, &edit.kind)?;
    if prior["version"] != edit.version {
        return Err(Error::Conflict);
    }
    if edit.definition.is_none()
        && edit.aliases.is_none()
        && edit.status.is_none()
        && edit.successor.is_none()
    {
        return Err(Error::Invalid);
    }
    if edit.definition.is_none() {
        edit.definition = serde_json::from_value(prior["definition"].clone())?;
    }
    if edit.aliases.is_none() {
        edit.aliases = Some(serde_json::from_value(prior["aliases"].clone())?);
    }
    if edit.status.is_none() {
        edit.status = Some(prior["status"].as_str().ok_or(Error::Schema)?.to_owned());
    }
    if prior["status"] == "retired" {
        if edit.status.as_deref() != Some("retired") {
            return Err(Error::Invalid);
        }
        if edit.successor.is_none() {
            edit.successor = serde_json::from_value(prior["successor"].clone())?;
        }
    }
    let result = save(&tx, actor, edit)?;
    // 再送や表記の正規化だけで週次の点検対象を増やさない。
    if ["definition", "aliases", "status", "successor"]
        .iter()
        .all(|&key| prior[key] == result[key])
    {
        return Err(Error::Duplicate);
    }
    tx.commit()?;
    Ok(result)
}

fn save(db: &Connection, actor: &str, edit: Edit) -> Result<Value> {
    let Edit {
        kind,
        version,
        reason,
        definition,
        aliases,
        status,
        successor,
    } = edit;
    check(&reason)?;
    let status = status.ok_or(Error::Invalid)?;
    if !matches!(status.as_str(), "active" | "retired")
        || (status == "active" && definition.is_none())
    {
        return Err(Error::Invalid);
    }
    let mut searchable = String::new();
    if let Some(d) = &definition {
        let parts = [&d.meaning, &d.from_role, &d.to_role, &d.distinction];
        for part in parts {
            check(part)?;
        }
        searchable = normalize(&parts.map(String::as_str).join("\n"));
    }
    let successor = successor.map(|s| normalize(&s));
    if let Some(next) = &successor
        && (status != "retired" || next == &kind || entry(db, next)?["status"] != "active")
    {
        return Err(Error::Invalid);
    }
    let mut aliases: Vec<_> = aliases
        .unwrap_or_default()
        .iter()
        .map(|s| normalize(s))
        .collect();
    aliases.sort();
    for (i, name) in aliases.iter().enumerate() {
        check(name)?;
        if name == &kind
            || (i > 0 && aliases[i - 1] == *name)
            || lookup(db, name)?.is_some_and(|owner| owner != kind)
        {
            return Err(Error::KindNameConflict(name.clone()));
        }
    }
    let version = version + 1;
    db.execute("INSERT INTO kind_versions(kind,version,status,definition,aliases,successor,searchable,reason,actor,recorded_at)
        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![kind,version,status,definition.map(|d|serde_json::to_string(&d)).transpose()?,
            serde_json::to_string(&aliases)?,successor,searchable,reason,actor,timestamp(Utc::now())])?;
    db.execute("DELETE FROM kind_names WHERE kind=?1", [&kind])?;
    let mut insert = db.prepare("INSERT INTO kind_names VALUES(?1,?2,?3)")?;
    for name in std::iter::once(&kind).chain(&aliases) {
        insert.execute(params![name, kind, version])?;
    }
    entry(db, &kind)
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let field = |name: &str| r.get::<_, String>(name);
    let json_field = |name: &str| -> rusqlite::Result<Value> {
        let index = r.as_ref().column_index(name)?;
        let text = r.get::<_, Option<String>>(index)?;
        serde_json::from_str(text.as_deref().unwrap_or("null")).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(
                index,
                rusqlite::types::Type::Text,
                Box::new(e),
            )
        })
    };
    Ok(
        json!({"kind":field("kind")?,"version":r.get::<_,i64>("version")?,"seq":r.get::<_,i64>("seq")?,
        "status":field("status")?,"definition":json_field("definition")?,"aliases":json_field("aliases")?,
        "successor":r.get::<_,Option<String>>("successor")?,"reason":field("reason")?,
        "actor":field("actor")?,"recorded_at":field("recorded_at")?}),
    )
}

fn entry(db: &Connection, kind: &str) -> Result<Value> {
    db.query_row("SELECT * FROM latest_kinds WHERE kind=?1", [kind], row)
        .optional()?
        .ok_or(Error::Missing)
}

fn matches(db: &Connection, query: &str, limit: i64, offset: i64) -> Result<Vec<Value>> {
    // 完全一致、部分一致、説明の順。候補だけを返し、用例や集計は必要なときに取得する。
    let mut stmt = db.prepare(
        "SELECT k.* FROM latest_kinds k JOIN (
        SELECT kind,min(priority) AS rank FROM (
            SELECT kind,CASE WHEN name=?1 THEN 0 ELSE 1 END AS priority
                FROM kind_names WHERE instr(name,?1)>0
            UNION ALL SELECT kind,2 FROM latest_kinds WHERE instr(searchable,?1)>0
        ) GROUP BY kind
    ) hits USING(kind) ORDER BY hits.rank,k.kind LIMIT ?2 OFFSET ?3",
    )?;
    Ok(stmt
        .query_map(params![query, limit, offset], row)?
        .collect::<rusqlite::Result<_>>()?)
}

fn examples(db: &Connection, kind: &str, include_first: bool) -> Result<Vec<Value>> {
    // 初出と直近の用例を関係の版から引き直す。忘却した ID は台帳に残さない。
    let mut stmt = db.prepare_cached(
        "WITH first_use AS (
            SELECT id,version FROM relation_versions WHERE kind=?1 AND ?2
            ORDER BY recorded_at,id,version LIMIT 1
         ), recent AS (
            SELECT id,version FROM relation_versions v WHERE kind=?1 AND NOT retracted
            AND version=(SELECT max(version) FROM relation_versions WHERE id=v.id)
            ORDER BY recorded_at DESC,id LIMIT 3
         )
         SELECT r.id,r.version,r.from_id,r.to_id,r.basis,r.state,r.recorded_at,
                (r.id,r.version) IN first_use AS initial
         FROM resolved_relations r WHERE (r.id,r.version) IN
            (SELECT * FROM first_use UNION SELECT * FROM recent)
         ORDER BY initial DESC,r.recorded_at DESC,r.id LIMIT ?3",
    )?;
    let limit = if include_first { 3 } else { 1 };
    let rows = stmt.query_map(params![kind, include_first, limit], |r| {
        Ok(json!({
            "kind": kind, "id": r.get::<_,String>(0)?, "version": r.get::<_,i64>(1)?,
            "from_id": r.get::<_,String>(2)?, "to_id": r.get::<_,String>(3)?,
            "basis": r.get::<_,String>(4)?, "state": r.get::<_,String>(5)?,
            "recorded_at": r.get::<_,String>(6)?
        }))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn list(
    db: &Connection,
    query: Option<&str>,
    kind: Option<&str>,
    history: bool,
    limit: i64,
    offset: i64,
) -> Result<Value> {
    let db = db.unchecked_transaction()?;
    if !(1..=100).contains(&limit)
        || offset < 0
        || history && kind.is_none()
        || query.is_some() && kind.is_some()
    {
        return Err(Error::Invalid);
    }
    let mut items = if let Some(name) = kind {
        let name = canonical(&db, name)?;
        if !history {
            let mut item = entry(&db, &name)?;
            item["examples"] = json!(examples(&db, &name, true)?);
            return Ok(item);
        }
        db.prepare(
            "SELECT * FROM kind_versions WHERE kind=?1 ORDER BY version DESC LIMIT ?2 OFFSET ?3",
        )?
        .query_map(params![name, limit + 1, offset], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?
    } else if let Some(q) = query {
        let q = normalize(q);
        check(&q)?;
        matches(&db, &q, limit + 1, offset)?
    } else {
        db.prepare("SELECT * FROM latest_kinds ORDER BY kind LIMIT ?1 OFFSET ?2")?
            .query_map(params![limit + 1, offset], row)?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let more = items.len() > limit as usize;
    items.truncate(limit as usize);
    let mut out = json!({"more":more,"offset":offset,"limit":limit});
    if query.is_none() && kind.is_none() {
        out["scope"] = json!("latest_all_periods");
        let mut stmt = db.prepare(
            "SELECT basis,state,count(*) FROM latest_relations
            WHERE kind=?1 GROUP BY basis,state",
        )?;
        for item in &mut items {
            let mut rows = stmt.query([item["kind"].as_str().ok_or(Error::Schema)?])?;
            let mut count = 0;
            let mut basis = std::collections::BTreeMap::<String, i64>::new();
            let mut states = std::collections::BTreeMap::<String, i64>::new();
            while let Some(r) = rows.next()? {
                let n = r.get::<_, i64>(2)?;
                count += n;
                *basis.entry(r.get(0)?).or_default() += n;
                *states.entry(r.get(1)?).or_default() += n;
            }
            item["count"] = json!(count);
            item["by_basis"] = json!(basis);
            item["by_state"] = json!(states);
        }
    }
    out["items"] = Value::Array(items);
    Ok(out)
}

// 読み取った範囲は不変の語の版で固定する。点検中に追加した版は次の点検に残す。
pub(crate) fn review(db: &mut Connection, finish: Option<&str>) -> Result<Value> {
    let tx = db.transaction_with_behavior(if finish.is_some() {
        TransactionBehavior::Immediate
    } else {
        TransactionBehavior::Deferred
    })?;
    let (after, cursor, generation): (i64, String, i64) = tx.query_row(
        "SELECT through_seq,sample_after,generation FROM vocabulary_progress WHERE id=1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let end = if let Some(token) = finish {
        token
            .split_once('.')
            .and_then(|(seq, _)| seq.parse::<i64>().ok())
            .ok_or(Error::Conflict)?
    } else {
        i64::MAX
    };
    let items = tx
        .prepare("SELECT * FROM kind_versions WHERE seq>?1 AND seq<=?2 ORDER BY seq LIMIT 25")?
        .query_map(params![after, end], row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let through = items
        .last()
        .and_then(|i| i["seq"].as_i64())
        .unwrap_or(after);
    let remaining: i64 = tx.query_row(
        "SELECT count(*) FROM kind_versions WHERE seq>?1",
        [through],
        |r| r.get(0),
    )?;
    // 更新の少ない語にも順番が回るように、登録済みの語を巡回する。
    let names=tx.prepare("SELECT kind FROM kind_versions WHERE version=1 AND seq<=?1
        AND EXISTS(SELECT 1 FROM relation_versions r WHERE r.kind=kind_versions.kind AND NOT retracted
            AND version=(SELECT max(version) FROM relation_versions WHERE id=r.id))
        ORDER BY kind<=?2,kind LIMIT 3")?
        .query_map(params![through,cursor],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut samples = Vec::new();
    for kind in &names {
        samples.extend(examples(&tx, kind, false)?);
    }
    let mut batch = json!({"mode":"vocabulary","generation":generation,"after":after,"through":through,
        "items":items,"samples":samples});
    let token = format!(
        "{through}.{:x}",
        Sha256::digest(serde_json::to_vec(&batch)?)
    );
    if let Some(expected) = finish {
        if expected != token || items.is_empty() && samples.is_empty() {
            return Err(Error::Conflict);
        }
        tx.execute("UPDATE vocabulary_progress SET through_seq=?1,sample_after=?2,generation=generation+1 WHERE id=1",
            params![through,names.last().unwrap_or(&cursor)])?;
        tx.commit()?;
        return Ok(json!({"mode":"vocabulary","through":through,"complete":remaining==0}));
    }
    batch["remaining"] = json!(remaining);
    batch["more"] = json!(remaining > 0);
    if !items.is_empty() || !samples.is_empty() {
        batch["token"] = json!(token);
    }
    Ok(batch)
}

//! 関係の根拠は原記録だけ。関係や Wiki の引用を再び証拠にはできない。
use crate::store::{Error, Result, check, normalize, pending_sources, timestamp};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    Create {
        relation: Relation,
    },
    Replace {
        id: Uuid,
        version: i64,
        relation: Relation,
    },
    Retract {
        id: Uuid,
        version: i64,
        reason: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relation {
    from: Uuid,
    to: Uuid,
    kind: String,
    basis: Basis,
    reason: Option<String>,
    sources: Vec<Citation>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Basis {
    Stated,
    Inference,
    Planned,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Citation {
    id: Uuid,
    version: i64,
}

#[derive(Default)]
struct Window {
    start: Option<String>,
    end: Option<String>,
    instant: Option<String>,
    unknown: bool,
}

impl Window {
    // 根拠を増やしても期間は広がらない。時点不明の前提があれば期間は確定できない。
    fn intersect(&mut self, db: &Connection, citation: &Citation) -> Result<()> {
        let (version, withdrawn, kind, start, end, occurred) = db.query_row(
            "SELECT version,withdrawn,json_extract(fact,'$.source.kind'),valid_from,valid_until,
                json_extract(fact,'$.occurred_at') FROM memories WHERE id=?1",
            [citation.id.to_string()],
            |r| Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, bool>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
            )),
        ).optional()?.ok_or(Error::Missing)?;
        if version != citation.version {
            return Err(Error::Conflict);
        }
        if withdrawn {
            return Err(Error::AlreadyWithdrawn);
        }
        if kind == "inference" {
            return Err(Error::Invalid);
        }
        if let Some(start) = start {
            self.start = self.start.take().max(Some(start));
        } else if let Some(at) = occurred {
            let at = timestamp(at.parse().map_err(|_| Error::Invalid)?);
            if self.instant.replace(at.clone()).is_some_and(|t| t != at) {
                return Err(Error::Invalid);
            }
        } else {
            self.unknown = true;
        }
        if let Some(end) = end
            && self.end.as_ref().is_none_or(|existing| end < *existing)
        {
            self.end = Some(end);
        }
        if self.end.as_ref().is_some_and(|e| {
            self.start.as_ref().is_some_and(|s| s >= e)
                || self.instant.as_ref().is_some_and(|i| i >= e)
        }) || self
            .instant
            .as_ref()
            .is_some_and(|i| self.start.as_ref().is_some_and(|s| i < s))
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

fn publish(
    db: &Connection,
    actor: &str,
    id: &str,
    version: i64,
    mut relation: Relation,
) -> Result<()> {
    let kind = normalize(&relation.kind);
    check(&kind)?;
    if let Some(reason) = &relation.reason {
        check(reason)?;
    }
    let basis = match relation.basis {
        Basis::Stated => "stated",
        Basis::Inference if relation.reason.is_none() => return Err(Error::Invalid),
        Basis::Inference => "inference",
        Basis::Planned => "planned",
    };
    relation.sources.sort_by_key(|c| c.id);
    if relation.sources.is_empty()
        || relation
            .sources
            .windows(2)
            .any(|pair| pair[0].id == pair[1].id)
    {
        return Err(Error::Invalid);
    }
    let mut window = Window::default();
    for citation in &relation.sources {
        window.intersect(db, citation)?;
    }
    let ids = serde_json::to_string(&relation.sources.iter().map(|c| c.id).collect::<Vec<_>>())?;
    let from = relation.from.to_string();
    let to = relation.to.to_string();
    let roots: i64 = db.query_row(
        "SELECT count(DISTINCT r.root) FROM current_mentions m JOIN entity_roots r ON r.id=m.entity_id
         WHERE m.entity_id IN (?1,?2) AND m.memory_id IN (SELECT value FROM json_each(?3))",
        params![from, to, ids],
        |r| r.get(0),
    )?;
    if roots != 2 {
        return Err(Error::Invalid);
    }
    if db.prepare(
        "SELECT 1 FROM latest_relations r WHERE id<>?1 AND state='verified' AND from_id=?2 AND to_id=?3
            AND kind=?4 AND basis=?5 AND (SELECT json_group_array(memory_id ORDER BY memory_id)
               FROM relation_sources s WHERE s.id=r.id AND s.version=r.version)=?6"
    )?.exists(params![id, from, to, kind, basis, ids])? {
        return Err(Error::Duplicate);
    }
    if window.unknown {
        window = Window::default();
    }
    if window.instant.is_some() {
        window.start = None;
        window.end = None;
    }
    db.execute(
        "INSERT INTO relation_versions(id,version,from_id,to_id,
          kind,basis,valid_from,valid_until,occurred_at,reason,actor,recorded_at)
          VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        params![
            id,
            version,
            from,
            to,
            kind,
            basis,
            window.start,
            window.end,
            window.instant,
            relation.reason,
            actor,
            timestamp(Utc::now())
        ],
    )?;
    db.execute(
        "INSERT INTO relation_bindings SELECT ?1,?2,id,version FROM current_mentions
         WHERE entity_id IN (?3,?4) AND memory_id IN (SELECT value FROM json_each(?5))",
        params![id, version, from, to, ids],
    )?;
    for c in relation.sources {
        db.execute(
            "INSERT INTO relation_sources VALUES (?1,?2,?3,?4)",
            params![id, version, c.id.to_string(), c.version],
        )?;
    }
    Ok(())
}

pub fn edit(db: &mut Connection, actor: &str, edit: Edit) -> Result<Value> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (id, version) = match &edit {
        Edit::Create { .. } => (Uuid::new_v4().to_string(), 1),
        Edit::Replace { id, version, .. } | Edit::Retract { id, version, .. } => {
            let id = id.to_string();
            let (current, retracted) = tx.query_row(
                "SELECT version,retracted FROM relation_versions WHERE id=?1 ORDER BY version DESC LIMIT 1",
                [&id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?))
            ).optional()?.ok_or(Error::Missing)?;
            if current != *version {
                return Err(Error::Conflict);
            }
            if retracted && matches!(edit, Edit::Retract { .. }) {
                return Err(Error::AlreadyWithdrawn);
            }
            (id, current + 1)
        }
    };
    match edit {
        Edit::Create { relation } | Edit::Replace { relation, .. } => {
            publish(&tx, actor, &id, version, relation)?
        }
        Edit::Retract { reason, .. } => {
            check(&reason)?;
            tx.execute(
                "INSERT INTO relation_versions
                SELECT id,version+1,from_id,to_id,kind,basis,
                    valid_from,valid_until,occurred_at,?3,1,?4,?5
                FROM relation_versions WHERE id=?1 AND version=?2",
                params![id, version - 1, reason, actor, timestamp(Utc::now())],
            )?;
            tx.execute(
                "INSERT INTO relation_bindings SELECT id,version+1,mention_id,assignment_version
                 FROM relation_bindings WHERE id=?1 AND version=?2",
                params![id, version - 1],
            )?;
            tx.execute(
                "INSERT INTO relation_sources SELECT id,version+1,memory_id,memory_version
                FROM relation_sources WHERE id=?1 AND version=?2",
                params![id, version - 1],
            )?;
        }
    }
    tx.commit()?;
    Ok(json!({"id":id,"version":version}))
}

fn read(db: &Connection, mut rows: rusqlite::Rows<'_>, local: bool) -> Result<Vec<Value>> {
    let mut output = Vec::new();
    let mut citations = db.prepare_cached(
        "SELECT memory_id,memory_version FROM relation_sources WHERE id=?1 AND version=?2 ORDER BY memory_id"
    )?;
    while let Some(r) = rows.next()? {
        let id: String = r.get("id")?;
        let version: i64 = r.get("version")?;
        let mut sources = Vec::new();
        let mut refs = citations.query(params![id, version])?;
        while let Some(c) = refs.next()? {
            let memory: String = c.get(0)?;
            let mut entry = json!({"id":memory,"version":c.get::<_,i64>(1)?});
            let pending = pending_sources(db, Some(&memory), None)?;
            if !pending.is_empty() {
                entry["pending_sources"] = json!(pending);
            }
            sources.push(entry);
        }
        let string = |key: &str| r.get::<_, String>(key);
        let optional = |key: &str| r.get::<_, Option<String>>(key);
        let mut edge = json!({
            "id":id,"version":version,"kind":string("kind")?,"basis":string("basis")?,
            "from":string("from_root")?,"from_name":string("from_name")?,
            "to":string("to_root")?,"to_name":string("to_name")?,
            "valid_from":optional("valid_from")?,"valid_until":optional("valid_until")?,
            "occurred_at":optional("occurred_at")?,"reason":optional("reason")?,"sources":sources
        });
        edge["temporal_kind"] = json!(if !edge["valid_from"].is_null() {
            "interval"
        } else if !edge["occurred_at"].is_null() {
            "occurrence"
        } else {
            "unspecified"
        });
        if local {
            edge["state"] = json!(string("state")?);
            edge["recorded_at"] = json!(string("recorded_at")?);
            edge["actor"] = json!(string("actor")?);
            edge["from_id"] = json!(string("from_id")?);
            edge["to_id"] = json!(string("to_id")?);
            let mut bindings = db.prepare_cached(
                "SELECT b.mention_id,b.assignment_version,a.entity_id FROM relation_bindings b
                 JOIN assignments a ON a.mention_id=b.mention_id AND a.version=b.assignment_version
                 WHERE b.id=?1 AND b.version=?2 ORDER BY b.mention_id",
            )?;
            let pinned = bindings.query_map(params![id, version], |row| {
                Ok(json!({
                    "id":row.get::<_,String>(0)?,
                    "version":row.get::<_,i64>(1)?,
                    "entity_id":row.get::<_,String>(2)?
                }))
            })?;
            edge["bindings"] = Value::Array(pinned.collect::<rusqlite::Result<_>>()?);
        }
        output.push(edge);
    }
    Ok(output)
}

pub fn index(db: &Connection, history: bool) -> Result<Value> {
    let tx = db.unchecked_transaction()?;
    let view = if history {
        "resolved_relations"
    } else {
        "latest_relations"
    };
    let mut stmt = tx.prepare(&format!("SELECT r.*,f.name AS from_name,t.name AS to_name FROM {view} r
        JOIN entities f ON f.id=r.from_root JOIN entities t ON t.id=r.to_root ORDER BY r.id,r.version"))?;
    Ok(json!({"relations":read(&tx,stmt.query([])?,true)?}))
}

// 各段を一つのスナップショット・同じ時点で評価する。計画を経由して先に進まない。
pub(crate) fn explore(
    db: &Connection,
    root: &str,
    when: &str,
    depth: u8,
) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut stmt = db.prepare_cached(
        "SELECT r.*,f.name AS from_name,t.name AS to_name FROM latest_relations r
         JOIN entities f ON f.id=r.from_root JOIN entities t ON t.id=r.to_root
         WHERE (r.from_root IN (SELECT value FROM json_each(?1)) OR r.to_root IN (SELECT value FROM json_each(?1)))
           AND r.state='verified' AND (?3=1 OR r.basis<>'planned')
           AND ((r.valid_from<=?2 AND (r.valid_until IS NULL OR ?2<r.valid_until)) OR r.occurred_at=?2)
         ORDER BY r.id"
    )?;
    let mut frontier = vec![root.to_owned()];
    let mut visited = HashSet::from([root.to_owned()]);
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    let mut plans = Vec::new();
    for hop in 1..=depth {
        let rows = stmt.query(params![serde_json::to_string(&frontier)?, when, hop])?;
        frontier.clear();
        for mut edge in read(db, rows, false)? {
            if edge["basis"] == "planned" {
                plans.push(edge);
                continue;
            }
            if !seen.insert(edge["id"].as_str().unwrap().to_owned()) {
                continue;
            }
            for key in ["from", "to"] {
                let next = edge[key].as_str().unwrap();
                if visited.insert(next.to_owned()) {
                    frontier.push(next.to_owned());
                }
            }
            edge["hop"] = json!(hop);
            result.push(edge);
        }
        if frontier.is_empty() {
            break;
        }
    }
    Ok((result, plans))
}

pub(crate) fn forget_targets(db: &Connection, ids: &str) -> Result<Vec<String>> {
    // 両端の言及は必ず引用記録に属する。旧版だけが該当する場合も履歴ごと外す。
    Ok(db
        .prepare(
            "SELECT DISTINCT id FROM relation_sources WHERE memory_id IN
        (SELECT value FROM json_each(?1)) ORDER BY id",
        )?
        .query_map([ids], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

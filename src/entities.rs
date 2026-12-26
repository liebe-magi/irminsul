//! 対象の同定は記録本体と別に版管理する。統合は検索時の解決だけに作用する。
use crate::articles::editorial;
use crate::store::{Error, Result, check, normalize, timestamp};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identification {
    name: String,
    #[serde(default)]
    aliases: Vec<String>,
    mentions: Vec<MentionRef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MentionRef {
    id: Uuid,
    version: i64,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    Identify {
        groups: Vec<Identification>,
    },
    Create {
        name: String,
        #[serde(default)]
        aliases: Vec<String>,
    },
    Rename {
        id: Uuid,
        version: i64,
        name: String,
    },
    AliasAdd {
        id: Uuid,
        version: i64,
        alias: String,
    },
    AliasRemove {
        id: Uuid,
        version: i64,
        alias: String,
    },
    Merge {
        id: Uuid,
        version: i64,
        into: Uuid,
        reason: String,
    },
    Unmerge {
        id: Uuid,
        version: i64,
        reason: String,
    },
    Link {
        memory_id: Uuid,
        version: i64,
        entity_id: Uuid,
    },
    Assign {
        mention_id: Uuid,
        version: i64,
        entity_id: Uuid,
    },
    Unassign {
        mention_id: Uuid,
        version: i64,
    },
}

fn name_key(name: &str) -> Result<String> {
    let key = normalize(name);
    check(&key)?;
    if Uuid::parse_str(&key).is_ok() {
        return Err(Error::Invalid);
    }
    Ok(key)
}

fn alias_add(db: &Connection, id: &str, alias: &str) -> Result<()> {
    let key = name_key(alias)?;
    if db.execute(
        "INSERT OR IGNORE INTO entity_aliases
         SELECT id,?2 FROM entities WHERE id=?1 AND normalized<>?2",
        params![id, key],
    )? == 0
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

pub fn edit(db: &mut Connection, actor: &str, edit: Edit) -> Result<Value> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let scope = match &edit {
        Edit::Assign { mention_id, .. } | Edit::Unassign { mention_id, .. } => {
            editorial::DecisionScope::capture(&tx, Some(*mention_id))?
        }
        Edit::Unmerge { .. } => editorial::DecisionScope::capture(&tx, None)?,
        _ => None,
    };
    let result = match edit {
        Edit::Assign { version, .. } | Edit::Unassign { version, .. } if version < 1 => {
            return Err(Error::Invalid);
        }
        Edit::Link {
            memory_id,
            version,
            entity_id,
        } => {
            let memory = memory_id.to_string();
            if !tx
                .prepare("SELECT 1 FROM memories WHERE id=?1 AND version=?2 AND NOT withdrawn")?
                .exists(params![memory, version])?
            {
                return Err(Error::Conflict);
            }
            add_mention(&tx, actor, &memory, None, Some(entity_id))?
        }
        Edit::Assign {
            mention_id,
            version,
            entity_id,
        } => assign(
            &tx,
            actor,
            &mention_id.to_string(),
            version,
            Some(entity_id),
        )?,
        Edit::Unassign {
            mention_id,
            version,
        } => assign(&tx, actor, &mention_id.to_string(), version, None)?,
        Edit::Identify { groups } => identify(&tx, actor, groups)?,
        other => {
            let edited_key = match &other {
                Edit::Rename { name, .. } => Some(name_key(name)?),
                Edit::AliasAdd { alias, .. } => Some(name_key(alias)?),
                _ => None,
            };
            let (id, version) = edit_entity(&tx, actor, other)?;
            let mut result = json!({"id":id,"version":version});
            if let Some(key) = edited_key {
                let matches = candidates(&tx, &key, true)?;
                let topics = tx
                    .prepare(
                        "SELECT topic FROM memories WHERE topic=?1
                     UNION SELECT topic FROM aliases WHERE alias=?1 ORDER BY topic",
                    )?
                    .query_map([&key], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                if matches.len() > 1 || !topics.is_empty() {
                    result["ambiguous_key"] = json!({"key":key,"entities":matches,"topics":topics});
                }
            }
            result
        }
    };
    if let Some(scope) = scope {
        scope.clear_departed(&tx, actor)?;
    }
    tx.commit()?;
    Ok(result)
}

fn identify(db: &Connection, actor: &str, groups: Vec<Identification>) -> Result<Value> {
    if groups.is_empty() {
        return Err(Error::Invalid);
    }
    // 訂正・撤回済みの記録や、別の作業者が同定した言及には割り当てない。
    let mut pending = db.prepare(
        "SELECT 1 FROM current_mentions c JOIN memories m ON m.id=c.memory_id
         WHERE c.id=?1 AND c.entity_id IS NULL AND NOT m.withdrawn",
    )?;
    let mut created = Vec::new();
    for Identification {
        name,
        aliases,
        mentions,
    } in groups
    {
        if mentions.is_empty() {
            return Err(Error::Invalid);
        }
        let (id, version) = edit_entity(db, actor, Edit::Create { name, aliases })?;
        let mut assignments = Vec::new();
        for mention in mentions {
            let key = mention.id.to_string();
            if mention.version < 1 {
                return Err(Error::Invalid);
            }
            if !pending.exists([&key])? {
                return Err(Error::Conflict);
            }
            assignments.push(assign(db, actor, &key, mention.version, Some(id))?);
        }
        created.push(json!({"id":id,"version":version,"assignments":assignments}));
    }
    Ok(json!({"entities":created}))
}

fn edit_entity(db: &Connection, actor: &str, edit: Edit) -> Result<(Uuid, i64)> {
    use Edit::*;
    let (uuid, version) = match &edit {
        Create { .. } => (Uuid::new_v4(), 0),
        Rename { id, version, .. }
        | AliasAdd { id, version, .. }
        | AliasRemove { id, version, .. }
        | Merge { id, version, .. }
        | Unmerge { id, version, .. } => (*id, *version),
        _ => unreachable!(),
    };
    let id = uuid.to_string();
    if !matches!(edit, Create { .. })
        && db.execute(
            "UPDATE entities SET version=version+1 WHERE id=?1 AND version=?2",
            params![id, version],
        )? != 1
    {
        return Err(Error::Conflict);
    }
    let mut other = None;
    let mut why = None;
    let operation = match edit {
        Create { name, aliases } => {
            db.execute(
                "INSERT INTO entities(id,name,normalized) VALUES(?1,?2,?3)",
                params![id, name.trim(), name_key(&name)?],
            )?;
            for alias in aliases {
                alias_add(db, &id, &alias)?;
            }
            "create"
        }
        Rename { name, .. } => {
            let key = name_key(&name)?;
            db.execute(
                "INSERT OR IGNORE INTO entity_aliases
                 SELECT id,normalized FROM entities WHERE id=?1 AND normalized<>?2",
                params![id, key],
            )?;
            db.execute(
                "DELETE FROM entity_aliases WHERE entity_id=?1 AND alias=?2",
                params![id, key],
            )?;
            db.execute(
                "UPDATE entities SET name=?2,normalized=?3 WHERE id=?1",
                params![id, name.trim(), key],
            )?;
            "rename"
        }
        AliasAdd { alias, .. } => {
            alias_add(db, &id, &alias)?;
            "alias_add"
        }
        AliasRemove { alias, .. } => {
            if db.execute(
                "DELETE FROM entity_aliases WHERE entity_id=?1 AND alias=?2",
                params![id, name_key(&alias)?],
            )? == 0
            {
                return Err(Error::Missing);
            }
            "alias_remove"
        }
        Merge { into, reason, .. } => {
            check(&reason)?;
            let dest = into.to_string();
            // 根同士だけを結ぶので、循環は作れない。
            if db.execute(
                "UPDATE entities SET merged_into=?2 WHERE id=?1 AND id<>?2 AND merged_into IS NULL
                AND EXISTS(SELECT 1 FROM entities WHERE id=?2 AND merged_into IS NULL)",
                params![id, dest],
            )? != 1
            {
                return Err(Error::Conflict);
            }
            other = Some(dest);
            why = Some(reason);
            "merge"
        }
        Unmerge { reason, .. } => {
            check(&reason)?;
            other = db.query_row("SELECT merged_into FROM entities WHERE id=?1", [&id], |r| {
                r.get(0)
            })?;
            if other.is_none() {
                return Err(Error::Conflict);
            }
            db.execute("UPDATE entities SET merged_into=NULL WHERE id=?1", [&id])?;
            why = Some(reason);
            "unmerge"
        }
        _ => unreachable!(),
    };
    db.execute(
        "INSERT INTO entity_events(entity_id,version,operation,other_id,reason,actor,at)
         VALUES (?1,?2,?3,?4,?5,?6,?7)",
        params![
            id,
            version + 1,
            operation,
            other,
            why,
            actor,
            timestamp(Utc::now())
        ],
    )?;
    Ok((uuid, version + 1))
}

pub(crate) fn attach(
    db: &Connection,
    actor: &str,
    memory: &str,
    mentions: &[String],
    ids: &[Uuid],
) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for id in ids {
        if !seen.insert(*id) {
            return Err(Error::DuplicateEntity(*id));
        }
    }
    for name in mentions {
        check(name)?;
        add_mention(db, actor, memory, Some(name), None)?;
    }
    for id in ids {
        add_mention(db, actor, memory, None, Some(*id))?;
    }
    Ok(())
}

fn add_mention(
    db: &Connection,
    actor: &str,
    memory: &str,
    label: Option<&str>,
    entity: Option<Uuid>,
) -> Result<Value> {
    let id = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO mentions(id,memory_id,label,normalized) VALUES(?1,?2,?3,?4)",
        params![id, memory, label, label.map(normalize)],
    )?;
    assign(db, actor, &id, 0, entity)
}

fn assign(
    db: &Connection,
    actor: &str,
    id: &str,
    version: i64,
    entity: Option<Uuid>,
) -> Result<Value> {
    if let Some(target) = entity
        && !db
            .prepare("SELECT 1 FROM entities WHERE id=?1")?
            .exists([target.to_string()])?
    {
        return Err(Error::UnknownEntity(target));
    }
    let entity = entity.map(|e| e.to_string());
    if version != 0 {
        let (current, old): (i64, Option<String>) = db
            .query_row(
                "SELECT version,entity_id FROM current_mentions WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(Error::Missing)?;
        if current != version || old == entity {
            return Err(Error::Conflict);
        }
    }
    if entity.is_some()
        && db
            .prepare(
                "SELECT 1 FROM current_mentions c JOIN mentions m ON m.memory_id=c.memory_id
         WHERE m.id=?1 AND c.id<>?1 AND c.entity_id=?2 AND c.label IS NULL AND m.label IS NULL",
            )?
            .exists(params![id, entity])?
    {
        return Err(Error::Conflict);
    }
    db.execute(
        "INSERT INTO assignments VALUES (?1,?2,?3,?4,?5)",
        params![id, version + 1, entity, actor, timestamp(Utc::now())],
    )?;
    Ok(json!({"mention_id":id,"version":version+1,"entity_id":entity}))
}

pub(crate) fn mentions(db: &Connection, memory: &str, history: bool) -> Result<Vec<Value>> {
    let mut stmt = db.prepare_cached(
        "SELECT m.id,m.label,m.version,m.entity_id,r.root,e.name
        FROM current_mentions m LEFT JOIN entity_roots r ON r.id=m.entity_id LEFT JOIN entities e ON e.id=r.root
        WHERE m.memory_id=?1 ORDER BY m.position",
    )?;
    let mut rows = stmt.query([memory])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let mut entry = json!({"id":id,"label":row.get::<_,Option<String>>(1)?,"version":row.get::<_,i64>(2)?,
            "entity_id":row.get::<_,Option<String>>(3)?,"resolved_id":row.get::<_,Option<String>>(4)?,"name":row.get::<_,Option<String>>(5)?});
        if history {
            let mut log = db.prepare_cached(
                "SELECT version,entity_id,actor,at FROM assignments WHERE mention_id=?1 ORDER BY version",
            )?;
            let history = log.query_map([id], |r| {
                Ok(json!({
                    "version":r.get::<_,i64>(0)?,"entity_id":r.get::<_,Option<String>>(1)?,
                    "actor":r.get::<_,String>(2)?,"at":r.get::<_,String>(3)?
                }))
            })?;
            entry["history"] = Value::Array(history.collect::<rusqlite::Result<_>>()?);
        }
        out.push(entry);
    }
    Ok(out)
}

// 同名候補は統合先ごとに区別し、曖昧な完全一致では記録を合算しない。
pub(crate) fn candidates(db: &Connection, key: &str, exact: bool) -> Result<Vec<Value>> {
    let id = Uuid::parse_str(key).ok().map(|id| id.to_string());
    let mut stmt = db.prepare_cached(
        "SELECT DISTINCT e.id,e.name FROM entities e
        JOIN entity_roots r ON r.root=e.id JOIN entity_names n ON n.id=r.id
        WHERE (?2 AND (r.id=?3 OR n.name=?1)) OR (NOT ?2 AND instr(n.name,?1))
        ORDER BY e.id",
    )?;
    Ok(stmt
        .query_map(params![key, exact, id], |r| {
            Ok(json!({"id":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?}))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn index(db: &Connection) -> Result<Value> {
    let tx = db.unchecked_transaction()?;
    let mut stmt = tx.prepare(
        "SELECT e.id,e.name,e.version,e.merged_into,r.root,
        (SELECT json_group_array(alias ORDER BY alias) FROM entity_aliases WHERE entity_id=e.id)
        FROM entities e JOIN entity_roots r ON r.id=e.id ORDER BY e.normalized,e.id",
    )?;
    let mut rows = stmt.query([])?;
    let mut entries = Vec::new();
    while let Some(r) = rows.next()? {
        entries.push(json!({"id":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?,"version":r.get::<_,i64>(2)?,
            "merged_into":r.get::<_,Option<String>>(3)?,"resolved_id":r.get::<_,String>(4)?,
            "aliases":serde_json::from_str::<Value>(&r.get::<_,String>(5)?)?}));
    }
    let mut pending = tx.prepare(
        "SELECT id FROM memories m WHERE NOT withdrawn AND
        (NOT EXISTS(SELECT 1 FROM mentions WHERE memory_id=m.id) OR EXISTS(
        SELECT 1 FROM current_mentions WHERE memory_id=m.id AND entity_id IS NULL))
        ORDER BY recorded_at,rowid",
    )?;
    let ids = pending
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({"entities":entries,"pending_memory_ids":ids}))
}

pub(crate) fn forget_targets(db: &Connection, ids: &str) -> Result<Vec<String>> {
    let mut stmt = db.prepare(
        "SELECT DISTINCT a.entity_id FROM assignments a JOIN mentions m ON a.mention_id=m.id
        WHERE m.memory_id IN (SELECT value FROM json_each(?1)) AND a.entity_id IS NOT NULL
        AND NOT EXISTS(SELECT 1 FROM assignments b JOIN mentions n ON b.mention_id=n.id
        WHERE b.entity_id=a.entity_id AND n.memory_id NOT IN (SELECT value FROM json_each(?1))) ORDER BY a.entity_id")?;
    Ok(stmt
        .query_map([ids], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

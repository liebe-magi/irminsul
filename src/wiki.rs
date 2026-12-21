//! Dreaming が確認したページと、現在の根拠との差分を同じスナップショットで読む。
use crate::store::{Error, Result, check, normalize, pending_sources, read_records, timestamp};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Citation {
    id: Uuid,
    version: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    topic: String,
    markdown: String,
    sources: Vec<Citation>,
    #[serde(default)]
    questions: Vec<String>,
    /// 指定された場合、現在の published_at と一致するときだけ置換する（未登録を期待する場合は空文字）。
    #[serde(default)]
    expected_published_at: Option<String>,
}

pub fn publish(db: &mut Connection, actor: &str, page: Page) -> Result<Value> {
    let topic = normalize(&page.topic);
    check(&topic)?;
    check(&page.markdown)?;
    for question in &page.questions {
        check(question)?;
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(expected) = &page.expected_published_at {
        let current: Option<String> = tx
            .query_row(
                "SELECT published_at FROM wiki_pages WHERE topic=?1",
                [&topic],
                |r| r.get(0),
            )
            .optional()?;
        let matched = match (expected.as_str(), current.as_deref()) {
            ("", None) => true,
            (exp, Some(cur)) => {
                let normalized_exp = exp
                    .parse::<chrono::DateTime<Utc>>()
                    .map(timestamp)
                    .unwrap_or_else(|_| exp.to_owned());
                normalized_exp == cur
            }
            _ => false,
        };
        if !matched {
            return Err(Error::Conflict);
        }
    }
    let now = timestamp(Utc::now());
    let searchable = normalize(&format!("{}\n{}", page.markdown, page.questions.join("\n")));
    crate::store::check_wiki_not_forgotten(&tx, &topic, &page.markdown, &searchable)?;
    tx.execute("DELETE FROM wiki_pages WHERE topic=?1", [&topic])?;
    tx.execute(
        "INSERT INTO wiki_pages(topic,markdown,questions,searchable,published_at,published_by)
         VALUES (?1,?2,?3,?4,?5,?6)",
        params![
            topic,
            page.markdown,
            serde_json::to_string(&page.questions)?,
            searchable,
            now,
            actor
        ],
    )?;
    let mut ids = HashSet::new();
    let mut primary = false;
    for source in &page.sources {
        if !ids.insert(source.id) {
            return Err(Error::Invalid);
        }
        // 期間の終了した過去の事実は引用できる。撤回済みの誤りは引用しない。
        let id = source.id.to_string();
        let source_topic: String = tx
            .query_row(
                "SELECT topic FROM memories WHERE id=?1 AND version=?2 AND NOT withdrawn
                 AND (valid_from IS NULL OR valid_from<=?3)",
                params![id, source.version, now],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(Error::Conflict)?;
        tx.execute(
            "INSERT INTO wiki_sources(topic,memory_id,version) VALUES (?1,?2,?3)",
            params![topic, id, source.version],
        )?;
        primary |= source_topic == topic;
    }
    if !primary {
        return Err(Error::Invalid);
    }
    tx.commit()?;
    Ok(json!({"topic":topic,"published_at":now,"sources":ids.len()}))
}

pub fn unpublish(db: &Connection, topic: &str) -> Result<Value> {
    let topic = normalize(topic);
    check(&topic)?;
    let removed = db.execute("DELETE FROM wiki_pages WHERE topic=?1", [&topic])?;
    Ok(json!({"topic":topic,"removed":removed}))
}

// Dreaming の完了位置に関係なく、引用されていない現行記録を毎回補う。
// 古いページは全文を伏せ、当該トピックの現行記録をすべて返す。
fn unreflected(db: &Connection, topic: &str, now: &str, stale: bool) -> Result<Vec<Value>> {
    let mut stmt = db.prepare_cached(
        "SELECT id,topic,fact,valid_from,valid_until,recorded_at,recorded_by,version,
                withdrawn,previous_id,revisions FROM memories m
         WHERE topic=?1 AND NOT withdrawn AND (valid_from IS NULL OR valid_from<=?2)
         AND (valid_until IS NULL OR ?2<valid_until)
         AND (?3 OR NOT EXISTS (SELECT 1 FROM wiki_sources s WHERE s.topic=?1 AND s.memory_id=m.id))
         ORDER BY recorded_at, rowid",
    )?;
    read_records(db, stmt.query(params![topic, now, stale])?, now, false)
}

fn mark_pending_sources(db: &Connection, topic: &str, page: &mut Value) -> Result<()> {
    let updates = pending_sources(db, None, Some(topic))?;
    if !updates.is_empty() {
        page["state"] = json!("pending_review");
        page["pending_sources"] = json!(updates);
    }
    Ok(())
}

pub fn index(db: &Connection) -> Result<Value> {
    let now = timestamp(Utc::now());
    let mut stmt = db.prepare(
        "WITH topics AS (SELECT DISTINCT topic FROM memories WHERE topic<>'')
         SELECT t.topic, substr(p.markdown,1,instr(p.markdown||char(10),char(10))-1),
                EXISTS (SELECT 1 FROM wiki_dependencies d
                        WHERE d.topic=t.topic AND (d.invalid OR d.expires_at<=?1)),
                EXISTS (SELECT 1 FROM memories m WHERE m.topic=t.topic AND NOT withdrawn
                 AND (valid_from IS NULL OR valid_from<=?1) AND (valid_until IS NULL OR valid_until>?1)
                 AND NOT EXISTS (SELECT 1 FROM wiki_sources s WHERE s.topic=t.topic AND s.memory_id=m.id))
         FROM topics t LEFT JOIN wiki_pages p ON p.topic=t.topic ORDER BY t.topic"
    )?;
    let mut rows = stmt.query([now])?;
    let mut pages = Vec::new();
    while let Some(row) = rows.next()? {
        let topic: String = row.get(0)?;
        let heading: Option<String> = row.get(1)?;
        let stale: bool = row.get(2)?;
        let pending: bool = row.get(3)?;
        let state = match (&heading, stale, pending) {
            (None, _, false) => continue,
            (None, _, true) => "missing",
            (_, true, _) => "stale",
            (_, _, false) => "current",
            _ => "partial",
        };
        let title = heading
            .as_deref()
            .filter(|_| !stale)
            .and_then(|s| s.trim_end().strip_prefix("# "));
        let mut page = json!({"topic":topic,"title":title,"state":state});
        if !stale && heading.is_some() {
            mark_pending_sources(db, &topic, &mut page)?;
        }
        pages.push(page);
    }
    Ok(json!({"pages":pages}))
}

pub(crate) fn lookup(
    db: &Connection,
    key: &str,
    exact: bool,
    records: &[Value],
    now: &str,
) -> Result<Vec<Value>> {
    let mut direct: HashSet<_> = records.iter().filter_map(|r| r["topic"].as_str()).collect();
    direct.insert(key);
    let mut topics: Vec<_> = direct.iter().map(|s| s.to_string()).collect();
    if !exact {
        let (sql, needle) = if key.chars().count() < 3 {
            (
                "SELECT topic FROM wiki_pages WHERE instr(searchable,?1)",
                key.to_owned(),
            )
        } else {
            (
                "SELECT topic FROM wiki_pages WHERE rowid IN
              (SELECT rowid FROM wiki_fulltext WHERE wiki_fulltext MATCH ?1)",
                format!("\"{}\"", key.replace('"', "\"\"")),
            )
        };
        let mut matches = db.prepare_cached(sql)?;
        for matched in matches.query_map([needle], |r| r.get::<_, String>(0))? {
            topics.push(matched?);
        }
    }
    let mut stmt = db.prepare_cached(
        "SELECT topic,markdown,questions,published_at,published_by
         FROM wiki_pages WHERE topic IN (SELECT value FROM json_each(?1)) ORDER BY topic",
    )?;
    let mut rows = stmt.query([serde_json::to_string(&topics)?])?;
    let mut deps = db.prepare_cached(
        "SELECT memory_id,version,current_version,withdrawn,valid_until,
                coalesce(invalid OR expires_at<=?2,0)
         FROM wiki_dependencies WHERE topic=?1 ORDER BY memory_id",
    )?;
    let mut pages = Vec::new();
    while let Some(row) = rows.next()? {
        let topic: String = row.get(0)?;
        let mut sources = Vec::new();
        let mut invalid = Vec::new();
        let mut refs = deps.query(params![topic, now])?;
        while let Some(r) = refs.next()? {
            let mut citation = json!({"id":r.get::<_,String>(0)?,"version":r.get::<_,i64>(1)?});
            if r.get::<_, bool>(5)? {
                citation["current_version"] = json!(r.get::<_, i64>(2)?);
                citation["withdrawn"] = json!(r.get::<_, bool>(3)?);
                citation["valid_until"] = json!(r.get::<_, Option<String>>(4)?);
                invalid.push(citation);
            } else {
                sources.push(citation);
            }
        }
        let stale = !invalid.is_empty();
        // 古い本文だけが検索語に一致した場合は、ヒット自体を取り消す。
        if stale && !direct.contains(topic.as_str()) {
            continue;
        }
        let pending = unreflected(db, &topic, now, stale)?;
        let state = if stale {
            "stale"
        } else if pending.is_empty() {
            "current"
        } else {
            "partial"
        };
        let mut page = json!({"topic":topic,"state":state,"unreflected":pending});
        if stale {
            page["invalidated"] = json!(invalid);
        } else {
            mark_pending_sources(db, &topic, &mut page)?;
            page["sources"] = json!(sources);
            page["markdown"] = json!(row.get::<_, String>(1)?);
            page["questions"] = serde_json::from_str(&row.get::<_, String>(2)?)?;
            page["published_at"] = json!(row.get::<_, String>(3)?);
            page["published_by"] = json!(row.get::<_, String>(4)?);
        }
        pages.push(page);
    }
    Ok(pages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store;

    #[test]
    fn scheduled_move_invalidates_the_page_even_without_a_new_write() {
        let mut db = Connection::open_in_memory().unwrap();
        store::migrate(&mut db).unwrap();
        let fact =
            |text: &str| json!({"text":text,"source":{"kind":"document","reference":"移転計画"}});
        let saved = store::record(
            &mut db,
            "a",
            serde_json::from_value(json!({
                "request_id":Uuid::new_v4(),"topic":"lamp","fact":fact("北倉庫")
            }))
            .unwrap(),
        )
        .unwrap();
        let at = "2099-09-06T06:30:00.000000000Z";
        let change = store::correct(
            &mut db,
            "a",
            serde_json::from_value(json!({
                "request_id":Uuid::new_v4(),"id":saved["id"],"version":1,"reason":"移転予定",
                "revision":{"change":{"at":at,"replacement":fact("南工房")}}
            }))
            .unwrap(),
        )
        .unwrap();
        let page = |id: Value, version: i64| {
            serde_json::from_value(json!({
                "topic":"lamp","markdown":"現在は北倉庫","sources":[{"id":id,"version":version}]
            }))
            .unwrap()
        };
        assert!(matches!(
            publish(&mut db, "a", page(change["new"]["id"].clone(), 1)),
            Err(Error::Conflict)
        ));
        publish(&mut db, "a", page(saved["id"].clone(), 2)).unwrap();
        assert_eq!(
            lookup(&db, "lamp", true, &[], "2099-09-06T06:29:59.999999999Z").unwrap()[0]["state"],
            "current"
        );
        let result = lookup(&db, "lamp", true, &[], at).unwrap();
        assert_eq!(result[0]["state"], "stale");
        assert_eq!(result[0]["unreflected"][0]["fact"]["text"], "南工房");
        assert_eq!(result[0]["invalidated"][0]["valid_until"], at);
        assert!(!result[0].to_string().contains("北倉庫"));
    }
}

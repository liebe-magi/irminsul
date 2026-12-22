//! Dreaming が確認したページと、現在の根拠との差分を同じスナップショットで読む。
use crate::store::{Error, Result, check, normalize, timestamp};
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
    if tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? >= 8 {
        crate::articles::legacy(&tx, &topic)?;
    }
    tx.commit()?;
    Ok(json!({"topic":topic,"published_at":now,"sources":ids.len()}))
}

pub fn unpublish(db: &Connection, topic: &str) -> Result<Value> {
    let topic = normalize(topic);
    check(&topic)?;
    let tx = db.unchecked_transaction()?;
    if tx
        .prepare("SELECT 1 FROM article_heads WHERE topic=?1 AND NOT legacy")?
        .exists([&topic])?
    {
        return Err(Error::Conflict);
    }
    if tx
        .prepare(
            "SELECT 1 FROM article_keys k JOIN article_heads h ON k.target=h.id
        WHERE h.topic=?1 AND k.kind='link'",
        )?
        .exists([&topic])?
    {
        return Err(Error::Conflict);
    }
    let removed = tx.execute("DELETE FROM wiki_pages WHERE topic=?1", [&topic])?;
    tx.execute("DELETE FROM article_heads WHERE topic=?1", [&topic])?;
    tx.commit()?;
    Ok(json!({"topic":topic,"removed":removed}))
}

pub fn index(db: &Connection) -> Result<Value> {
    let tx = if db.is_autocommit() {
        Some(db.unchecked_transaction()?)
    } else {
        None
    };
    let pages = crate::articles::render(db, &timestamp(Utc::now()), None)?;
    drop(tx);
    Ok(json!({"pages":pages}))
}

pub(crate) fn lookup(
    db: &Connection,
    key: &str,
    exact: bool,
    records: &[Value],
    now: &str,
) -> Result<Vec<Value>> {
    crate::articles::render(db, now, Some((key, exact, records)))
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

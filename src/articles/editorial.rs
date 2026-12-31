//! 採否は公開本文から独立した、ページごとの編集判断。
use super::{Head, ReviewMode, render_pages};
use crate::store::{Error, Result, timestamp};
use chrono::Utc;
use pulldown_cmark::{Event, Options, Parser, Tag};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

fn digest(input: impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&input)?)))
}

// 撤回・期間外の記録は全ページで候補から外れる。訂正で記録版が進むので、
// 採否を削除しても旧版の照合値による書き込みは通らない。
pub(crate) fn clear_record_decisions(db: &Connection, ids: &[&str]) -> Result<()> {
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? >= 12 {
        let mut stmt = db.prepare_cached("DELETE FROM article_decisions WHERE memory_id=?1")?;
        for id in ids {
            stmt.execute([id])?;
        }
    }
    Ok(())
}

// 対象の編集では記事の版は変わらない。本文は固定し、言及や関係に依存する
// 節の有効性と候補範囲を同じ時点で編集の前後に照合する。
pub(crate) struct DecisionScope {
    books: super::Library,
    pages: Vec<Uuid>,
    now: String,
    before: BTreeSet<(Uuid, String)>,
}

impl DecisionScope {
    pub(crate) fn capture(db: &Connection, mention: Option<Uuid>) -> Result<Option<Self>> {
        if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? < 12 {
            return Ok(None);
        }
        // 統合解除では統合元と統合先の両側に影響するため、採否のある全ページを調べる。
        let mut stmt = db.prepare_cached(
            "SELECT DISTINCT page_id FROM article_decisions WHERE decision<>'unreviewed'
             AND (?1 IS NULL OR memory_id=(SELECT memory_id FROM mentions WHERE id=?1))",
        )?;
        let pages = stmt
            .query_map([mention.map(|id| id.to_string())], |r| {
                r.get::<_, String>(0)
            })?
            .map(|id| id?.parse().map_err(|_| Error::Schema))
            .collect::<Result<Vec<Uuid>>>()?;
        if pages.is_empty() {
            return Ok(None);
        }
        let books = super::books_for_keys(db, &pages, None)?;
        let now = timestamp(Utc::now());
        let before = outside_candidates(db, &books, &pages, &now)?;
        Ok(Some(Self {
            books,
            pages,
            now,
            before,
        }))
    }

    pub(crate) fn clear_departed(self, db: &Connection, actor: &str) -> Result<()> {
        let after = outside_candidates(db, &self.books, &self.pages, &self.now)?;
        // 取消と同じく世代を残して古い保存要求を拒む。
        let mut stmt = db.prepare_cached(
            "UPDATE article_decisions SET decision='unreviewed',reason=NULL,
             actor=?3,at=?4,generation=generation+1 WHERE page_id=?1 AND memory_id=?2",
        )?;
        for (page, memory) in after.difference(&self.before) {
            stmt.execute(params![page.to_string(), memory, actor, self.now])?;
        }
        Ok(())
    }
}

fn outside_candidates(
    db: &Connection,
    books: &super::Library,
    pages: &[Uuid],
    now: &str,
) -> Result<BTreeSet<(Uuid, String)>> {
    let mut outside = BTreeSet::new();
    let reviews = super::review(db, books, now)?;
    for id in pages {
        let h = books.get(id).ok_or(Error::Schema)?;
        let cited = super::visible_citations(h, &reviews);
        for memory in super::obsolete_decisions(db, h, &cited, now)? {
            outside.insert((*id, memory));
        }
    }
    Ok(outside)
}

// 新版を確認済みにすると pending_sources から消える。登録版自体も比較対象にする。
fn documents(db: &Connection, ids: &str) -> Result<String> {
    Ok(db
        .prepare_cached(
            "SELECT json_group_array(json_array(v.id,v.version,v.reviewed_at) ORDER BY v.id)
         FROM document_versions v WHERE v.id IN (
            SELECT json_extract(fact,'$.source.document.id') FROM memories
            WHERE id IN (SELECT value FROM json_each(?1)))
         AND v.version=(SELECT max(version) FROM document_versions WHERE id=v.id)",
        )?
        .query_row([ids], |r| r.get(0))?)
}

#[derive(Serialize)]
struct Entity {
    id: String,
    version: i64,
    root: String,
    root_version: i64,
}

fn entities(db: &Connection, ids: &BTreeSet<String>) -> Result<Vec<Entity>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    Ok(db
        .prepare_cached(
            "SELECT e.id,e.version,r.root,t.version
         FROM entities e JOIN entity_roots r ON e.id=r.id JOIN entities t ON t.id=r.root
         WHERE e.id IN (SELECT value FROM json_each(?1)) ORDER BY e.id",
        )?
        .query_map([serde_json::to_string(ids)?], |r| {
            Ok(Entity {
                id: r.get(0)?,
                version: r.get(1)?,
                root: r.get(2)?,
                root_version: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn page_context(
    db: &Connection,
    h: &Head,
    sections: &[Value],
    cited: &BTreeSet<Uuid>,
) -> Result<String> {
    let page = &h.stored.page;
    let states: Vec<_> = sections
        .iter()
        .map(|s| (&s["id"], &s["state"], &s["invalidated"]))
        .collect();
    digest((
        page.id,
        page.version,
        &h.topic,
        states,
        documents(db, &serde_json::to_string(cited)?)?,
    ))
}

fn item_context(db: &Connection, page: &str, subjects: &[Entity], r: &Value) -> Result<String> {
    let targets = r["mentions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["entity_id"].as_str().map(str::to_owned))
        .collect();
    let mentioned = entities(db, &targets)?;
    // 統合・分離でこの記録と同じ対象を指す節が変わった場合も再確認する。
    let matched: Vec<_> = subjects
        .iter()
        .filter(|subject| mentioned.iter().any(|m| m.root == subject.root))
        .collect();
    let docs = if r["fact"]["source"]["document"].is_object() {
        Some(documents(db, &json!([r["id"]]).to_string())?)
    } else {
        None
    };
    digest((
        page,
        &r["id"],
        &r["version"],
        &r["status"],
        &r["mentions"],
        mentioned,
        matched,
        docs,
    ))
}

pub(super) fn annotate(
    db: &Connection,
    h: &Head,
    out: &mut Value,
    sections: &[Value],
    cited: &BTreeSet<Uuid>,
    extra: &[Value],
    mode: ReviewMode,
) -> Result<()> {
    let tokens = matches!(mode, ReviewMode::Tokens);
    let page = &h.stored.page;
    let key = page.id.to_string();
    let check = db
        .prepare_cached(
            "SELECT result,actor,at,generation FROM article_checks WHERE page_id=?1 AND page_version=?2",
        )?
        .query_row(params![key, page.version], |r| {
            Ok((r.get::<_,i64>(3)?,json!({
                "result":r.get::<_,String>(0)?,
                "actor":r.get::<_,String>(1)?,
                "at":r.get::<_,String>(2)?
            })))
        })
        .optional()?;
    out["editorial"] = match &check {
        Some((_, result)) if result["result"] != "unreviewed" => result.clone(),
        _ => Value::Null,
    };
    let mut stmt = db.prepare_cached(
        "SELECT memory_id,context,decision,reason,actor,at,generation FROM article_decisions WHERE page_id=?1",
    )?;
    let saved = stmt
        .query_map([&key], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (
                    r.get::<_, i64>(6)?,
                    r.get::<_, String>(1)?,
                    json!({
                        "decision":r.get::<_,String>(2)?,
                        "reason":r.get::<_,Option<String>>(3)?,
                        "actor":r.get::<_,String>(4)?,
                        "at":r.get::<_,String>(5)?
                    }),
                ),
            ))
        })?
        .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
    let (common, subjects) = if tokens || !saved.is_empty() {
        let targets = page
            .sections
            .iter()
            .flat_map(|s| s.entities.iter().map(Uuid::to_string))
            .collect();
        (
            page_context(db, h, sections, cited)?,
            entities(db, &targets)?,
        )
    } else {
        (String::new(), vec![])
    };
    let mut counts = BTreeMap::from([
        ("unreviewed", 0),
        ("needs_update", 0),
        ("deferred", 0),
        ("excluded", 0),
    ]);
    let mut previous_counts = BTreeMap::from([("needs_update", 0), ("deferred", 0)]);
    let mut items = Vec::with_capacity(extra.len());
    for r in extra {
        let id = r["id"].as_str().ok_or(Error::Schema)?;
        let prior = saved.get(id);
        let context = if tokens || prior.is_some() {
            item_context(db, &common, &subjects, r)?
        } else {
            String::new()
        };
        let mut item = json!({"decision":"unreviewed"});
        if let Some((_, expected, decision)) = prior {
            if *expected == context && decision["decision"] != "unreviewed" {
                item = decision.clone();
            } else if let Some(count) = decision["decision"]
                .as_str()
                .and_then(|key| previous_counts.get_mut(key))
            {
                *count += 1;
                item["previous"] = decision["decision"].clone();
            }
        }
        if matches!(mode, ReviewMode::Daily { .. })
            && (item["decision"] == "unreviewed" || item["decision"] == "needs_update")
        {
            return Err(Error::WikiReviewRequired {
                page: page.id,
                memory: id.parse().map_err(|_| Error::Schema)?,
            });
        }
        item["id"] = json!(id);
        item["version"] = r["version"].clone();
        *counts
            .get_mut(item["decision"].as_str().ok_or(Error::Schema)?)
            .ok_or(Error::Schema)? += 1;
        if tokens {
            item["token"] = json!(digest((&context, prior))?);
            item["context"] = json!(context);
        }
        items.push(item);
    }
    // 対象全体の変更は記事の点検にだけ影響する。個別の判断は各記録の言及で照合する。
    if tokens {
        out["token"] = json!(digest((common, check, &items, subjects))?);
    }
    out["review"] = json!({"counts":counts,"previous_counts":previous_counts});
    out["review"]["items"] = Value::Array(items);
    Ok(())
}

// 点検で確認した案内先の版と節の可視性を照合する。転送は辿るが、リンクの先の
// 関連ページは辿らない。リンク先の根拠はリンク元の本文の有効性には使わない。
fn link_context(db: &Connection, page: &Value, now: &str) -> Result<String> {
    let mut targets: BTreeSet<Uuid> = serde_json::from_value(page["links"].clone())?;
    for section in page["sections"].as_array().ok_or(Error::Schema)? {
        let Some(markdown) = section["markdown"].as_str() else {
            continue;
        };
        let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
        for event in Parser::new_ext(markdown, options) {
            if let Event::Start(Tag::Link { dest_url, .. }) = event
                && let Some(path) = dest_url
                    .strip_prefix("/wiki/")
                    .or_else(|| dest_url.strip_prefix("/sections/"))
                && let Some(key) = path.split(['#', '?']).next()
                && let Ok(id) = Uuid::parse_str(key)
            {
                targets.insert(id);
            }
        }
    }
    if targets.is_empty() {
        return Ok(String::new());
    }
    let books = super::books_for_keys(db, &targets, None)?;
    let owners = super::owner_map(&books)?;
    let mut destinations = BTreeSet::new();
    while let Some(key) = targets.pop_first() {
        let id = owners.get(&key).copied().unwrap_or(key);
        if let Some(h) = books.get(&id)
            && destinations.insert(id)
        {
            targets.extend(&h.stored.page.redirects);
        }
    }
    let reviews = super::review(db, &books, now)?;
    let states: Vec<_> = destinations
        .iter()
        .map(|id| {
            let p = &books[id].stored.page;
            let sections: Vec<_> = p.sections.iter().map(|s| (s.id, &reviews[&s.id])).collect();
            (id, p.version, sections)
        })
        .collect();
    digest(states)
}

fn snapshot(db: &Connection, id: Uuid, now: &str) -> Result<Value> {
    let key = id.to_string();
    let mut page = render_pages(db, now, Some((&key, true, &[])), None, ReviewMode::Tokens)?
        .into_iter()
        .find(|p| p["id"] == key)
        .ok_or(Error::Missing)?;
    if page["token"].is_null() {
        return Err(Error::Invalid);
    }
    page["token"] = json!(digest((&page["token"], link_context(db, &page, now)?))?);
    page.as_object_mut().unwrap().retain(|k, _| {
        matches!(
            k.as_str(),
            "id" | "version" | "token" | "content_state" | "review" | "editorial"
        )
    });
    Ok(page)
}

/// 記事の決まっていない巡回でも、採否と同じ基準で時点・言及・対象・資料を照合する。
pub fn discovery_token(db: &Connection, id: Uuid, now: &str) -> Result<String> {
    let record = crate::store::read_record(db, &id.to_string(), now)?;
    item_context(db, "", &[], &record)
}

/// 同じ読取トランザクション内で、巡回にも記事点検と同じ変更検知を使う。
pub fn check_token(db: &Connection, id: Uuid, now: &str) -> Result<String> {
    snapshot(db, id, now)?["token"]
        .as_str()
        .map(str::to_owned)
        .ok_or(Error::Schema)
}

pub fn inspect(db: &mut Connection, id: Uuid) -> Result<Value> {
    let tx = db.transaction()?;
    let mut result = snapshot(&tx, id, &timestamp(Utc::now()))?;
    for item in result["review"]["items"]
        .as_array_mut()
        .ok_or(Error::Schema)?
    {
        item.as_object_mut().unwrap().remove("context");
    }
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    id: Uuid,
    version: i64,
    editorial: Option<Check>,
    #[serde(default)]
    items: Vec<Decision>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    result: String,
    token: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    id: Uuid,
    version: i64,
    token: String,
    decision: String,
    reason: Option<String>,
}

impl Decision {
    fn valid(&self) -> bool {
        matches!(
            (self.decision.as_str(), self.reason.as_deref()),
            ("excluded", Some("other_question" | "no_impact"))
                | ("deferred", Some("insufficient_evidence" | "identity"))
                | (
                    "needs_update",
                    Some("answer" | "scope" | "confidence" | "link")
                )
                | ("unreviewed", None)
        )
    }
}

pub fn apply(db: &mut Connection, actor: &str, batch: Batch) -> Result<Value> {
    if batch.items.is_empty() && batch.editorial.is_none() {
        return Err(Error::Invalid);
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = timestamp(Utc::now());
    let page = snapshot(&tx, batch.id, &now)?;
    let id = batch.id.to_string();
    if page["version"] != batch.version {
        return Err(Error::Conflict);
    }
    let mut items = page["review"]["items"]
        .as_array()
        .ok_or(Error::Schema)?
        .iter()
        .map(|item| (item["id"].as_str().unwrap(), item))
        .collect::<BTreeMap<_, _>>();
    let mut changed = 0;
    let mut needs_update = false;
    for edit in batch.items {
        if !edit.valid() {
            return Err(Error::Invalid);
        }
        let memory = edit.id.to_string();
        let item = items.remove(memory.as_str()).ok_or(Error::Conflict)?;
        if item["version"] != edit.version || item["token"] != edit.token {
            return Err(Error::Conflict);
        }
        needs_update |= edit.decision == "needs_update";
        // 取り消しても世代を残し、初回の照合値が再び通るのを防ぐ。
        if edit.decision == "unreviewed" {
            changed += tx
                .prepare_cached(
                    "UPDATE article_decisions SET decision='unreviewed',reason=NULL,
                 page_version=?3,memory_version=?4,context=?5,actor=?6,at=?7,generation=generation+1
                 WHERE page_id=?1 AND memory_id=?2 AND decision<>'unreviewed'",
                )?
                .execute(params![
                    id,
                    memory,
                    batch.version,
                    edit.version,
                    item["context"].as_str(),
                    actor,
                    now
                ])?;
        } else if item["decision"] != edit.decision
            || item["reason"].as_str() != edit.reason.as_deref()
        {
            changed += tx.prepare_cached(
                "INSERT INTO article_decisions(page_id,memory_id,page_version,memory_version,context,decision,reason,actor,at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
                 ON CONFLICT(page_id,memory_id) DO UPDATE SET page_version=excluded.page_version,
                 memory_version=excluded.memory_version,context=excluded.context,decision=excluded.decision,
                 reason=excluded.reason,actor=excluded.actor,at=excluded.at,
                 generation=article_decisions.generation+1"
            )?.execute(params![
                id, memory, batch.version, edit.version, item["context"].as_str(),
                edit.decision, edit.reason, actor, now
            ])?;
        }
    }
    if let Some(check) = batch.editorial {
        if page["token"] != check.token {
            return Err(Error::Conflict);
        }
        needs_update |= items
            .values()
            .any(|i| i["decision"] == "needs_update" || i["previous"] == "needs_update");
        match check.result.as_str() {
            "checked"
                if needs_update
                    || matches!(page["content_state"].as_str(), Some("stale" | "partial")) =>
            {
                return Err(Error::Invalid);
            }
            "unreviewed" if page["editorial"].is_null() => {}
            "checked" | "revise" | "unreviewed" => {
                changed += tx.execute(
                    "INSERT INTO article_checks(page_id,page_version,result,actor,at) VALUES(?1,?2,?3,?4,?5)
                     ON CONFLICT(page_id) DO UPDATE SET page_version=excluded.page_version,result=excluded.result,
                     actor=excluded.actor,at=excluded.at,generation=article_checks.generation+1
                     WHERE article_checks.result<>excluded.result",
                    params![id,batch.version,check.result,actor,now],
                )?;
            }
            _ => return Err(Error::Invalid),
        }
    }
    tx.commit()?;
    Ok(json!({"id":id,"version":batch.version,"changed":changed}))
}

pub fn verify(db: &Connection) -> Result<()> {
    db.prepare(
        "SELECT page_id,page_version,memory_id,memory_version,context,decision,reason,actor,at,generation
         FROM article_decisions",
    )?;
    let mut outdated = db.prepare(
        "SELECT result,actor,at,generation FROM article_checks c JOIN article_heads h ON c.page_id=h.id
         WHERE c.page_version<>h.version",
    )?;
    let mut trigger = db.prepare(
        "SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name='clear_article_check'
         AND tbl_name='article_heads'",
    )?;
    if outdated.exists([])? || !trigger.exists([])? {
        return Err(Error::Schema);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{store, wiki};

    #[test]
    fn review_regression_linked_section_expiry_changes_only_the_page_token() {
        let mut db = Connection::open_in_memory().unwrap();
        store::migrate(&mut db).unwrap();
        let at = "2099-10-01T00:00:00.000000000Z";
        let fact =
            |text: &str| json!({"text":text,"source":{"kind":"statement","reference":"試験"}});
        let mut cite = |text: &str| {
            let saved = store::record(&mut db, "a", serde_json::from_value(json!({
                "request_id":Uuid::new_v4(),"valid_from":"2025-01-01T00:00:00Z","fact":fact(text)
            })).unwrap()).unwrap();
            json!({"id":saved["id"],"version":1})
        };
        let a = cite("北館");
        let mut b = cite("搬入手順");
        store::correct(
            &mut db,
            "a",
            serde_json::from_value(json!({
                "request_id":Uuid::new_v4(),"id":b["id"],"version":1,"reason":"搬入口の変更予定",
                "revision":{"change":{"at":at,"replacement":fact("新しい搬入手順")}}
            }))
            .unwrap(),
        )
        .unwrap();
        b["version"] = json!(2);
        let [source, direct, redirect, target, section] = std::array::from_fn(|_| Uuid::new_v4());
        crate::articles::edit(&mut db, "a", serde_json::from_value(json!({"pages":[
            {"id":source,"version":0,"title":"会場","links":[redirect],
             "sections":[{"version":0,"markdown":"北館","sources":[a]}]},
            {"id":direct,"version":0,"title":"案内",
             "sections":[{"version":0,"markdown":format!("[手順](/sections/{section})"),"sources":[a]}]},
            {"id":redirect,"version":0,"title":"旧手順","redirects":[target]},
            {"id":target,"version":0,"title":"手順","links":[source],
             "sections":[{"id":section,"version":0,"markdown":"搬入手順","sources":[b]}]}
        ]})).unwrap()).unwrap();
        for id in [source, direct] {
            let before = snapshot(&db, id, "2099-09-30T23:59:59.999999999Z").unwrap();
            let after = snapshot(&db, id, at).unwrap();
            assert_eq!(after["version"], before["version"]);
            assert_eq!(after["content_state"], "current");
            assert_ne!(after["token"], before["token"]);
        }
    }

    #[test]
    fn scheduled_candidate_needs_review_again_when_it_occurs() {
        let mut db = Connection::open_in_memory().unwrap();
        store::migrate(&mut db).unwrap();
        let at = "2099-10-01T00:00:00.000000000Z";
        let mut record = |fact: Value| {
            store::record(
                &mut db,
                "a",
                serde_json::from_value(json!({
                    "request_id":Uuid::new_v4(),"topic":"show","fact":fact
                }))
                .unwrap(),
            )
            .unwrap()
        };
        let source = json!({"kind":"statement","reference":"試験"});
        let venue = record(json!({"text":"北館で開催","source":source}));
        let event = record(json!({"text":"搬入","occurred_at":at,"source":source}));
        wiki::publish(
            &mut db,
            "a",
            serde_json::from_value(json!({
                "topic":"show","markdown":"会場は北館","sources":[{"id":venue["id"],"version":1}]
            }))
            .unwrap(),
        )
        .unwrap();
        let id = wiki::lookup(&db, "show", true, &[], at).unwrap()[0]["id"].clone();
        let current = inspect(&mut db, serde_json::from_value(id.clone()).unwrap()).unwrap();
        apply(
            &mut db,
            "a",
            serde_json::from_value(json!({"id":id,"version":1,"items":[
                {"id":event["id"],"version":1,"token":current["review"]["items"][0]["token"],
                 "decision":"excluded","reason":"no_impact"}
            ]}))
            .unwrap(),
        )
        .unwrap();
        let counts = |when| {
            wiki::lookup(&db, "show", true, &[], when).unwrap()[0]["review"]["counts"].clone()
        };
        assert_eq!(counts("2099-09-30T23:59:59.999999999Z")["excluded"], 1);
        assert_eq!(counts(at)["unreviewed"], 1);
    }
}

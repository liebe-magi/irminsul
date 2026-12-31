//! 公開済みの版だけで依存グラフを組む。閲覧用リンクは証拠の探索に使わない。
pub mod editorial;
use crate::store::{
    Error, Result, check, check_wiki_not_forgotten, normalize, pending_sources, read_records,
    timestamp,
};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct Citation {
    id: Uuid,
    version: i64,
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Section {
    #[serde(default = "Uuid::new_v4")]
    id: Uuid,
    version: i64,
    markdown: String,
    #[serde(default)]
    questions: Vec<String>,
    #[serde(default)]
    sources: Vec<Citation>,
    #[serde(default)]
    relations: Vec<Citation>,
    #[serde(default)]
    requires: Vec<Citation>,
    #[serde(default)]
    entities: Vec<Uuid>,
    #[serde(default)]
    historical: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Article {
    #[serde(default = "Uuid::new_v4")]
    id: Uuid,
    version: i64,
    title: String,
    #[serde(default)]
    sections: Vec<Section>,
    #[serde(default)]
    links: Vec<Uuid>,
    #[serde(default)]
    redirects: Vec<Uuid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    #[serde(default)]
    pages: Vec<Article>,
    #[serde(default)]
    retire: Vec<Citation>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Stored {
    page: Article,
    // 対象との紐付け・直接および間接引用も公開時の版に固定し、忘却時にも使う。
    pins: BTreeMap<Uuid, Pins>,
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
struct Pins {
    memories: BTreeSet<Citation>,
    bindings: BTreeSet<Citation>,
    relations: BTreeSet<Citation>,
}

#[derive(Clone)]
struct Head {
    stored: Stored,
    topic: Option<String>,
    legacy: bool,
    actor: String,
    at: String,
}
type Library = BTreeMap<Uuid, Head>;

fn load(db: &Connection) -> Result<Library> {
    let mut stmt = db.prepare("SELECT body,topic,legacy,actor,at FROM article_heads JOIN article_editions USING(id,version)")?;
    decode(stmt.query([])?)
}

fn decode(mut rows: rusqlite::Rows<'_>) -> Result<Library> {
    let mut books = Library::new();
    while let Some(r) = rows.next()? {
        let stored: Stored = serde_json::from_str(&r.get::<_, String>(0)?)?;
        if stored
            .page
            .sections
            .iter()
            .any(|s| !stored.pins.contains_key(&s.id))
        {
            return Err(Error::Schema);
        }
        books.insert(
            stored.page.id,
            Head {
                stored,
                topic: r.get(1)?,
                legacy: r.get(2)?,
                actor: r.get(3)?,
                at: r.get(4)?,
            },
        );
    }
    Ok(books)
}

fn reserve(db: &Connection, id: Uuid) -> Result<()> {
    if db
        .prepare_cached(
            "SELECT 1 FROM entities WHERE id=?1 UNION ALL SELECT 1 FROM memories WHERE id=?1
        UNION ALL SELECT 1 FROM forgotten_records WHERE memory_id=?1",
        )?
        .exists([id.to_string()])?
    {
        return Err(Error::Conflict);
    }
    if db.execute(
        "INSERT OR IGNORE INTO wiki_ids VALUES(?1)",
        [id.to_string()],
    )? == 0
    {
        return Err(Error::Conflict);
    }
    Ok(())
}

fn save(db: &Connection, h: &Head) -> Result<()> {
    let page = &h.stored.page;
    let id = page.id.to_string();
    db.execute(
        "INSERT INTO article_editions VALUES(?1,?2,?3,?4,?5)",
        params![
            id,
            page.version,
            serde_json::to_string(&h.stored)?,
            h.actor,
            h.at
        ],
    )?;
    let mut fields = vec![page.title.as_str()];
    for s in &page.sections {
        fields.push(&s.markdown);
        fields.extend(s.questions.iter().map(String::as_str));
    }
    db.execute(
        "INSERT INTO article_heads VALUES(?1,?2,?3,?4,?5)
        ON CONFLICT(id) DO UPDATE SET version=excluded.version,legacy=excluded.legacy,searchable=excluded.searchable",
        params![id, page.version, h.topic, h.legacy,normalize(&fields.join("\n"))],
    )?;
    db.execute("DELETE FROM article_keys WHERE page_id=?1", [&id])?;
    let mut stmt = db.prepare_cached("INSERT OR IGNORE INTO article_keys VALUES(?1,?2,?3)")?;
    let mut add = |kind: &str, target: Uuid| -> Result<()> {
        stmt.execute(params![id, kind, target.to_string()])?;
        Ok(())
    };
    for link in references(page) {
        add("link", *link)?;
    }
    for s in &page.sections {
        add("section", s.id)?;
        for pre in &s.requires {
            add("needs", pre.id)?;
        }
        for entity in &s.entities {
            add("lookup", *entity)?;
        }
        if !h.legacy {
            for c in &h.stored.pins[&s.id].memories {
                add("lookup", c.id)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn migrate(db: &Connection) -> Result<()> {
    db.execute_batch(include_str!("articles.sql"))?;
    let mut stmt = db.prepare("SELECT topic FROM wiki_pages")?;
    for topic in stmt.query_map([], |r| r.get::<_, String>(0))? {
        legacy(db, &topic?)?;
    }
    Ok(())
}

// 旧形式の入力にも固定 ID を割り当てる。移行時に失効した説明を再承認しない。
pub(crate) fn legacy(db: &Connection, topic: &str) -> Result<()> {
    let old=db.query_row("SELECT body,legacy FROM article_heads JOIN article_editions USING(id,version) WHERE topic=?1",
        [topic],|r|Ok((r.get::<_,String>(0)?,r.get::<_,bool>(1)?))).optional()?;
    let (id, sid, version) = if let Some((raw, legacy)) = old {
        if !legacy {
            return Err(Error::Conflict);
        }
        let prior: Stored = serde_json::from_str(&raw)?;
        (
            prior.page.id,
            prior.page.sections[0].id,
            prior.page.version + 1,
        )
    } else {
        let ids = (Uuid::new_v4(), Uuid::new_v4());
        reserve(db, ids.0)?;
        reserve(db, ids.1)?;
        (ids.0, ids.1, 1)
    };
    let (markdown, questions, actor, at): (String, String, String, String) = db.query_row(
        "SELECT markdown,questions,published_by,published_at FROM wiki_pages WHERE topic=?1",
        [topic],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let raw:String=db.query_row("SELECT json_group_array(json_object('id',memory_id,'version',version) ORDER BY memory_id) FROM wiki_sources WHERE topic=?1",[topic],|r|r.get(0))?;
    let sources: Vec<Citation> = serde_json::from_str(&raw)?;
    let pins = Pins {
        memories: sources.iter().copied().collect(),
        ..Default::default()
    };
    let title = markdown
        .lines()
        .next()
        .unwrap_or_default()
        .trim_end()
        .strip_prefix("# ")
        .unwrap_or_default()
        .to_owned();
    let section = Section {
        id: sid,
        version,
        markdown,
        questions: serde_json::from_str(&questions)?,
        sources,
        relations: vec![],
        requires: vec![],
        entities: vec![],
        historical: false,
    };
    let page = Article {
        id,
        version,
        title,
        sections: vec![section],
        links: vec![],
        redirects: vec![],
    };
    let h = Head {
        stored: Stored {
            page,
            pins: BTreeMap::from([(sid, pins)]),
        },
        topic: Some(topic.to_owned()),
        legacy: true,
        actor,
        at,
    };
    save(db, &h)?;
    if version > 1 && db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? >= 12 {
        let cited = h.stored.pins[&sid].memories.iter().map(|c| c.id).collect();
        delete_decisions(db, id, &obsolete_decisions(db, &h, &cited, &h.at)?)?;
    }
    Ok(())
}

fn unique<T: Ord>(items: &[T]) -> bool {
    items.iter().collect::<BTreeSet<_>>().len() == items.len()
}

fn owner_map(books: &Library) -> Result<BTreeMap<Uuid, Uuid>> {
    let mut owners = BTreeMap::new();
    for (id, h) in books {
        for s in &h.stored.page.sections {
            if owners.insert(s.id, *id).is_some() {
                return Err(Error::Conflict);
            }
        }
    }
    Ok(owners)
}

// Kahn 順で前提から処理する。リンクの循環はこの検査の対象外。
fn order(books: &Library) -> Result<Vec<Uuid>> {
    let mut waiting = BTreeMap::<Uuid, usize>::new();
    let mut children = BTreeMap::<Uuid, Vec<Uuid>>::new();
    for h in books.values() {
        for s in &h.stored.page.sections {
            waiting.insert(s.id, 0);
        }
    }
    for h in books.values() {
        for s in &h.stored.page.sections {
            for c in &s.requires {
                if waiting.contains_key(&c.id) {
                    *waiting.get_mut(&s.id).unwrap() += 1;
                    children.entry(c.id).or_default().push(s.id);
                }
            }
        }
    }
    let mut ready: Vec<_> = waiting
        .iter()
        .filter(|(_, n)| **n == 0)
        .map(|(id, _)| *id)
        .collect();
    let mut result = vec![];
    while let Some(id) = ready.pop() {
        result.push(id);
        for child in children.remove(&id).unwrap_or_default() {
            let remaining = waiting.get_mut(&child).unwrap();
            *remaining -= 1;
            if *remaining == 0 {
                ready.push(child);
            }
        }
    }
    if result.len() != waiting.len() {
        return Err(Error::Invalid);
    }
    Ok(result)
}

fn pin(db: &Connection, s: &Section, prior: &BTreeMap<Uuid, Pins>) -> Result<Pins> {
    let mut pins = Pins::default();
    pins.memories.extend(&s.sources);
    for rel in &s.relations {
        pins.relations.insert(*rel);
        let mut stmt = db.prepare_cached(
            "SELECT memory_id,memory_version FROM relation_sources WHERE id=?1 AND version=?2",
        )?;
        let mut rows = stmt.query(params![rel.id.to_string(), rel.version])?;
        while let Some(r) = rows.next()? {
            pins.memories.insert(Citation {
                id: r.get::<_, String>(0)?.parse().map_err(|_| Error::Invalid)?,
                version: r.get(1)?,
            });
        }
    }
    for c in &s.requires {
        let p = prior.get(&c.id).ok_or(Error::Conflict)?;
        pins.memories.extend(&p.memories);
        pins.bindings.extend(&p.bindings);
        pins.relations.extend(&p.relations);
    }
    if pins.memories.is_empty() {
        return Err(Error::Invalid);
    }
    let ids = serde_json::to_string(&pins.memories.iter().map(|c| c.id).collect::<Vec<_>>())?;
    for entity in &s.entities {
        let mut stmt = db.prepare_cached("SELECT id,version FROM current_mentions WHERE entity_id=?1 AND memory_id IN (SELECT value FROM json_each(?2))")?;
        let mut rows = stmt.query(params![entity.to_string(), ids])?;
        let mut found = false;
        while let Some(r) = rows.next()? {
            found = true;
            pins.bindings.insert(Citation {
                id: r.get::<_, String>(0)?.parse().map_err(|_| Error::Invalid)?,
                version: r.get(1)?,
            });
        }
        if !found {
            return Err(Error::Conflict);
        }
    }
    Ok(pins)
}

#[derive(Default, Serialize)]
struct Review {
    invalid: Vec<Value>,
    pending: Vec<Value>,
}

fn review(db: &Connection, books: &Library, now: &str) -> Result<BTreeMap<Uuid, Review>> {
    let owners = owner_map(books)?;
    let mut results = BTreeMap::<Uuid, Review>::new();
    for id in order(books)? {
        let head = &books[&owners[&id]];
        let s = head
            .stored
            .page
            .sections
            .iter()
            .find(|s| s.id == id)
            .unwrap();
        let pins = head.stored.pins.get(&id).ok_or(Error::Schema)?;
        let mut result = Review::default();
        for pre in &s.requires {
            if !results.get(&pre.id).is_some_and(|r| r.invalid.is_empty())
                || !books[&owners[&pre.id]]
                    .stored
                    .page
                    .sections
                    .iter()
                    .any(|p| p.id == pre.id && p.version == pre.version)
            {
                result
                    .invalid
                    .push(json!({"section":pre,"reason":"section_changed"}));
            }
        }
        for c in &pins.memories {
            let key = c.id.to_string();
            let (v,withdrawn,start,end,occurred)=db.prepare_cached(
                "SELECT version,withdrawn,valid_from,valid_until,json_extract(fact,'$.occurred_at') FROM memories WHERE id=?1"
            )?.query_row([&key],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,bool>(1)?,
                r.get::<_,Option<String>>(2)?,r.get::<_,Option<String>>(3)?,r.get::<_,Option<String>>(4)?)))
                .optional()?.ok_or(Error::Conflict)?;
            let expired = end
                .as_deref()
                .is_some_and(|e| e <= now && (!head.legacy || e > head.at.as_str()));
            let instant = occurred
                .as_deref()
                .map(|t| t.parse().map(timestamp))
                .transpose()
                .map_err(|_| Error::Invalid)?;
            let time_invalid = start.as_deref().is_some_and(|t| t > now)
                || (!s.historical && expired)
                || (!head.legacy
                    && start.is_none()
                    && instant
                        .as_deref()
                        .is_some_and(|t| if s.historical { t > now } else { t != now }));
            if withdrawn || v != c.version || time_invalid {
                result.invalid.push(json!({"id":key,"version":c.version,"current_version":v,"withdrawn":withdrawn,
                    "valid_until":end,"reason":if withdrawn {"withdrawn"} else if v!=c.version {"version_changed"} else {"outside_period"}}));
            } else {
                for p in pending_sources(db, Some(&key), None)? {
                    if !result.pending.contains(&p) {
                        result.pending.push(p);
                    }
                }
            }
        }
        for c in &pins.bindings {
            if !db
                .prepare_cached("SELECT 1 FROM current_mentions WHERE id=?1 AND version=?2")?
                .exists(params![c.id.to_string(), c.version])?
            {
                result
                    .invalid
                    .push(json!({"mention":c,"reason":"assignment_changed"}));
            }
        }
        for c in &pins.relations {
            if !db.prepare_cached("SELECT 1 FROM latest_relations WHERE id=?1 AND version=?2 AND state='verified'
                AND basis<>'planned' AND ((valid_from<=?3 AND (?4 OR valid_until IS NULL OR ?3<valid_until))
                OR (?4 AND occurred_at<=?3))")?.exists(params![c.id.to_string(),c.version,now,s.historical])? {
                result.invalid.push(json!({"relation":c,"reason":"relation_invalid"}));
            }
        }
        results.insert(id, result);
    }
    Ok(results)
}

// 新規ページの ID を省略して同じ下書きを再送しても、別のページにしない。
fn same_draft(a: &Article, b: &Article) -> bool {
    a.title == b.title
        && a.links == b.links
        && a.redirects == b.redirects
        && a.sections.len() == b.sections.len()
        && a.sections.iter().zip(&b.sections).all(|(s, t)| {
            let mut copy = s.clone();
            copy.id = t.id;
            copy.version = t.version;
            copy == *t
        })
}

pub fn edit(db: &mut Connection, actor: &str, batch: Batch) -> Result<Value> {
    if batch.pages.is_empty() && batch.retire.is_empty() {
        return Err(Error::Invalid);
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = timestamp(Utc::now());
    let mut books = load(&tx)?;
    let mut touched = BTreeSet::new();
    let mut changed = BTreeSet::new();
    let old: BTreeMap<_, _> = books
        .values()
        .flat_map(|h| {
            h.stored
                .page
                .sections
                .iter()
                .map(|s| (s.id, (s.clone(), h.stored.pins[&s.id].clone(), h.legacy)))
        })
        .collect();
    let mut pins: BTreeMap<_, _> = old.iter().map(|(id, (_, p, _))| (*id, p.clone())).collect();
    for target in &batch.retire {
        let h = books.remove(&target.id).ok_or(Error::Missing)?;
        if h.stored.page.version != target.version {
            return Err(Error::Conflict);
        }
        if h.legacy {
            tx.execute("DELETE FROM wiki_pages WHERE topic=?1", [h.topic])?;
        }
        tx.execute(
            "DELETE FROM article_heads WHERE id=?1",
            [target.id.to_string()],
        )?;
    }
    for mut page in batch.pages {
        if !touched.insert(page.id) {
            return Err(Error::Invalid);
        }
        let topic = if let Some(h) = books.get(&page.id) {
            if h.stored.page.version != page.version {
                return Err(Error::Conflict);
            }
            if h.legacy {
                tx.execute("DELETE FROM wiki_pages WHERE topic=?1", [&h.topic])?;
            }
            h.topic.clone()
        } else {
            if page.version != 0 {
                return Err(Error::Conflict);
            }
            if books.values().any(|h| same_draft(&page, &h.stored.page)) {
                return Err(Error::Duplicate);
            }
            reserve(&tx, page.id)?;
            None
        };
        check(&page.title)?;
        check_wiki_not_forgotten(&tx, "", &page.title, "")?;
        if !unique(&page.links)
            || !unique(&page.redirects)
            || (page.sections.is_empty() && page.links.is_empty() && page.redirects.is_empty())
            || (!page.redirects.is_empty() && (!page.sections.is_empty() || !page.links.is_empty()))
        {
            return Err(Error::Invalid);
        }
        page.version += 1;
        for (index, s) in page.sections.iter_mut().enumerate() {
            check(&s.markdown)?;
            // 互換記事を読むだけ、または別の節だけを直す場合には移行を強制しない。
            let same_place = old
                .get(&s.id)
                .is_some_and(|(prior, _, legacy)| !legacy && prior == s)
                && (index != 0
                    || books.get(&page.id).is_some_and(|h| {
                        h.stored.page.title == page.title
                            && h.stored.page.sections.first() == Some(s)
                    }));
            if !same_place
                && let Some(reason) =
                    crate::headings::problem(&s.markdown, (index == 0).then_some(&page.title))
            {
                return Err(Error::WikiHeading {
                    section: s.id,
                    reason,
                });
            }
            for q in &s.questions {
                check(q)?;
                check_wiki_not_forgotten(&tx, "", q, "")?;
            }
            check_wiki_not_forgotten(&tx, "", &s.markdown, "")?;
            if !unique(&s.sources)
                || !unique(&s.requires)
                || !unique(&s.relations)
                || !unique(&s.entities)
            {
                return Err(Error::Invalid);
            }
            if let Some((prior, _, legacy)) = old.get(&s.id) {
                if s.version != prior.version {
                    return Err(Error::Conflict);
                }
                if prior == s && !legacy {
                    continue;
                }
            } else {
                if s.version != 0 {
                    return Err(Error::Conflict);
                }
                reserve(&tx, s.id)?;
            }
            s.version += 1;
            changed.insert(s.id);
        }
        books.insert(
            page.id,
            Head {
                stored: Stored {
                    page,
                    pins: BTreeMap::new(),
                },
                topic,
                legacy: false,
                actor: actor.to_owned(),
                at: now.clone(),
            },
        );
    }
    let owners = owner_map(&books)?;
    if books
        .values()
        .any(|h| references(&h.stored.page).any(|id| !books.contains_key(id)))
    {
        return Err(Error::Missing);
    }
    for id in &touched {
        let page = &books[id].stored.page;
        if !page.redirects.is_empty() {
            let mut stack = page.redirects.clone();
            let mut seen = BTreeSet::new();
            while let Some(next) = stack.pop() {
                if next == *id {
                    return Err(Error::Invalid);
                }
                if seen.insert(next) {
                    stack.extend(&books[&next].stored.page.redirects);
                }
            }
        }
    }
    for id in order(&books)? {
        let h = books.get_mut(&owners[&id]).unwrap();
        if !touched.contains(&h.stored.page.id) {
            continue;
        }
        if changed.contains(&id) {
            let s = h.stored.page.sections.iter().find(|s| s.id == id).unwrap();
            pins.insert(id, pin(&tx, s, &pins)?);
        }
        h.stored.pins.insert(id, pins[&id].clone());
    }
    let reviews = review(&tx, &books, &now)?;
    if changed.iter().any(|id| !reviews[id].invalid.is_empty()) {
        return Err(Error::Conflict);
    }
    let mut saved = vec![];
    for id in touched {
        let h = &books[&id];
        save(&tx, h)?;
        if h.stored.page.version > 1 {
            let cited = visible_citations(h, &reviews);
            delete_decisions(&tx, id, &obsolete_decisions(&tx, h, &cited, &now)?)?;
        }
        saved.push(json!({"id":id,"version":h.stored.page.version,
            "sections":h.stored.page.sections.iter().map(|s|Citation{id:s.id,version:s.version}).collect::<Vec<_>>() }));
    }
    tx.commit()?;
    Ok(json!({"pages":saved,"retired":batch.retire}))
}

pub fn history(db: &Connection, id: Uuid) -> Result<Value> {
    let mut stmt =
        db.prepare("SELECT body,actor,at FROM article_editions WHERE id=?1 ORDER BY version")?;
    let mut rows = stmt.query([id.to_string()])?;
    let mut entries = vec![];
    while let Some(r) = rows.next()? {
        let stored: Stored = serde_json::from_str(&r.get::<_, String>(0)?)?;
        entries.push(
            json!({"page":stored.page,"actor":r.get::<_,String>(1)?,"at":r.get::<_,String>(2)?}),
        );
    }
    Ok(json!({"editions":entries}))
}

// 公開時の判断の引き継ぎと、通常照会・日次完了時の候補判定を揃える。
const CANDIDATE_FILTER: &str = "
    (topic=?1 OR chain_id IN (SELECT chain_id FROM memories WHERE id IN (SELECT value FROM json_each(?5)))
     OR id IN (SELECT m.memory_id FROM current_mentions m JOIN entity_roots r ON r.id=m.entity_id
       WHERE r.root IN (SELECT root FROM entity_roots WHERE id IN (SELECT value FROM json_each(?2)))))
    AND NOT withdrawn AND (valid_from IS NULL OR valid_from<=?3)
    AND (valid_until IS NULL OR ?3<valid_until)
    AND id NOT IN (SELECT value FROM json_each(?4))";

fn referenced(head: &Head) -> BTreeSet<Uuid> {
    head.stored
        .pins
        .values()
        .flat_map(|p| p.memories.iter().map(|c| c.id))
        .collect()
}

fn visible_citations(h: &Head, reviews: &BTreeMap<Uuid, Review>) -> BTreeSet<Uuid> {
    h.stored
        .pins
        .iter()
        .filter(|(sid, _)| reviews[sid].invalid.is_empty())
        .flat_map(|(_, pins)| pins.memories.iter().map(|c| c.id))
        .collect()
}

fn obsolete_decisions(
    db: &Connection,
    h: &Head,
    cited: &BTreeSet<Uuid>,
    now: &str,
) -> Result<Vec<String>> {
    let page = &h.stored.page;
    let entities: BTreeSet<_> = page.sections.iter().flat_map(|s| &s.entities).collect();
    // 目次・転送に変えたときは旧トピックに記録が残っていても判断を引き継がない。
    let topic = h.topic.as_ref().filter(|_| !page.sections.is_empty());
    let mut stmt = db.prepare_cached(&format!(
        "SELECT memory_id FROM article_decisions WHERE page_id=?6 AND decision<>'unreviewed'
         AND memory_id NOT IN (SELECT id FROM memories WHERE {CANDIDATE_FILTER}) ORDER BY memory_id"
    ))?;
    Ok(stmt
        .query_map(
            params![
                topic,
                serde_json::to_string(&entities)?,
                now,
                serde_json::to_string(cited)?,
                serde_json::to_string(&referenced(h))?,
                page.id.to_string()
            ],
            |r| r.get(0),
        )?
        .collect::<rusqlite::Result<_>>()?)
}

fn delete_decisions(db: &Connection, page: Uuid, obsolete: &[String]) -> Result<()> {
    if !obsolete.is_empty() {
        db.execute(
            "DELETE FROM article_decisions WHERE page_id=?1
             AND memory_id IN (SELECT value FROM json_each(?2))",
            params![page.to_string(), serde_json::to_string(obsolete)?],
        )?;
    }
    Ok(())
}

fn unreflected(
    db: &Connection,
    head: &Head,
    entities: &BTreeSet<Uuid>,
    cited: &BTreeSet<Uuid>,
    now: &str,
    mode: ReviewMode,
) -> Result<Vec<Value>> {
    let referenced = referenced(head);
    if head.topic.is_none() && referenced.is_empty() {
        return Ok(vec![]);
    }
    let range = match mode {
        ReviewMode::Daily { after, through } => Some((after, through)),
        _ => None,
    };
    let mut stmt = db.prepare_cached(&format!(
        "SELECT id,topic,fact,valid_from,valid_until,recorded_at,recorded_by,version,
                withdrawn,previous_id,revisions FROM memories
         WHERE {CANDIDATE_FILTER}
         AND (?6 IS NULL OR (id,version) IN
             (SELECT memory_id,version FROM dream_changes WHERE seq>?6 AND seq<=?7))
         ORDER BY recorded_at,rowid"
    ))?;
    read_records(
        db,
        stmt.query(params![
            head.topic,
            serde_json::to_string(entities)?,
            now,
            serde_json::to_string(cited)?,
            serde_json::to_string(&referenced)?,
            range.map(|r| r.0),
            range.map(|r| r.1)
        ])?,
        now,
        false,
    )
}

fn references(p: &Article) -> impl Iterator<Item = &Uuid> {
    p.links.iter().chain(&p.redirects)
}

// FTS は候補抽出専用。失効した節だけにヒットした場合は公開時に除外する。
fn candidates(db: &Connection, key: &str, exact: bool, records: &[Value]) -> Result<Library> {
    let mut keys = BTreeSet::from([key]);
    for r in records {
        for field in ["topic", "id"] {
            if let Some(k) = r[field].as_str() {
                keys.insert(k);
            }
        }
        if let Some(ms) = r["mentions"].as_array() {
            for m in ms {
                if let Some(k) = m["entity_id"].as_str() {
                    keys.insert(k);
                }
            }
        }
    }
    books_for_keys(db, keys, (!exact).then_some(key))
}

fn books_for_keys(db: &Connection, keys: impl Serialize, search: Option<&str>) -> Result<Library> {
    let (predicate, needle) = match search {
        None => ("0", String::new()),
        Some(key) if key.chars().count() < 3 => ("instr(searchable,?2)>0", key.to_owned()),
        Some(key) => (
            "rowid IN (SELECT rowid FROM article_fts WHERE article_fts MATCH ?2)",
            format!("\"{}\"", key.replace('"', "\"\"")),
        ),
    };
    let mut stmt = db.prepare_cached(&format!(
      "WITH RECURSIVE keys(k) AS (SELECT value FROM json_each(?1)),
       matched(id) AS (
        SELECT id FROM article_heads WHERE id IN keys OR topic IN keys OR {predicate}
        UNION SELECT page_id FROM article_keys WHERE kind IN ('lookup','section') AND target IN keys
       ),
       needed(id) AS (
        SELECT id FROM matched
        UNION SELECT j.value FROM needed n JOIN article_heads h ON h.id=n.id
            JOIN article_editions e ON e.id=h.id AND e.version=h.version,
            json_each(e.body,'$.page.redirects') j
        UNION SELECT b.page_id FROM needed n JOIN article_keys a ON a.page_id=n.id AND a.kind='needs'
            JOIN article_keys b ON b.kind='section' AND b.target=a.target
       )
       SELECT body,topic,legacy,actor,at FROM article_heads JOIN article_editions USING(id,version)
       WHERE id IN needed AND ?2 IS NOT NULL"))?;
    decode(stmt.query(params![serde_json::to_string(&keys)?, needle])?)
}

pub(crate) fn render(
    db: &Connection,
    now: &str,
    query: Option<(&str, bool, &[Value])>,
) -> Result<Vec<Value>> {
    render_pages(db, now, query, None, ReviewMode::Read)
}

#[derive(Clone, Copy)]
enum ReviewMode {
    Read,
    Round,
    Tokens,
    Daily { after: i64, through: i64 },
}

/// 巡回候補にも通常の失効判定を適用し、本文と照合トークンは返さない。
pub fn round_pages(db: &Connection, now: &str) -> Result<Vec<Value>> {
    render_pages(db, now, None, Some(View::Index), ReviewMode::Round)
}

pub(crate) fn check_daily(db: &Connection, now: &str, after: i64, through: i64) -> Result<()> {
    render_pages(db, now, None, None, ReviewMode::Daily { after, through })?;
    Ok(())
}

// ビューアも通常照会と同じ失効判定を通す。旧形式のページも UUID で開けるようにする。
pub enum View<'a> {
    Map,
    Index,
    Search(&'a str),
    Page(&'a str),
    Graph,
}

pub fn view(db: &Connection, now: &str, view: View<'_>) -> Result<Vec<Value>> {
    if let View::Search(term) = view {
        let key = normalize(term);
        check(&key)?;
        return render_pages(
            db,
            now,
            Some((&key, false, &[])),
            Some(view),
            ReviewMode::Read,
        );
    }
    render_pages(db, now, None, Some(view), ReviewMode::Read)
}

fn render_pages(
    db: &Connection,
    now: &str,
    query: Option<(&str, bool, &[Value])>,
    view: Option<View<'_>>,
    mode: ReviewMode,
) -> Result<Vec<Value>> {
    let mut books = match query {
        Some((key, exact, records)) => candidates(db, key, exact, records)?,
        None => load(db)?,
    };
    // 旧形式の保存題名には閉じ記号も含まれる。表示時だけ本文と同じ解釈に揃える。
    if view.is_some() && matches!(mode, ReviewMode::Read) {
        for head in books.values_mut().filter(|h| h.legacy) {
            let page = &mut head.stored.page;
            if page.title.ends_with('#')
                && let Some(line) = page
                    .sections
                    .first()
                    .and_then(|s| s.markdown.lines().next())
                && let Some((_, label)) = crate::headings::leading(&crate::headings::parse(line))
            {
                page.title = label;
            }
        }
    }
    let reviews = review(db, &books, now)?;
    // 転送元からも、失効した節を含むページの見出しは公開しない。
    let visible_title = |id: &Uuid| {
        let page = &books.get(id)?.stored.page;
        (!page.title.is_empty()
            && page
                .sections
                .iter()
                .all(|s| reviews[&s.id].invalid.is_empty()))
        .then_some(&page.title)
    };
    let mut backlinks = db.prepare_cached(
        "SELECT page_id FROM article_keys WHERE kind='link' AND target=?1 ORDER BY page_id",
    )?;
    let mut pages = vec![];
    for (id, h) in &books {
        let p = &h.stored.page;
        // 全景とサイドバーでは本文や未反映記録を構築しない。
        let sidebar = matches!(view, Some(View::Page(key)) if key != id.to_string());
        if sidebar || matches!(view, Some(View::Map)) {
            let valid = |s: &Section| reviews[&s.id].invalid.is_empty();
            let mut summary = json!({
                "id":id, "title":visible_title(id), "redirects":p.redirects,
                "topic":h.topic.as_ref().filter(|_| p.sections.iter().all(valid))
            });
            if !sidebar {
                let citations: BTreeSet<_> = p
                    .sections
                    .iter()
                    .filter(|s| valid(s))
                    .flat_map(|s| &h.stored.pins[&s.id].memories)
                    .map(|citation| citation.id)
                    .collect();
                summary["links"] = json!(p.links);
                summary["citations"] = json!(citations);
            }
            pages.push(summary);
            continue;
        }
        let mut bad = vec![];
        let mut pending = vec![];
        let mut sections = vec![];
        let mut entities = BTreeSet::<Uuid>::new();
        let mut sources = BTreeSet::new();
        let mut text = vec![];
        let mut questions = vec![];
        for s in &p.sections {
            let r = &reviews[&s.id];
            entities.extend(&s.entities);
            if !r.invalid.is_empty() {
                bad.extend_from_slice(&r.invalid);
                sections.push(
                    json!({"id":s.id,"version":s.version,"state":"stale","invalidated":r.invalid}),
                );
                continue;
            }
            sources.extend(h.stored.pins[&s.id].memories.iter().copied());
            text.push(s.markdown.as_str());
            questions.extend(s.questions.iter().cloned());
            let mut visible = serde_json::to_value(s)?;
            if matches!(view, Some(View::Page(_) | View::Graph)) {
                visible["evidence"] = json!(h.stored.pins[&s.id].memories);
            }
            visible["state"] = json!("current");
            if !r.pending.is_empty() {
                visible["state"] = json!("pending_review");
                visible["pending_sources"] = json!(r.pending);
                for update in &r.pending {
                    if !pending.contains(update) {
                        pending.push(update.clone());
                    }
                }
            }
            sections.push(visible);
        }
        let title = visible_title(id);
        let cited: BTreeSet<Uuid> = sources.iter().map(|c| c.id).collect();
        let markdown = text.join("\n\n");
        if let Some((key, exact, records)) = query {
            let direct = h.topic.as_deref() == Some(key)
                || id.to_string() == key
                || p.sections.iter().any(|s| s.id.to_string() == key)
                || entities.iter().any(|e| e.to_string() == key)
                || records.iter().any(|r| {
                    h.topic.as_ref().is_some_and(|t| r["topic"] == *t)
                        || (!h.legacy
                            && (h.stored.pins.values().any(|pins| {
                                pins.memories.iter().any(|c| r["id"] == c.id.to_string())
                            }) || r["mentions"].as_array().is_some_and(|ms| {
                                ms.iter().any(|m| {
                                    entities.iter().any(|e| m["entity_id"] == e.to_string())
                                })
                            })))
                });
            if !direct
                && (exact
                    || !normalize(&format!(
                        "{}\n{}\n{}",
                        title.map(String::as_str).unwrap_or_default(),
                        markdown,
                        questions.join("\n")
                    ))
                    .contains(key))
            {
                continue;
            }
        }
        let extra = match view {
            Some(View::Graph) => vec![],
            _ => unreflected(db, h, &entities, &cited, now, mode)?,
        };
        if matches!(mode, ReviewMode::Daily { .. }) {
            if !extra.is_empty() && !sections.is_empty() {
                editorial::annotate(db, h, &mut json!({}), &sections, &cited, &extra, mode)?;
            }
            continue;
        }
        let content_state = if !bad.is_empty() && text.is_empty() {
            "stale"
        } else if !bad.is_empty() {
            "partial"
        } else if !pending.is_empty() {
            "pending_review"
        } else {
            "current"
        };
        // 既存クライアントには未引用を含む従来の集計を返す。
        let state = if content_state == "current" && !extra.is_empty() {
            "partial"
        } else {
            content_state
        };
        let mut out = json!({"topic":h.topic,"title":title,"state":state});
        if !pending.is_empty() {
            out["pending_sources"] = json!(pending);
        }
        if view.is_some() || query.is_some() || !h.legacy {
            out["id"] = json!(id);
            out["version"] = json!(p.version);
            out["links"] = json!(p.links);
            out["redirects"] = json!(p.redirects);
            if !p.redirects.is_empty() {
                out["redirect_targets"] = p
                    .redirects
                    .iter()
                    .map(|target| json!({"id":target,"title":visible_title(target)}))
                    .collect();
            }
            out["backlinks"] = json!(
                backlinks
                    .query_map([id.to_string()], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            );
        }
        if !sections.is_empty() {
            out["content_state"] = json!(content_state);
            if !matches!(view, Some(View::Graph)) {
                editorial::annotate(db, h, &mut out, &sections, &cited, &extra, mode)?;
                if matches!(mode, ReviewMode::Round) {
                    out["heading_problem"] = json!(sections.iter().enumerate().any(|(i, s)| {
                        s["markdown"].as_str().is_some_and(|md| {
                            crate::headings::problem(
                                md,
                                title.filter(|_| i == 0).map(String::as_str),
                            )
                            .is_some()
                        })
                    }));
                } else if query.is_none() && !matches!(view, Some(View::Page(_))) {
                    out["review"].as_object_mut().unwrap().remove("items");
                }
            }
        }
        if query.is_some() || matches!(view, Some(View::Page(_) | View::Graph)) {
            out["sections"] = json!(sections);
            out["unreflected"] = json!(extra);
            if !bad.is_empty() {
                out["invalidated"] = json!(bad);
            }
            if state != "stale" {
                out["markdown"] = json!(markdown);
                out["questions"] = json!(questions);
                out["sources"] = json!(sources);
                out["published_by"] = json!(h.actor);
                out["published_at"] = json!(h.at);
            }
        }
        pages.push(out);
    }
    if query.is_none() && view.is_none() && matches!(mode, ReviewMode::Read) {
        let mut stmt = db.prepare(
            "SELECT DISTINCT topic FROM memories WHERE topic<>'' AND NOT withdrawn
            AND (valid_from IS NULL OR valid_from<=?1) AND (valid_until IS NULL OR valid_until>?1)
            AND topic NOT IN (SELECT topic FROM article_heads WHERE topic IS NOT NULL)",
        )?;
        for topic in stmt.query_map([now], |r| r.get::<_, String>(0))? {
            pages.push(json!({"topic":topic?,"title":null,"state":"missing"}));
        }
    }
    pages.sort_by(|a, b| a["topic"].as_str().cmp(&b["topic"].as_str()));
    Ok(pages)
}

pub fn verify(db: &Connection) -> Result<()> {
    let books = load(db)?;
    owner_map(&books)?;
    order(&books)?;
    db.prepare("SELECT id FROM wiki_ids")?;
    db.prepare("SELECT page_id,kind,target FROM article_keys")?;
    db.prepare("SELECT rowid FROM article_fts WHERE article_fts MATCH ?1")?;
    if db.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND tbl_name='article_heads'
        AND name IN ('article_add','article_replace','article_delete')",
        [],
        |r| r.get::<_, i64>(0),
    )? != 3
    {
        return Err(Error::Schema);
    }
    if db
        .prepare(
            "SELECT 1 FROM article_editions WHERE json_extract(body,'$.page.id') IS NOT id
        OR json_extract(body,'$.page.version') IS NOT version",
        )?
        .exists([])?
    {
        return Err(Error::Schema);
    }
    Ok(())
}

// 版ごとに固定した推移的な根拠を使う。過去に別ページに移動した節も対象に含む。
pub(crate) fn forget(
    db: &Connection,
    ids: &[String],
    relations: &[String],
    texts: &BTreeSet<String>,
    apply: Option<(&[u8], &str, &str)>,
) -> Result<Value> {
    let books = load(db)?;
    let mut affected = vec![];
    let mut removed = BTreeSet::new();
    let mut stmt = db.prepare("SELECT body FROM article_editions ORDER BY id,version")?;
    let mut editions = vec![];
    let mut sections = BTreeSet::new();
    let mut dependents = BTreeMap::<Citation, Vec<Citation>>::new();
    let matches = |text: &str| texts.contains(&normalize(text));
    for raw in stmt.query_map([], |r| r.get::<_, String>(0))? {
        let edition: Stored = serde_json::from_str(&raw?)?;
        for section in edition.page.sections {
            let key = Citation {
                id: section.id,
                version: section.version,
            };
            let pins = edition.pins.get(&section.id).ok_or(Error::Schema)?;
            if pins
                .memories
                .iter()
                .any(|c| ids.contains(&c.id.to_string()))
                || pins
                    .relations
                    .iter()
                    .any(|c| relations.contains(&c.id.to_string()))
                || crate::store::matches_wiki_text(texts, &section.markdown)
                || section.questions.iter().any(|q| matches(q))
            {
                sections.insert(key);
            }
            for pre in section.requires {
                dependents.entry(pre).or_default().push(key);
            }
        }
    }
    // 本文の一致で見つかった節にも、公開時の節 ID と版を使って依存を辿る。
    let mut pending: Vec<_> = sections.iter().copied().collect();
    while let Some(key) = pending.pop() {
        for child in dependents.remove(&key).into_iter().flatten() {
            if sections.insert(child) {
                pending.push(child);
            }
        }
    }
    for raw in stmt.query_map([], |r| r.get::<_, String>(0))? {
        let mut edition: Stored = serde_json::from_str(&raw?)?;
        let page = &mut edition.page;
        let bad: BTreeSet<_> = page
            .sections
            .iter()
            .filter(|s| {
                sections.contains(&Citation {
                    id: s.id,
                    version: s.version,
                })
            })
            .map(|s| s.id)
            .collect();
        let title_matches = matches(&page.title);
        if bad.is_empty() && !title_matches {
            continue;
        }
        let mut entry = json!({"id":page.id,"version":page.version,"sections":bad});
        if title_matches {
            entry["title_matches"] = json!(true);
        }
        affected.push(entry);
        let current = books
            .get(&page.id)
            .is_some_and(|h| h.stored.page.version == page.version);
        if current && !bad.is_empty() && page.sections.iter().all(|s| bad.contains(&s.id)) {
            removed.insert(page.id);
        }
        if let Some((salt, now, _)) = apply {
            let block = |text: &str| -> Result<()> {
                if !text.is_empty() {
                    let hash = crate::store::wiki_markdown_hash(salt, "", &normalize(text));
                    db.execute(
                        "INSERT OR IGNORE INTO forgotten_claims VALUES(?1,?2)",
                        params![hash, now],
                    )?;
                }
                Ok(())
            };
            block(&page.title)?;
            for s in page.sections.iter().filter(|s| bad.contains(&s.id)) {
                block(&s.markdown)?;
                for q in &s.questions {
                    block(q)?;
                }
            }
        }
        page.sections.retain(|s| !bad.contains(&s.id));
        edition.pins.retain(|id, _| !bad.contains(id));
        page.title.clear();
        // 一部の節だけを忘却すると、残るページから別の記録の採否が外れることもある。
        if current && !removed.contains(&page.id) && !bad.is_empty() {
            let mut revised = books[&page.id].clone();
            revised.stored = edition.clone();
            let now = apply
                .map(|(_, now, _)| now.to_owned())
                .unwrap_or_else(|| timestamp(Utc::now()));
            let mut obsolete = obsolete_decisions(db, &revised, &BTreeSet::new(), &now)?;
            // 忘却対象自体の採否は下の外部キーによる削除とまとめて報告する。
            obsolete.retain(|memory| !ids.contains(memory));
            if apply.is_some() {
                delete_decisions(db, revised.stored.page.id, &obsolete)?;
            }
            for memory in obsolete {
                affected.push(json!({"id":revised.stored.page.id,"removed_decision":memory}));
            }
        }
        if apply.is_some() {
            editions.push((edition, current));
        }
    }
    // 閲覧用リンクの切断も事前表示に含める。リンクだけの空ページは公開を終える。
    loop {
        let before = removed.len();
        for h in books.values() {
            let p = &h.stored.page;
            if p.sections.is_empty() && references(p).all(|id| removed.contains(id)) {
                removed.insert(p.id);
            }
        }
        if removed.len() == before {
            break;
        }
    }
    for h in books.values() {
        let p = &h.stored.page;
        let links: Vec<_> = references(p).filter(|id| removed.contains(id)).collect();
        if !links.is_empty() {
            affected.push(json!({"id":p.id,"version":p.version,"removed_links":links}));
        }
    }
    // 現行版の書き換え・廃止で点検結果も消える。旧版だけの削除では維持する。
    let mut checked =
        db.prepare("SELECT page_id,page_version FROM article_checks WHERE result<>'unreviewed'")?;
    for result in checked.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
        let (page, version) = result?;
        if let Some(entry) = affected
            .iter_mut()
            .find(|a| a["id"] == page && a["version"] == version)
        {
            entry["removed_check"] = json!(true);
        }
    }
    // 採否は引用関係に現れない。外部キーで消える行も事前表示に含める。
    let mut decisions = db.prepare(
        "SELECT page_id,memory_id FROM article_decisions
         WHERE decision<>'unreviewed' AND (memory_id IN (SELECT value FROM json_each(?1))
            OR page_id IN (SELECT value FROM json_each(?2))) ORDER BY page_id,memory_id",
    )?;
    for row in decisions.query_map(
        params![
            serde_json::to_string(ids)?,
            serde_json::to_string(&removed)?
        ],
        |r| Ok(json!({"id":r.get::<_,String>(0)?,"removed_decision":r.get::<_,String>(1)?})),
    )? {
        affected.push(row?);
    }
    if let Some((_, now, actor)) = apply {
        for (mut edition, current) in editions {
            let page = &mut edition.page;
            let id = page.id.to_string();
            if current {
                if removed.contains(&page.id) {
                    db.execute("DELETE FROM article_heads WHERE id=?1", [&id])?;
                } else {
                    let mut h = books[&page.id].clone();
                    h.at = now.to_owned();
                    h.actor = actor.to_owned();
                    h.stored = edition.clone();
                    h.stored.page.version += 1;
                    save(db, &h)?;
                }
            }
            db.execute(
                "DELETE FROM article_editions WHERE id=?1 AND version=?2",
                params![id, edition.page.version],
            )?;
        }
        if !removed.is_empty() {
            for id in &removed {
                db.execute("DELETE FROM article_heads WHERE id=?1", [id.to_string()])?;
            }
            for h in load(db)?.values() {
                if !references(&h.stored.page).any(|id| removed.contains(id)) {
                    continue;
                }
                let mut revised = h.clone();
                let p = &mut revised.stored.page;
                p.links.retain(|id| !removed.contains(id));
                p.redirects.retain(|id| !removed.contains(id));
                p.version += 1;
                revised.actor = actor.to_owned();
                revised.at = now.to_owned();
                save(db, &revised)?;
            }
        }
    }
    if apply.is_some() && !removed.is_empty() {
        // 旧版からの移動先も忘却したページへ誘導しない。
        let mut history = db.prepare("SELECT body FROM article_editions")?;
        let mut scrub = Vec::new();
        for raw in history.query_map([], |r| r.get::<_, String>(0))? {
            let mut edition: Stored = serde_json::from_str(&raw?)?;
            let p = &mut edition.page;
            if !references(p).any(|id| removed.contains(id)) {
                continue;
            }
            p.links.retain(|id| !removed.contains(id));
            p.redirects.retain(|id| !removed.contains(id));
            scrub.push(edition);
        }
        for edition in scrub {
            db.execute(
                "UPDATE article_editions SET body=?1 WHERE id=?2 AND version=?3",
                params![
                    serde_json::to_string(&edition)?,
                    edition.page.id.to_string(),
                    edition.page.version
                ],
            )?;
        }
    }
    Ok(json!(affected))
}

// ページや節を直接開いたときだけ原記録を同じスナップショットで返す。
// 節を指定した場合、同じページの別の節を独立の根拠として混ぜない。
pub(crate) fn recall(
    db: &Connection,
    key: &str,
    pages: &Value,
    now: &str,
) -> Result<Option<(Value, Vec<Value>)>> {
    let Some((page_id, body)) = db
        .query_row(
            "SELECT id,body FROM article_heads JOIN article_editions USING(id,version)
        WHERE id=?1 OR id IN (SELECT page_id FROM article_keys WHERE kind='section' AND target=?1)",
            [key],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let page = pages
        .as_array()
        .and_then(|ps| ps.iter().find(|p| p["id"] == page_id))
        .ok_or(Error::Schema)?;
    let section = key != page_id;
    let mut state = if page["state"] == "stale" {
        "stale"
    } else if page["redirects"].as_array().is_some_and(|a| !a.is_empty()) {
        "redirect"
    } else {
        "resolved"
    };
    let stored: Stored = serde_json::from_str(&body)?;
    let mut sources = BTreeSet::new();
    for s in page["sections"].as_array().ok_or(Error::Schema)? {
        if section && s["id"] != key {
            continue;
        }
        if s["state"] == "stale" {
            if section {
                state = "stale";
            }
            continue;
        }
        let id = serde_json::from_value::<Uuid>(s["id"].clone())?;
        sources.extend(
            stored
                .pins
                .get(&id)
                .ok_or(Error::Schema)?
                .memories
                .iter()
                .copied(),
        );
    }
    let evidence = cited_records(db, now, &json!(sources), false)?;
    Ok(Some((
        json!({"kind":if section{"section"}else{"page"},"state":state,"key":key,"page_id":page_id}),
        evidence,
    )))
}

pub fn cited_records(
    db: &Connection,
    now: &str,
    sources: &Value,
    include_ended: bool,
) -> Result<Vec<Value>> {
    let mut stmt=db.prepare_cached("SELECT id,topic,fact,valid_from,valid_until,recorded_at,recorded_by,
        version,withdrawn,previous_id FROM memories
        WHERE (id,version) IN (SELECT json_extract(value,'$.id'),json_extract(value,'$.version') FROM json_each(?1))
        AND NOT withdrawn AND (valid_from IS NULL OR valid_from<=?2) AND (?3 OR valid_until IS NULL OR ?2<valid_until)
        ORDER BY recorded_at,rowid")?;
    read_records(
        db,
        stmt.query(params![sources.to_string(), now, include_ended])?,
        now,
        false,
    )
}

//! 変更の列挙と、エージェントが確認を終えた範囲の管理。
use crate::store::Error;
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const PAGE_SIZE: i64 = 100;

fn cursor(db: &Connection) -> rusqlite::Result<i64> {
    db.query_row(
        "SELECT coalesce(max(through_seq), 0) FROM dream_runs",
        [],
        |r| r.get(0),
    )
}

pub fn stats(db: &Connection) -> Result<Value, Error> {
    let tx = db.unchecked_transaction()?;
    let after = cursor(&tx)?;
    let (total, topics, withdrawn): (i64, i64, i64) = tx.query_row(
        "SELECT count(*), count(DISTINCT nullif(topic,'')), count(*) FILTER (WHERE withdrawn) FROM memories",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let pending: i64 = tx.query_row(
        "SELECT count(*) FROM dream_changes WHERE seq > ?1",
        [after],
        |r| r.get(0),
    )?;
    let pending_sources: i64 = tx.query_row(
        "SELECT count(*) FROM document_versions v WHERE reviewed_at IS NULL
         AND version=(SELECT max(version) FROM document_versions WHERE id=v.id)",
        [],
        |r| r.get(0),
    )?;
    let wiki_pages = crate::wiki::index(&tx)?;
    let mut wiki = [0_i64; 6];
    if let Some(pages) = wiki_pages["pages"].as_array() {
        for page in pages {
            match page["state"].as_str() {
                Some("current") => wiki[0] += 1,
                Some("partial") => wiki[1] += 1,
                Some("pending_review") => wiki[2] += 1,
                Some("stale") => wiki[3] += 1,
                Some("missing") => wiki[4] += 1,
                _ => wiki[5] += 1,
            }
        }
    }
    let mut wiki_summary = json!({
        "current": wiki[0],
        "partial": wiki[1],
        "pending_review": wiki[2],
        "stale": wiki[3],
        "missing": wiki[4]
    });
    if wiki[5] > 0 {
        wiki_summary["unknown"] = json!(wiki[5]);
    }
    Ok(json!({
        "records": total,
        "topics": topics,
        "withdrawn": withdrawn,
        "last_dream": after,
        "pending_changes": pending,
        "pending_sources": pending_sources,
        "wiki": wiki_summary
    }))
}

pub fn changes(db: &Connection) -> Result<Value, Error> {
    let tx = db.unchecked_transaction()?;
    let after = cursor(&tx)?;
    let mut batch = change_batch(&tx, after, i64::MAX)?;
    if batch["through"] != after {
        batch["token"] = json!(change_token(&batch)?);
    }
    Ok(batch)
}

fn change_token(batch: &Value) -> Result<String, Error> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(batch)?)))
}

fn change_batch(db: &Connection, after: i64, end: i64) -> Result<Value, Error> {
    let mut stmt = db.prepare(
        "SELECT c.seq, c.memory_id, c.version, nullif(m.topic,'')
         FROM dream_changes c JOIN memories m ON m.id=c.memory_id
         WHERE c.seq > ?1 AND c.seq <= ?2 ORDER BY c.seq LIMIT ?3",
    )?;
    let mut through = after;
    let mut rows = stmt.query(params![after, end, PAGE_SIZE])?;
    let mut changes = Vec::new();
    while let Some(row) = rows.next()? {
        through = row.get(0)?;
        changes.push(json!({"seq":through,"id":row.get::<_,String>(1)?,
            "version":row.get::<_,i64>(2)?,"topic":row.get::<_,Option<String>>(3)?}));
    }
    Ok(json!({"after":after,"through":through,"changes":changes}))
}

// 確認開始時に読んだ範囲だけを確定する。同時に別の整理が完了したら再取得する。
pub fn finish(
    db: &mut Connection,
    actor: &str,
    after: i64,
    through: i64,
    token: &str,
) -> Result<Value, Error> {
    if through <= after {
        return Err(Error::Invalid);
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if cursor(&tx)? != after {
        return Err(Error::Conflict);
    }
    // 新たに追記された変更は次回に残し、確認範囲内の削除・改名だけを検出する。
    let batch = change_batch(&tx, after, through)?;
    if batch["through"] != through || change_token(&batch)? != token {
        return Err(Error::Conflict);
    }
    // 資料確認や改稿は差分トークンを変えない。完了位置の確定と同じ取引で再照合する。
    if tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? >= 12 {
        crate::articles::check_daily(
            &tx,
            &crate::store::timestamp(chrono::Utc::now()),
            after,
            through,
        )?;
    }
    tx.execute(
        "INSERT INTO dream_runs(through_seq, actor) VALUES (?1, ?2)",
        params![through, actor],
    )?;
    tx.commit()?;
    Ok(json!({"last_dream":through}))
}

const REVIEW_SIZE: usize = 25;

// 通常照会と同じ失効判定を通す。旧版の本文や問いを点検用に複製しない。
fn page_summary(db: &Connection, id: &str, now: &str) -> Result<Value, Error> {
    let page = crate::articles::render(db, now, Some((id, true, &[])))?
        .into_iter()
        .find(|p| p["id"] == id)
        .ok_or(Error::Missing)?;
    let mut entities = std::collections::BTreeSet::new();
    let mut relations = std::collections::BTreeSet::new();
    for s in page["sections"].as_array().ok_or(Error::Schema)? {
        for e in s["entities"].as_array().into_iter().flatten() {
            entities.insert(e.as_str().ok_or(Error::Schema)?);
        }
        for r in s["relations"].as_array().into_iter().flatten() {
            relations.insert(r["id"].as_str().ok_or(Error::Schema)?);
        }
    }
    let unreflected: Vec<_> = page["unreflected"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| json!({"id":r["id"],"version":r["version"],"status":r["status"]}))
        .collect();
    let mut sources = page["sources"].clone();
    let mut source_kind =
        db.prepare_cached("SELECT json_extract(fact,'$.source.kind') FROM memories WHERE id=?1")?;
    for source in sources.as_array_mut().into_iter().flatten() {
        let kind: String =
            source_kind.query_row([source["id"].as_str().ok_or(Error::Schema)?], |r| r.get(0))?;
        source["kind"] = json!(kind);
    }
    let summary = page["markdown"]
        .as_str()
        .map(|s| s.chars().take(120).collect::<String>());
    Ok(
        json!({"type":"page","id":id,"version":page["version"],"state":page["state"],
        "content_state":page["content_state"],"editorial":page["editorial"],"review":page["review"],
        "title":page["title"],"summary":summary,"questions":page["questions"],
        "entities":entities,"relations":relations,"sources":sources,"unreflected":unreflected,
        "links":page["links"],"backlinks":page["backlinks"],"redirects":page["redirects"],
        "isolated":page["links"]==json!([]) && page["backlinks"]==json!([]) && page["redirects"]==json!([]),
        "pending_sources":page["pending_sources"],"invalidated":page["invalidated"]}),
    )
}

fn record_summary(db: &Connection, id: &str, now: &str, structure: bool) -> Result<Value, Error> {
    let mut stmt = db.prepare_cached(
        "SELECT id,topic,fact,valid_from,valid_until,recorded_at,recorded_by,
        version,withdrawn,previous_id FROM memories WHERE id=?1 AND NOT withdrawn",
    )?;
    let mut item = crate::store::read_records(db, stmt.query([id])?, now, false)?
        .pop()
        .ok_or(Error::Missing)?;
    item["type"] = json!("record");
    let mut relations=db.prepare_cached("SELECT r.id,r.version,r.basis,r.state FROM latest_relations r
        JOIN relation_sources s USING(id,version) WHERE s.memory_id=?1 AND NOT r.retracted ORDER BY r.id")?;
    item["relations"] = Value::Array(
        relations
            .query_map([id], |r| {
                Ok(json!({
                    "id":r.get::<_,String>(0)?,"version":r.get::<_,i64>(1)?,
                    "basis":r.get::<_,String>(2)?,"state":r.get::<_,String>(3)?
                }))
            })?
            .collect::<rusqlite::Result<_>>()?,
    );
    if structure {
        let (duplicates,pages):(String,String)=db.query_row(
            "SELECT (SELECT json_group_array(id ORDER BY id) FROM memories WHERE NOT withdrawn
             AND id<>?1 AND searchable=(SELECT searchable FROM memories WHERE id=?1)),
             (SELECT json_group_array(page_id ORDER BY page_id) FROM article_keys WHERE kind='lookup' AND target=?1)",
             [id], |r|Ok((r.get(0)?,r.get(1)?)))?;
        item["same_text"] = serde_json::from_str(&duplicates)?;
        item["pages"] = serde_json::from_str(&pages)?;
        let assigned = item["mentions"]
            .as_array()
            .is_some_and(|ms| ms.iter().any(|m| !m["entity_id"].is_null()));
        item["isolated"] = json!(
            !assigned
                && item["relations"] == json!([])
                && item["pages"] == json!([])
                && item["topic"].is_null()
        );
    }
    Ok(item)
}

fn entity_summary(db: &Connection, id: &str) -> Result<Value, Error> {
    let (name,version,count,same):(String,i64,i64,String)=db.query_row(
        "SELECT name,version,
         (SELECT count(DISTINCT c.memory_id) FROM current_mentions c JOIN entity_roots r ON c.entity_id=r.id
          JOIN memories m ON c.memory_id=m.id WHERE r.root=e.id AND NOT m.withdrawn),
         (SELECT json_group_array(id ORDER BY id) FROM entities WHERE normalized=e.normalized AND id<>e.id AND merged_into IS NULL)
         FROM entities e WHERE id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    Ok(
        json!({"type":"entity","id":id,"name":name,"version":version,"records":count,
        "same_name":serde_json::from_str::<Value>(&same)?}),
    )
}

// 前回の完了位置から、その時点で残っている項目を読む。位置は削除でずれる行番号にしない。
pub fn review(db: &mut Connection, mode: &str, finish: Option<&str>) -> Result<Value, Error> {
    let structure = match mode {
        "vocabulary" => return crate::vocabulary::review(db, finish),
        "structure" => true,
        "reflection" => false,
        _ => return Err(Error::Invalid),
    };
    let tx = db.transaction_with_behavior(if finish.is_some() {
        TransactionBehavior::Immediate
    } else {
        TransactionBehavior::Deferred
    })?;
    let (after, generation): (String, i64) = tx.query_row(
        "SELECT position,generation FROM review_progress WHERE mode=?1",
        [mode],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let now = crate::store::timestamp(chrono::Utc::now());
    let mut stmt = tx.prepare(
        "SELECT k,id FROM (
         SELECT 'm:'||CASE WHEN ?1 THEN '' ELSE recorded_at||':' END||id AS k,id FROM memories WHERE NOT withdrawn
         UNION ALL SELECT 'p:'||id,id FROM article_heads
         UNION ALL SELECT 'e:'||id,id FROM entities WHERE ?1 AND merged_into IS NULL
         ) WHERE k>?2 ORDER BY k LIMIT ?3")?;
    let mut keys: Vec<(String, String)> = stmt
        .query_map(params![structure, after, REVIEW_SIZE as i64 + 1], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    let more = keys.len() > REVIEW_SIZE;
    keys.truncate(REVIEW_SIZE);
    let mut items = Vec::new();
    for (key, id) in &keys {
        items.push(match key.as_bytes()[0] {
            b'p' => page_summary(&tx, id, &now)?,
            b'm' => record_summary(&tx, id, &now, structure)?,
            b'e' => entity_summary(&tx, id)?,
            _ => return Err(Error::Schema),
        });
    }
    let through = keys.last().map(|(k, _)| k.as_str()).unwrap_or(&after);
    let mut batch = json!({"mode":mode,"generation":generation,"after":after,"through":through,
        "more":more,"items":items});
    // 同じ範囲でも版・期限・被リンク・問いが変われば再照合する。周回を跨いだ再送も拒む。
    let token = format!("{:x}", Sha256::digest(serde_json::to_vec(&batch)?));
    if let Some(expected) = finish {
        if expected != token {
            return Err(Error::Conflict);
        }
        if keys.is_empty() && after.is_empty() {
            return Err(Error::Invalid);
        }
        tx.execute(
            "UPDATE review_progress SET position=?2,generation=generation+1 WHERE mode=?1",
            params![mode, if more { through } else { "" }],
        )?;
        tx.commit()?;
        Ok(json!({"mode":mode,"through":through,"complete":!more}))
    } else {
        if !keys.is_empty() || !after.is_empty() {
            batch["token"] = json!(token);
        }
        Ok(batch)
    }
}

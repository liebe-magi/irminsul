//! 変更の列挙と、エージェントが確認を終えた範囲の管理。
use crate::store::Error;
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};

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
    let mut stmt = tx.prepare(
        "SELECT c.seq, c.memory_id, c.version, nullif(m.topic,'')
         FROM dream_changes c JOIN memories m ON m.id=c.memory_id
         WHERE c.seq > ?1 ORDER BY c.seq LIMIT ?2",
    )?;
    let mut through = after;
    let mut rows = stmt.query(params![after, PAGE_SIZE])?;
    let mut changes = Vec::new();
    while let Some(row) = rows.next()? {
        through = row.get(0)?;
        changes.push(json!({"seq":through,"id":row.get::<_,String>(1)?,
            "version":row.get::<_,i64>(2)?,"topic":row.get::<_,Option<String>>(3)?}));
    }
    Ok(json!({"after":after,"through":through,"changes":changes}))
}

// 確認開始時に読んだ範囲だけを確定する。同時に別の整理が完了したら再取得する。
pub fn finish(db: &mut Connection, actor: &str, after: i64, through: i64) -> Result<Value, Error> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if cursor(&tx)? != after {
        return Err(Error::Conflict);
    }
    // 物理削除で seq に欠番が生じても 1 ページ分の実件数で検証する。
    let count: i64 = tx.query_row(
        "SELECT count(*) FROM dream_changes WHERE seq > ?1 AND seq <= ?2",
        params![after, through],
        |r| r.get(0),
    )?;
    if through <= after
        || count == 0
        || count > PAGE_SIZE
        || tx.execute(
            "INSERT INTO dream_runs(through_seq, actor) SELECT seq, ?2 FROM dream_changes WHERE seq=?1",
            params![through, actor],
        )? != 1
    {
        return Err(Error::Invalid);
    }
    tx.commit()?;
    Ok(json!({"last_dream":through}))
}

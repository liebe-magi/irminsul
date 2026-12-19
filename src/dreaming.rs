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
        "SELECT count(*), count(DISTINCT topic), count(*) FILTER (WHERE withdrawn) FROM memories",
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
    Ok(
        json!({"records":total,"topics":topics,"withdrawn":withdrawn,"last_dream":after,
        "pending_changes":pending,"pending_sources":pending_sources}),
    )
}

pub fn changes(db: &Connection) -> Result<Value, Error> {
    let tx = db.unchecked_transaction()?;
    let after = cursor(&tx)?;
    let mut stmt = tx.prepare(
        "SELECT c.seq, c.memory_id, c.version, m.topic
         FROM dream_changes c JOIN memories m ON m.id=c.memory_id
         WHERE c.seq > ?1 ORDER BY c.seq LIMIT ?2",
    )?;
    let mut through = after;
    let mut rows = stmt.query(params![after, PAGE_SIZE])?;
    let mut changes = Vec::new();
    while let Some(row) = rows.next()? {
        through = row.get(0)?;
        changes.push(json!({"seq":through,"id":row.get::<_,String>(1)?,
            "version":row.get::<_,i64>(2)?,"topic":row.get::<_,String>(3)?}));
    }
    Ok(json!({"after":after,"through":through,"changes":changes}))
}

// 確認開始時に読んだ範囲だけを確定する。同時に別の整理が完了したら再取得する。
pub fn finish(db: &mut Connection, actor: &str, after: i64, through: i64) -> Result<Value, Error> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if cursor(&tx)? != after {
        return Err(Error::Conflict);
    }
    if through <= after || through - after > PAGE_SIZE || tx.execute(
        "INSERT INTO dream_runs(through_seq, actor) SELECT seq, ?2 FROM dream_changes WHERE seq=?1",
        params![through, actor],
    )? != 1 {
        return Err(Error::Invalid);
    }
    tx.commit()?;
    Ok(json!({"last_dream":through}))
}

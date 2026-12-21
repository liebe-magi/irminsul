//! ローカルの原本と、SQLite に保存した引用時の版を照合する。
use crate::SetupError;
use irminsul::store::Error;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use rustix::fs::{Mode, OFlags, open, openat};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};
use uuid::Uuid;

fn local_file(dir: &Path, key: &str) -> Result<File, SetupError> {
    // 登録時も復元後の読み出し時も、途中のディレクトリを含めてリンクを辿らない。
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let mut fd = open(
        dir.join("sources"),
        flags | OFlags::DIRECTORY,
        Mode::empty(),
    )?;
    let mut parts = key.split('/').peekable();
    while let Some(part) = parts.next() {
        if matches!(part, "" | "." | "..") {
            return Err(Error::Invalid.into());
        }
        let mode = if parts.peek().is_some() {
            flags | OFlags::DIRECTORY
        } else {
            flags
        };
        fd = openat(&fd, part, mode, Mode::empty())?;
    }
    let file = File::from(fd);
    if !file.metadata()?.is_file() {
        return Err(Error::Invalid.into());
    }
    Ok(file)
}

fn digest(dir: &Path, key: &str) -> Result<String, SetupError> {
    let mut hash = Sha256::new();
    io::copy(&mut local_file(dir, key)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

pub fn register(
    db: &mut Connection,
    dir: &Path,
    key: &str,
    actor: &str,
) -> Result<Value, SetupError> {
    let current = |db: &Connection| {
        db.query_row(
            "SELECT id,version,sha256 FROM documents JOIN document_versions USING(id)
         WHERE storage='local' AND key=?1 ORDER BY version DESC LIMIT 1",
            [key],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
    };
    // 大きな原本の読み取り中は日常の MCP 書き込みを止めない。
    let before = current(db)?;
    let sha = digest(dir, key)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let observed = current(&tx)?;
    let (id, version, changed) = match observed {
        Some((id, v, previous)) if previous == sha => (id, v, false),
        _ if observed != before => return Err(Error::Conflict.into()),
        Some((id, v, _)) => (id, v + 1, true),
        None => {
            let id = Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO documents(id,storage,key) VALUES(?1,'local',?2)",
                params![id, key],
            )?;
            (id, 1, true)
        }
    };
    if changed {
        tx.execute(
            "INSERT INTO document_versions(id,version,sha256,registered_by) VALUES(?1,?2,?3,?4)",
            params![id, version, sha, actor],
        )?;
    }
    tx.commit()?;
    Ok(json!({"id":id,"version":version,"sha256":sha,"changed":changed}))
}

pub fn index(db: &Connection, dir: &Path, verify: bool) -> Result<Value, SetupError> {
    let mut stmt = db.prepare(
        "SELECT id,storage,key,version,sha256,reviewed_at FROM documents JOIN document_versions v USING(id)
         WHERE version=(SELECT max(version) FROM document_versions WHERE id=v.id) ORDER BY key")?;
    let mut rows = stmt.query([])?;
    let mut sources = Vec::new();
    while let Some(r) = rows.next()? {
        let key: String = r.get(2)?;
        let sha: String = r.get(4)?;
        let reviewed: Option<String> = r.get(5)?;
        sources.push(
            json!({"id":r.get::<_,String>(0)?,"storage":r.get::<_,String>(1)?,
            "key":key,"version":r.get::<_,i64>(3)?,"sha256":sha,
            "state":if reviewed.is_some() {"reviewed"} else {"pending"}}),
        );
    }
    if verify {
        for source in &mut sources {
            let key = source["key"].as_str().ok_or(Error::Invalid)?;
            source["file"] = json!(match digest(dir, key) {
                Ok(hash) if source["sha256"] == hash => "verified",
                Ok(_) => "changed",
                Err(_) => "unavailable",
            });
        }
    }
    Ok(json!({"sources":sources}))
}

pub fn inspect(db: &Connection, id: &str) -> Result<Value, SetupError> {
    let tx = db.unchecked_transaction()?;
    let (storage, key): (String, String) = tx
        .query_row("SELECT storage,key FROM documents WHERE id=?1", [id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?
        .ok_or(Error::Missing)?;
    let mut versions = tx.prepare(
        "SELECT version,sha256,registered_at,registered_by,reviewed_at,reviewed_by
         FROM document_versions WHERE id=?1 ORDER BY version DESC",
    )?;
    let versions = versions.query_map([id], |r| {
        Ok(json!({
            "version":r.get::<_,i64>(0)?, "sha256":r.get::<_,String>(1)?,
            "registered_at":r.get::<_,String>(2)?, "registered_by":r.get::<_,String>(3)?,
            "reviewed_at":r.get::<_,Option<String>>(4)?, "reviewed_by":r.get::<_,Option<String>>(5)?
        }))
    })?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut links = tx.prepare(
        "SELECT DISTINCT document_version,memory_id,nullif(topic,'') FROM document_links
         JOIN memories ON memories.id=memory_id WHERE document_id=?1 ORDER BY document_version,memory_id",
    )?;
    let links = links
        .query_map([id], |r| {
            Ok(json!({"document_version":r.get::<_,i64>(0)?,
            "memory_id":r.get::<_,String>(1)?,"topic":r.get::<_,Option<String>>(2)?}))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({"id":id,"storage":storage,"key":key,"versions":versions,"links":links}))
}

pub fn read(db: &Connection, dir: &Path, id: &str, version: i64) -> Result<Value, SetupError> {
    let (key, sha): (String, String) = db
        .query_row(
            "SELECT key,sha256 FROM documents JOIN document_versions USING(id)
         WHERE id=?1 AND version=?2 AND storage='local'",
            params![id, version],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(Error::Missing)?;
    if !matches!(
        key.to_ascii_lowercase().rsplit_once('.'),
        Some((_, "md" | "markdown"))
    ) {
        return Err("source-read requires Markdown".into());
    }
    // 照合後にパスを開き直すと、別の版の本文を返す恐れがある。
    let mut bytes = Vec::new();
    local_file(dir, &key)?.read_to_end(&mut bytes)?;
    if format!("{:x}", Sha256::digest(&bytes)) != sha {
        return Err("source_hash_mismatch".into());
    }
    let markdown = String::from_utf8(bytes)?;
    Ok(json!({"id":id,"version":version,"sha256":sha,"markdown":markdown}))
}

pub fn finish(
    db: &mut Connection,
    dir: &Path,
    id: &str,
    version: i64,
    actor: &str,
) -> Result<Value, SetupError> {
    let tx = verified_change(db, dir, id, version, None)?;
    tx.execute("UPDATE document_versions SET reviewed_by=?3, reviewed_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
        WHERE id=?1 AND version=?2 AND reviewed_at IS NULL",params![id,version,actor])?;
    tx.commit()?;
    Ok(json!({"id":id,"version":version,"state":"reviewed"}))
}

pub fn relocate(
    db: &mut Connection,
    dir: &Path,
    id: &str,
    version: i64,
    key: &str,
) -> Result<Value, SetupError> {
    let tx = verified_change(db, dir, id, version, Some(key))?;
    tx.execute("UPDATE documents SET key=?2 WHERE id=?1", params![id, key])?;
    tx.commit()?;
    Ok(json!({"id":id,"version":version,"key":key}))
}

fn verified_change<'a>(
    db: &'a mut Connection,
    dir: &Path,
    id: &str,
    version: i64,
    destination: Option<&str>,
) -> Result<rusqlite::Transaction<'a>, SetupError> {
    let before = latest(db, id, version)?;
    if digest(dir, destination.unwrap_or(&before.0))? != before.1 {
        return Err("source_hash_mismatch".into());
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if latest(&tx, id, version)? != before {
        return Err(Error::Conflict.into());
    }
    Ok(tx)
}

fn latest(db: &Connection, id: &str, version: i64) -> Result<(String, String), SetupError> {
    let (key, sha, current): (String, String, i64) = db
        .query_row(
            "SELECT key,sha256,version FROM documents JOIN document_versions USING(id)
         WHERE id=?1 AND storage='local' ORDER BY version DESC LIMIT 1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or(Error::Missing)?;
    if current != version {
        return Err(Error::Conflict.into());
    }
    Ok((key, sha))
}

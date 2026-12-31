use crate::model::*;
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid_input")]
    Invalid,
    #[error("depth_requires_unique_entity")]
    DepthRequiresEntity,
    #[error("wiki_requires_current_lookup")]
    WikiRequiresCurrent,
    #[error("wiki_review_required: {page} {memory}")]
    WikiReviewRequired { page: Uuid, memory: Uuid },
    #[error("invalid_wiki_heading: section {section}: {reason}")]
    WikiHeading { section: Uuid, reason: &'static str },
    #[error("unknown_entity_id: {0}")]
    UnknownEntity(Uuid),
    #[error("duplicate_entity_id: {0}")]
    DuplicateEntity(Uuid),
    #[error("not_found")]
    Missing,
    #[error("version_conflict")]
    Conflict,
    #[error("already_withdrawn")]
    AlreadyWithdrawn,
    #[error("not_withdrawn")]
    NotWithdrawn,
    #[error("has_successor")]
    HasSuccessor,
    #[error("request_id_reused")]
    Reused,
    #[error("duplicate_claim")]
    Duplicate,
    #[error("unknown_relation_kind: {0}")]
    UnknownKind(Value),
    #[error("unavailable_relation_kind: {0}")]
    UnavailableKind(Value),
    #[error("kind_name_conflict: {0}")]
    KindNameConflict(String),
    #[error("forgotten_claim")]
    Forgotten,
    #[error("missing_claim_salt")]
    MissingSalt,
    #[error("storage_error")]
    Storage(#[from] rusqlite::Error),
    #[error("invalid_data")]
    Data(#[from] serde_json::Error),
    #[error("unsupported_schema")]
    Schema,
}

pub(crate) type Result<T> = std::result::Result<T, Error>;
pub const SCHEMA: i64 = 12;
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// DB ヘッダを書き換えずに接続オプション（待機時間と外部キー制約）だけを設定する。
pub fn configure_connection(db: &Connection) -> Result<()> {
    db.busy_timeout(BUSY_TIMEOUT)?;
    db.execute_batch("PRAGMA foreign_keys = ON;")?;
    Ok(())
}

/// 書き込み可能かつスキーマ適合が確定した DB に対して WAL モードを有効化し、結果を確認する。
pub fn enable_wal(db: &Connection) -> Result<()> {
    let mode: String = db.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") && !mode.eq_ignore_ascii_case("memory") {
        return Err(Error::Storage(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
            Some(format!("failed to enable WAL mode: {mode}")),
        )));
    }
    Ok(())
}

pub fn migrate(db: &mut Connection) -> Result<()> {
    configure_connection(db)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = tx.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))?;
    if !(0..=SCHEMA).contains(&version) {
        return Err(Error::Schema);
    }
    if version == 0 {
        let objects: i64 =
            tx.query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))?;
        if objects != 0 {
            return Err(Error::Schema);
        }
    }
    if version < 1 {
        tx.execute_batch(include_str!("schema.sql"))?;
    }
    if version < 2 {
        tx.execute_batch(include_str!("dreaming.sql"))?;
    }
    if version < 3 {
        tx.execute_batch(include_str!("wiki.sql"))?;
    }
    if version < 4 {
        tx.execute_batch(include_str!("sources.sql"))?;
    }
    if version < 5 {
        tx.execute_batch(include_str!("forget.sql"))?;
    } else {
        // 中間開発版の v5 DB に forget_meta が欠落している場合も冪等に修復する。
        ensure_forget_meta_in_tx(&tx)?;
    }
    if version < 6 {
        tx.execute_batch(include_str!("entities.sql"))?;
    }
    if version < 7 {
        tx.execute_batch(include_str!("relations.sql"))?;
    }
    if version < 8 {
        crate::articles::migrate(&tx)?;
    }
    if version < 9 {
        tx.execute_batch(
            "CREATE TABLE review_progress(
            mode TEXT PRIMARY KEY CHECK(mode IN ('structure','reflection')),
            position TEXT NOT NULL DEFAULT '', generation INTEGER NOT NULL DEFAULT 0
        ) STRICT;
        INSERT INTO review_progress(mode) VALUES('structure'),('reflection');
        CREATE INDEX memory_duplicates ON memories(searchable) WHERE NOT withdrawn;
        PRAGMA user_version = 9;",
        )?;
    }
    if version < 10 {
        tx.execute_batch(include_str!("dreaming_sequence.sql"))?;
    }
    if version < 11 {
        tx.execute_batch(include_str!("kind_tables.sql"))?;
        tx.execute_batch(include_str!("vocabulary.sql"))?;
    }
    if version < 12 {
        tx.execute_batch(include_str!("articles/editorial.sql"))?;
    }
    tx.commit()?;
    enable_wal(db)?;
    Ok(())
}

pub fn ensure_forget_meta(db: &Connection) -> Result<()> {
    ensure_forget_meta_in_tx(db)
}

fn ensure_forget_meta_in_tx(tx: &Connection) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS forget_meta (
            key TEXT PRIMARY KEY NOT NULL,
            value BLOB NOT NULL
        ) STRICT;",
    )?;
    Ok(())
}

pub(crate) fn timestamp(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Nanos, true)
}

pub fn normalize(s: &str) -> String {
    s.trim().nfkc().collect::<String>().to_lowercase()
}

pub(crate) fn check(s: &str) -> Result<()> {
    if s.trim().is_empty() || s.contains('\0') {
        return Err(Error::Invalid);
    }
    Ok(())
}

// 再送判定と変更を一緒に確定する。応答控えに本文を複製しない。
fn write(
    db: &mut Connection,
    actor: &str,
    request_id: Uuid,
    input: &impl Serialize,
    apply: impl FnOnce(&Connection) -> Result<Value>,
) -> Result<Value> {
    let digest = Sha256::digest(serde_json::to_vec(input)?);
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let key = request_id.to_string();
    let receipt = tx
        .query_row(
            "SELECT digest, response FROM receipts WHERE actor=?1 AND request_id=?2",
            params![actor, key],
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    if let Some((previous, response)) = receipt {
        if previous != digest[..] {
            return Err(Error::Reused);
        }
        return Ok(serde_json::from_str(&response)?);
    }
    let response = apply(&tx)?;
    tx.execute(
        "INSERT INTO receipts VALUES (?1,?2,?3,?4)",
        params![actor, key, &digest[..], response.to_string()],
    )?;
    tx.commit()?;
    Ok(response)
}

fn validate_source(db: &Connection, source: &Source) -> Result<()> {
    check(&source.reference)?;
    if let Some(doc) = &source.document {
        let current: Option<i64> = db.query_row(
            "SELECT max(version) FROM document_versions WHERE id=?1",
            [doc.id.to_string()],
            |row| row.get(0),
        )?;
        if current.ok_or(Error::Missing)? != doc.version {
            return Err(Error::Conflict);
        }
    }
    Ok(())
}

struct Entry<'a> {
    topic: &'a str,
    fact: &'a Fact,
    start: Option<String>,
    end: Option<String>,
    previous: Option<&'a str>,
    chain: Option<&'a str>,
}

impl Entry<'_> {
    fn insert(&self, db: &Connection, actor: &str, now: &str) -> Result<Value> {
        check(&self.fact.text)?;
        let id = Uuid::new_v4().to_string();
        db.execute(
            "INSERT INTO memories(id, topic, fact, searchable, valid_from, valid_until,
             recorded_at, recorded_by, previous_id, chain_id)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                id,
                self.topic,
                serde_json::to_string(self.fact)?,
                normalize(&self.fact.text),
                self.start,
                self.end,
                now,
                actor,
                self.previous,
                self.chain.unwrap_or(&id)
            ],
        )?;
        let occurred_nanos = self.fact.occurred_at.map(timestamp);
        let kind = temporal_kind(self.start.as_deref(), occurred_nanos.is_some());
        let state = status(
            false,
            self.end.as_deref(),
            self.start.as_deref(),
            occurred_nanos.as_deref(),
            now,
        );
        Ok(json!({"id": id, "version": 1, "status": state, "temporal_kind": kind}))
    }
}

fn temporal_kind(start: Option<&str>, has_occurred_at: bool) -> &'static str {
    if start.is_some() {
        "interval"
    } else if has_occurred_at {
        "occurrence"
    } else {
        "unspecified"
    }
}

fn fact_occurred_at_nanos(fact: &Value) -> Option<String> {
    fact["occurred_at"]
        .as_str()
        .and_then(|s| s.parse::<DateTime<Utc>>().ok())
        .map(timestamp)
}

fn status(
    withdrawn: bool,
    end: Option<&str>,
    start: Option<&str>,
    occurred_nanos: Option<&str>,
    now: &str,
) -> &'static str {
    if withdrawn {
        "withdrawn"
    } else if end.is_some_and(|t| t <= now) {
        "ended"
    } else if start.is_some_and(|t| t > now) {
        "scheduled"
    } else if start.is_none() {
        match occurred_nanos {
            Some(at) if at > now => "scheduled",
            Some(_) => "occurred",
            None => "current",
        }
    } else {
        "current"
    }
}

fn load_claim_salt(tx: &Connection) -> Result<Option<Vec<u8>>> {
    let exists = tx
        .prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='forget_meta'")?
        .exists([])?;
    if !exists {
        return Ok(None);
    }
    let salt = tx
        .query_row(
            "SELECT CASE WHEN typeof(value)='blob' AND length(value)=32 THEN value END
             FROM forget_meta WHERE key='claim_salt'",
            [],
            |r| r.get::<_, Option<Vec<u8>>>(0),
        )
        .optional()?;
    match salt {
        Some(None) => Err(Error::MissingSalt),
        row => Ok(row.flatten()),
    }
}

fn ensure_claim_salt(tx: &Connection) -> Result<Vec<u8>> {
    ensure_forget_meta_in_tx(tx)?;
    if let Some(salt) = load_claim_salt(tx)? {
        return Ok(salt);
    }
    let mut salt = Vec::with_capacity(32);
    salt.extend_from_slice(Uuid::new_v4().as_bytes());
    salt.extend_from_slice(Uuid::new_v4().as_bytes());
    tx.execute(
        "INSERT INTO forget_meta(key, value) VALUES ('claim_salt', ?1)",
        [&salt],
    )?;
    Ok(salt)
}

fn wiki_claim_hash(salt: &[u8], topic: &str, searchable: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(b"\0wiki\0");
    hasher.update(topic.as_bytes());
    hasher.update(b"\0");
    hasher.update(searchable.as_bytes());
    format!("{:x}", hasher.finalize())
}

pub(crate) fn wiki_markdown_hash(salt: &[u8], topic: &str, normalized_markdown: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(b"\0wiki_md\0");
    hasher.update(topic.as_bytes());
    hasher.update(b"\0");
    hasher.update(normalized_markdown.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// forgotten_claims に既存行があるのにソルトが無い場合は fail-closed で拒否する。
pub fn require_salt_if_forgotten(tx: &Connection) -> Result<Option<Vec<u8>>> {
    if let Some(salt) = load_claim_salt(tx)? {
        return Ok(Some(salt));
    }
    let has_claims = tx
        .prepare("SELECT 1 FROM forgotten_claims LIMIT 1")?
        .exists([])?;
    if has_claims {
        return Err(Error::MissingSalt);
    }
    Ok(None)
}

pub(crate) fn check_wiki_not_forgotten(
    tx: &Connection,
    topic: &str,
    markdown: &str,
    searchable: &str,
) -> Result<()> {
    let schema_version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if schema_version < 5 {
        return Ok(());
    }
    let Some(salt) = require_salt_if_forgotten(tx)? else {
        return Ok(());
    };
    let full_hash = wiki_claim_hash(&salt, topic, searchable);
    let md_hash = wiki_markdown_hash(&salt, topic, &normalize(markdown));
    if tx
        .prepare("SELECT 1 FROM forgotten_claims WHERE claim_hash=?1 OR claim_hash=?2")?
        .exists(params![full_hash, md_hash])?
    {
        return Err(Error::Forgotten);
    }
    Ok(())
}

fn claim_hash(
    salt: &[u8],
    topic: &str,
    searchable: &str,
    valid_from: Option<&str>,
    occurred_at: Option<&str>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(b"\0claim\0");
    hasher.update(topic.as_bytes());
    hasher.update(b"\0");
    hasher.update(searchable.as_bytes());
    hasher.update(b"\0");
    if let Some(start) = valid_from {
        hasher.update(b"start:");
        hasher.update(start.as_bytes());
    }
    hasher.update(b"\0");
    if let Some(at) = occurred_at {
        hasher.update(b"at:");
        hasher.update(at.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

fn document_claim_hash(
    salt: &[u8],
    doc_id: &str,
    topic: &str,
    searchable: &str,
    reference: &str,
    valid_from: Option<&str>,
    occurred_at: Option<&str>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(b"\0doc\0");
    hasher.update(doc_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(topic.as_bytes());
    hasher.update(b"\0");
    hasher.update(searchable.as_bytes());
    hasher.update(b"\0");
    hasher.update(reference.as_bytes());
    hasher.update(b"\0");
    if let Some(start) = valid_from {
        hasher.update(b"start:");
        hasher.update(start.as_bytes());
    }
    hasher.update(b"\0");
    if let Some(at) = occurred_at {
        hasher.update(b"at:");
        hasher.update(at.as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

fn check_not_forgotten(
    tx: &Connection,
    topic: &str,
    fact: &Fact,
    valid_from: Option<&str>,
) -> Result<()> {
    let schema_version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if schema_version < 5 {
        return Ok(());
    }
    let Some(salt) = require_salt_if_forgotten(tx)? else {
        return Ok(());
    };
    let searchable = normalize(&fact.text);
    let occurred_at = fact.occurred_at.map(fact_time);
    let base_hash = claim_hash(
        &salt,
        topic,
        &searchable,
        valid_from,
        occurred_at.as_deref(),
    );
    // 分類を付け外ししただけの再投入も防ぐ。異なる既存トピック同士は区別する。
    let alternate = claim_hash(
        &salt,
        if topic.is_empty() { "\0classified" } else { "" },
        &searchable,
        valid_from,
        occurred_at.as_deref(),
    );
    let doc_hash = fact.source.document.as_ref().map(|doc| {
        document_claim_hash(
            &salt,
            &doc.id.to_string(),
            topic,
            &searchable,
            &fact.source.reference,
            valid_from,
            occurred_at.as_deref(),
        )
    });
    if tx
        .prepare("SELECT 1 FROM forgotten_claims WHERE claim_hash IN (?1,?2,?3)")?
        .exists(params![base_hash, doc_hash, alternate])?
    {
        return Err(Error::Forgotten);
    }
    Ok(())
}

pub fn record(db: &mut Connection, actor: &str, req: Record) -> Result<Value> {
    write(db, actor, req.request_id, &req, |tx| {
        let topic = req.topic.as_deref().map(normalize).unwrap_or_default();
        if req.topic.is_some() || !req.aliases.is_empty() {
            check(&topic)?;
        }
        validate_source(tx, &req.fact.source)?;
        let searchable = normalize(&req.fact.text);
        let valid_from = req.valid_from.map(timestamp);
        let occurred_at = req.fact.occurred_at.map(fact_time);
        check_not_forgotten(tx, &topic, &req.fact, valid_from.as_deref())?;
        // 別の実行で同じ主張を再抽出しても、撤回済みの記憶まで復活させない。
        if let Some(doc) = &req.fact.source.document
            && tx
                .prepare(
                    "SELECT 1 FROM memories WHERE topic=?1 AND searchable=?2
                 AND json_extract(fact,'$.source.document.id')=?3
                 AND json_extract(fact,'$.source.reference')=?4 AND valid_from IS ?5
                 AND (?5 IS NOT NULL OR json_extract(fact,'$.occurred_at') IS ?6)",
                )?
                .exists(params![
                    topic,
                    searchable,
                    doc.id.to_string(),
                    req.fact.source.reference,
                    valid_from,
                    occurred_at
                ])?
        {
            return Err(Error::Duplicate);
        }
        if Uuid::parse_str(&topic).is_ok() {
            return Err(Error::Invalid);
        }
        let mut ambiguous = Vec::new();
        for alias in &req.aliases {
            let alias = normalize(alias);
            check(&alias)?;
            if Uuid::parse_str(&alias).is_ok() {
                return Err(Error::Invalid);
            }
            tx.execute(
                "INSERT OR IGNORE INTO aliases VALUES (?1,?2)",
                params![alias, topic],
            )?;
            if tx
                .prepare("SELECT 1 FROM aliases WHERE alias=?1 AND topic<>?2")?
                .exists(params![alias, topic])?
                && !ambiguous.contains(&alias)
            {
                ambiguous.push(alias);
            }
        }
        let mut response = Entry {
            topic: &topic,
            fact: &req.fact,
            start: req.valid_from.map(timestamp),
            end: None,
            previous: None,
            chain: None,
        }
        .insert(tx, actor, &timestamp(Utc::now()))?;
        crate::entities::attach(
            tx,
            actor,
            response["id"].as_str().unwrap(),
            &req.mentions,
            &req.entity_ids,
        )?;
        if !ambiguous.is_empty() {
            response["ambiguous_aliases"] = json!(ambiguous);
        }
        Ok(response)
    })
}

pub fn rename_topic(db: &mut Connection, old: &str, new: &str) -> Result<Value> {
    let old = normalize(old);
    let new = normalize(new);
    check(&old)?;
    check(&new)?;
    if old == new || Uuid::parse_str(&new).is_ok() {
        return Err(Error::Invalid);
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !tx
        .prepare("SELECT 1 FROM memories WHERE topic=?1")?
        .exists([&old])?
    {
        return Err(Error::Missing);
    }
    if tx
        .prepare("SELECT 1 FROM memories WHERE topic=?1")?
        .exists([&new])?
        || tx
            .prepare("SELECT 1 FROM wiki_pages WHERE topic=?1")?
            .exists([&new])?
        || tx
            .prepare("SELECT 1 FROM aliases WHERE alias=?1 AND topic<>?2")?
            .exists(params![new, old])?
    {
        return Err(Error::Conflict);
    }
    let records = tx.execute(
        "UPDATE memories SET topic=?2 WHERE topic=?1",
        params![old, new],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO aliases(alias, topic)
         SELECT alias, ?2 FROM aliases WHERE topic=?1 AND alias<>?2",
        params![old, new],
    )?;
    tx.execute("DELETE FROM aliases WHERE topic=?1", [&old])?;
    // 旧スラッグを別名に残し、外部の索引（P.A.I.M.O.N 等）からの既存参照を保つ。
    tx.execute(
        "INSERT OR IGNORE INTO aliases(alias, topic) VALUES (?1, ?2)",
        params![old, new],
    )?;
    let alias_kept = tx
        .prepare("SELECT 1 FROM aliases WHERE alias=?1 AND topic=?2")?
        .exists(params![old, new])?;
    let ambiguous_aliases: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT a.alias FROM aliases a
             WHERE a.topic=?1
               AND EXISTS (SELECT 1 FROM aliases b WHERE b.alias=a.alias AND b.topic<>?1)
             ORDER BY a.alias",
        )?;
        stmt.query_map([&new], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let wiki: Option<(String, String, String, String, String)> = tx
        .query_row(
            "SELECT markdown, questions, searchable, published_at, published_by
             FROM wiki_pages WHERE topic=?1",
            [&old],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let renamed = tx.execute(
        "UPDATE article_heads SET topic=?1 WHERE topic=?2",
        params![new, old],
    )?;
    let wiki_moved =
        if let Some((markdown, questions, searchable, published_at, published_by)) = wiki {
            let sources = {
                let mut stmt =
                    tx.prepare("SELECT memory_id, version FROM wiki_sources WHERE topic=?1")?;
                stmt.query_map([&old], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
            };
            tx.execute(
            "INSERT INTO wiki_pages(topic,markdown,questions,searchable,published_at,published_by)
             VALUES (?1,?2,?3,?4,?5,?6)",
            params![new, markdown, questions, searchable, published_at, published_by],
        )?;
            for (memory_id, version) in sources {
                tx.execute(
                    "INSERT INTO wiki_sources(topic,memory_id,version) VALUES (?1,?2,?3)",
                    params![new, memory_id, version],
                )?;
            }
            tx.execute("DELETE FROM wiki_pages WHERE topic=?1", [&old])?;
            true
        } else {
            false
        };
    tx.commit()?;
    let mut result = json!({
        "old_topic": old,
        "new_topic": new,
        "records": records,
        "wiki_moved": wiki_moved || renamed>0,
        "alias_kept": if alias_kept { Value::String(old) } else { Value::Null }
    });
    if !ambiguous_aliases.is_empty() {
        result["ambiguous_aliases"] = json!(ambiguous_aliases);
    }
    Ok(result)
}

pub fn remove_alias(db: &mut Connection, alias: &str, topic: &str) -> Result<Value> {
    let alias = normalize(alias);
    let topic = normalize(topic);
    check(&alias)?;
    check(&topic)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let removed = tx.execute(
        "DELETE FROM aliases WHERE alias=?1 AND topic=?2",
        params![alias, topic],
    )?;
    tx.commit()?;
    Ok(json!({"alias": alias, "topic": topic, "removed": removed}))
}

const FORGET_NOT_DELETED: &[&str] = &[
    "sources/ 配下の原本ファイル",
    "共有資料の登録メタデータ（DB 内の documents / document_versions と sha256）",
    "作成済みのバックアップファイル（backups/ および外部保存先）",
    "wiki/・dreaming/ 配下のローカル作業ファイル",
    "引用や本文の完全一致で追跡できない Wiki の部分転記・言い換え",
    "P.A.I.M.O.N プロファイル内の索引・作業メモ・生成物、クライアントの標準メモリ・会話履歴",
];

pub(crate) fn matches_wiki_text(
    texts: &std::collections::BTreeSet<String>,
    markdown: &str,
) -> bool {
    texts.contains(&normalize(markdown))
        || markdown
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("# "))
            .is_some_and(|heading| texts.contains(&normalize(heading)))
}

pub fn forget(
    db: &mut Connection,
    actor: &str,
    id: Uuid,
    chain: bool,
    dry_run: bool,
    reason: Option<&str>,
) -> Result<Value> {
    forget_impl(db, actor, id, chain, dry_run, reason, false)
}

pub fn forget_audit_preview(db: &mut Connection, id: Uuid, chain: bool) -> Result<Value> {
    forget_impl(db, "", id, chain, true, None, true)
}

fn forget_impl(
    db: &mut Connection,
    actor: &str,
    id: Uuid,
    chain: bool,
    dry_run: bool,
    reason: Option<&str>,
    audit_terms: bool,
) -> Result<Value> {
    if !dry_run {
        check(reason.unwrap_or(""))?;
    }
    let now = timestamp(Utc::now());
    let id_str = id.to_string();
    let tx = if dry_run {
        db.transaction_with_behavior(TransactionBehavior::Deferred)?
    } else {
        db.transaction_with_behavior(TransactionBehavior::Immediate)?
    };
    let target_chain: String = tx
        .query_row(
            "SELECT chain_id FROM memories WHERE id=?1",
            [&id_str],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Missing)?;

    #[allow(clippy::type_complexity)]
    let targets: Vec<(
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        String,
    )> = if chain {
        let mut stmt = tx.prepare(
            "SELECT id, topic, searchable, fact, valid_from, previous_id, chain_id
             FROM memories WHERE chain_id=?1 ORDER BY recorded_at, rowid",
        )?;
        stmt.query_map([&target_chain], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        vec![tx.query_row(
            "SELECT id, topic, searchable, fact, valid_from, previous_id, chain_id
             FROM memories WHERE id=?1",
            [&id_str],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            },
        )?]
    };

    // プレビューも実行時と同じ忘却の前提条件を検査する。
    let prior_salt = require_salt_if_forgotten(&tx)?;
    let texts: std::collections::BTreeSet<String> = targets.iter().map(|t| t.2.clone()).collect();
    let target_ids: Vec<String> = targets.iter().map(|t| t.0.clone()).collect();
    let target_ids_json = serde_json::to_string(&target_ids)?;
    let removed_relations = crate::relations::forget_targets(&tx, &target_ids_json)?;
    let removed_entities = crate::entities::forget_targets(&tx, &target_ids_json)?;
    let target_topics: std::collections::HashSet<String> =
        targets.iter().map(|t| t.1.clone()).collect();
    let chain_total: i64 = tx.query_row(
        "SELECT count(*) FROM memories WHERE chain_id=?1",
        [&target_chain],
        |r| r.get(0),
    )?;
    let remaining_chain_records = chain_total - (target_ids.len() as i64);

    // 1. 削除対象を引用する登録版 Wiki を列挙する。
    let mut unpublished_wiki = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT DISTINCT topic FROM wiki_sources
             WHERE memory_id IN (SELECT value FROM json_each(?1)) ORDER BY topic",
        )?;
        for topic in stmt.query_map([&target_ids_json], |r| r.get::<_, String>(0))? {
            unpublished_wiki.push(topic?);
        }
    }

    // 旧形式の Wiki も本文または確認事項の完全一致を拾う。
    {
        let mut stmt =
            tx.prepare("SELECT topic,markdown,questions FROM wiki_pages ORDER BY topic")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let topic: String = row.get(0)?;
            let markdown: String = row.get(1)?;
            let questions: Vec<String> = serde_json::from_str(&row.get::<_, String>(2)?)?;
            if matches_wiki_text(&texts, &markdown)
                || questions.iter().any(|q| texts.contains(&normalize(q)))
            {
                unpublished_wiki.push(topic);
            }
        }
        unpublished_wiki.sort_unstable();
        unpublished_wiki.dedup();
    }
    // 影響を受ける dream_runs を列挙する。
    let affected_runs: Vec<(i64, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT through_seq, actor, completed_at FROM dream_runs
             WHERE through_seq IN (
                 SELECT seq FROM dream_changes
                 WHERE memory_id IN (SELECT value FROM json_each(?1))
             ) ORDER BY through_seq",
        )?;
        stmt.query_map([&target_ids_json], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };

    if dry_run {
        let affected = crate::articles::forget(&tx, &target_ids, &removed_relations, &texts, None)?;
        let affected_seqs: Vec<i64> = affected_runs.iter().map(|(seq, _, _)| *seq).collect();
        let mut preview = json!({
            "dry_run": true,
            "irreversible": true,
            "warning": "物理削除は不可逆で復旧できません。実行前に irminsul backup でバックアップを取得し、--reason には忘却対象の本文や固有名詞を書かないでください。",
            "target_ids": target_ids,
            "removed_entities": removed_entities,
            "removed_relations": removed_relations,
            "affected_wiki": affected,
            "remaining_chain_records": remaining_chain_records,
            "unpublished_wiki_topics": unpublished_wiki,
            "affected_dream_runs": affected_seqs,
            "not_deleted": FORGET_NOT_DELETED
        });
        if audit_terms {
            // 本文を複製せず、忘却前に関連参照と表記を同じスナップショットから集める。
            let mut stmt = tx.prepare(
                "WITH target(id) AS (SELECT value FROM json_each(?1)),
                 topics(topic) AS (SELECT topic FROM memories WHERE id IN target AND topic<>''),
                 linked(id) AS (
                    SELECT DISTINCT a.entity_id FROM assignments a JOIN mentions m ON m.id=a.mention_id
                    WHERE m.memory_id IN target AND a.entity_id IS NOT NULL
                 ),
                 entities_used(id) AS (
                    SELECT id FROM entity_roots
                    WHERE root IN (SELECT root FROM entity_roots WHERE id IN linked)
                 )
                 SELECT id FROM target
                 UNION SELECT topic FROM topics
                 UNION SELECT alias FROM aliases WHERE topic IN topics
                 UNION SELECT id FROM entities_used
                 UNION SELECT name FROM entities WHERE id IN entities_used
                 UNION SELECT alias FROM entity_aliases WHERE entity_id IN entities_used
                 UNION SELECT id FROM mentions WHERE memory_id IN target
                 UNION SELECT label FROM mentions WHERE memory_id IN target AND label IS NOT NULL"
            )?;
            let mut terms = stmt
                .query_map([target_ids_json], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<std::collections::BTreeSet<_>>>()?;
            terms.extend(removed_relations);
            terms.extend(unpublished_wiki);
            for page in affected.as_array().into_iter().flatten() {
                terms.extend(page["id"].as_str().map(str::to_owned));
                terms.extend(
                    page["sections"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned),
                );
            }
            terms.retain(|term| !term.trim().is_empty() && !term.contains(['\0', '\r', '\n']));
            preview["audit_terms"] = json!(terms);
        }
        return Ok(preview);
    }

    let reason = reason.expect("validated non-empty reason");
    // 既存の忘却ハッシュがあるのにソルトが欠損している場合は、新規ソルトを無言発行せず fail-closed で停止する。
    let salt = match prior_salt {
        Some(existing) => existing,
        None => ensure_claim_salt(&tx)?,
    };
    let affected = crate::articles::forget(
        &tx,
        &target_ids,
        &removed_relations,
        &texts,
        Some((&salt, &now, actor)),
    )?;
    // 生存レコードの引用が混ざる Wiki も本文混入防止のためページごと取り下げ、
    // 全体および markdown 単体のハッシュを forgotten_claims へ残す（ON DELETE CASCADE で wiki_sources も除去）。
    for topic in &unpublished_wiki {
        if let Some((markdown, searchable)) = tx
            .query_row(
                "SELECT markdown, searchable FROM wiki_pages WHERE topic=?1",
                [topic],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
        {
            let full_hash = wiki_claim_hash(&salt, topic, &searchable);
            let md_hash = wiki_markdown_hash(&salt, topic, &normalize(&markdown));
            tx.execute(
                "INSERT OR IGNORE INTO forgotten_claims(claim_hash, forgotten_at) VALUES (?1,?2)",
                params![full_hash, now],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO forgotten_claims(claim_hash, forgotten_at) VALUES (?1,?2)",
                params![md_hash, now],
            )?;
        }
        tx.execute("DELETE FROM wiki_pages WHERE topic=?1", [topic])?;
    }

    // 2. DB 固有ソルト付きの一方向ハッシュと監査控えを保存する（本文・トピック名は複製しない）。
    for (mem_id, topic, searchable, fact_json, valid_from, _, chain_id) in &targets {
        tx.execute(
            "INSERT OR REPLACE INTO forgotten_records(memory_id, chain_id, forgotten_at, forgotten_by, reason)
             VALUES (?1,?2,?3,?4,?5)",
            params![mem_id, chain_id, now, actor, reason],
        )?;
        let fact: Value = serde_json::from_str(fact_json)?;
        let occurred = fact["occurred_at"]
            .as_str()
            .and_then(|s| s.parse::<DateTime<Utc>>().ok())
            .map(fact_time);
        // 時刻訂正前のリクエストも忘却後に再投入できないようにする。
        let mut history = tx.prepare_cached(
            "SELECT json_extract(value,'$.before') FROM memories,json_each(revisions)
             WHERE memories.id=?1 AND json_extract(value,'$.kind')='retime'
                 AND json_extract(value,'$.field')='valid_from'",
        )?;
        let mut starts = history
            .query_map([mem_id], |r| r.get::<_, Option<String>>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        starts.push(valid_from.clone());
        let mut save_hash = tx.prepare_cached(
            "INSERT OR IGNORE INTO forgotten_claims(claim_hash, forgotten_at) VALUES (?1,?2)",
        )?;
        for valid_from in starts {
            let base_hash = claim_hash(
                &salt,
                topic,
                searchable,
                valid_from.as_deref(),
                occurred.as_deref(),
            );
            save_hash.execute(params![base_hash, now])?;
            if !topic.is_empty() {
                let classified = claim_hash(
                    &salt,
                    "\0classified",
                    searchable,
                    valid_from.as_deref(),
                    occurred.as_deref(),
                );
                save_hash.execute(params![classified, now])?;
            }
            if let Some(doc_id) = fact["source"]["document"]["id"].as_str() {
                let reference = fact["source"]["reference"].as_str().unwrap_or("");
                let doc_hash = document_claim_hash(
                    &salt,
                    doc_id,
                    topic,
                    searchable,
                    reference,
                    valid_from.as_deref(),
                    occurred.as_deref(),
                );
                save_hash.execute(params![doc_hash, now])?;
            }
        }
    }

    // 3. dream_runs の外部キー参照を壊さずに dream_changes から対象行を除去する。
    let mut adjusted_dream_runs = Vec::new();
    for (seq, run_actor, completed_at) in affected_runs {
        tx.execute("DELETE FROM dream_runs WHERE through_seq=?1", [seq])?;
        let fallback: Option<i64> = tx.query_row(
            "SELECT max(seq) FROM dream_changes
             WHERE seq < ?1 AND memory_id NOT IN (SELECT value FROM json_each(?2))",
            params![seq, target_ids_json],
            |r| r.get(0),
        )?;
        if let Some(fallback_seq) = fallback {
            tx.execute(
                "INSERT OR IGNORE INTO dream_runs(through_seq, actor, completed_at)
                 VALUES (?1,?2,?3)",
                params![fallback_seq, run_actor, completed_at],
            )?;
        }
        adjusted_dream_runs.push(json!({"removed_seq": seq, "fallback_seq": fallback}));
    }
    tx.execute(
        "DELETE FROM dream_changes WHERE memory_id IN (SELECT value FROM json_each(?1))",
        [&target_ids_json],
    )?;

    // 4. 自己参照 previous_id を安全に外してから memories（およびトリガー経由で fulltext）を削除する。
    for (mem_id, _, _, _, _, parent_id, _) in &targets {
        let next_parent = parent_id
            .as_deref()
            .filter(|p| !target_ids.iter().any(|t| t == p));
        tx.execute(
            "UPDATE memories SET previous_id=?1 WHERE previous_id=?2",
            params![next_parent, mem_id],
        )?;
    }
    tx.execute(
        "UPDATE memories SET previous_id=NULL WHERE id IN (SELECT value FROM json_each(?1))",
        [&target_ids_json],
    )?;
    for id in &removed_relations {
        tx.execute("DELETE FROM relation_versions WHERE id=?1", [id])?;
    }
    tx.execute(
        "DELETE FROM memories WHERE id IN (SELECT value FROM json_each(?1))",
        [&target_ids_json],
    )?;

    for id in &removed_entities {
        tx.execute("DELETE FROM entities WHERE id=?1", [id])?;
    }

    // 再開位置にも削除対象の ID が残らないよう、点検を新しい周回に切り替える。
    tx.execute(
        "UPDATE review_progress SET position='',generation=generation+1",
        [],
    )?;

    // 5. 対象記録に関わる receipts と、残存記録が 0 件になったトピックの別名を掃除する。
    let removed_receipts = tx.execute(
        "DELETE FROM receipts
         WHERE json_extract(response,'$.id') IN (SELECT value FROM json_each(?1))
            OR json_extract(response,'$.previous.id') IN (SELECT value FROM json_each(?1))
            OR json_extract(response,'$.old.id') IN (SELECT value FROM json_each(?1))
            OR json_extract(response,'$.new.id') IN (SELECT value FROM json_each(?1))",
        [&target_ids_json],
    )?;
    let mut removed_aliases = 0;
    for topic in &target_topics {
        removed_aliases += tx.execute(
            "DELETE FROM aliases WHERE topic=?1
             AND NOT EXISTS (SELECT 1 FROM memories WHERE topic=?1)",
            [topic],
        )?;
    }

    tx.commit()?;

    // コミット済みの削除を偽の失敗にしないよう、自由領域・WAL の物理回収は成否を構造化して返す。
    let mut warnings = Vec::new();
    let mut compacted = true;
    match db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
        ))
    }) {
        Ok((0, _, _)) => {}
        Ok((busy, _, _)) => {
            compacted = false;
            warnings.push(format!(
                "wal_checkpoint remained busy ({busy}); close other MCP/CLI connections and run VACUUM to purge WAL pages"
            ));
        }
        Err(err) => {
            compacted = false;
            warnings.push(format!("wal_checkpoint failed after commit: {err}"));
        }
    }
    if compacted && let Err(err) = db.execute_batch("VACUUM;") {
        compacted = false;
        warnings.push(format!(
            "VACUUM failed after commit ({err}); close other connections and run VACUUM to purge unallocated pages"
        ));
    }

    let mut out = json!({
        "irreversible": true,
        "forgotten_ids": target_ids,
        "removed_entities": removed_entities,
        "removed_relations": removed_relations,
            "affected_wiki": affected,
        "remaining_chain_records": remaining_chain_records,
        "unpublished_wiki_topics": unpublished_wiki,
        "adjusted_dream_runs": adjusted_dream_runs,
        "removed_receipts": removed_receipts,
        "removed_aliases": removed_aliases,
        "compacted": compacted,
        "not_deleted": FORGET_NOT_DELETED
    });
    if !warnings.is_empty() {
        out["warnings"] = json!(warnings);
    }
    Ok(out)
}

pub fn correct(db: &mut Connection, actor: &str, req: Correct) -> Result<Value> {
    write(db, actor, req.request_id, &req, |tx| {
        check(&req.reason)?;
        let id = req.id.to_string();
        let (topic, version, start, end, chain, withdrawn, old_fact_json) = tx
            .query_row(
                "SELECT topic, version, valid_from, valid_until, chain_id, withdrawn, fact
             FROM memories WHERE id=?1",
                [&id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, bool>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Error::Missing)?;
        let old_fact: Value = serde_json::from_str(&old_fact_json)?;
        let old_occurred_nanos = fact_occurred_at_nanos(&old_fact);
        let restoring = matches!(req.revision, Revision::Restore { .. });
        if version != req.version {
            return Err(Error::Conflict);
        }
        if restoring {
            if !withdrawn {
                return Err(Error::NotWithdrawn);
            }
            if tx
                .prepare("SELECT 1 FROM memories WHERE previous_id=?1")?
                .exists([&id])?
            {
                return Err(Error::HasSuccessor);
            }
            let old_fact_typed: Fact = serde_json::from_str(&old_fact_json)?;
            check_not_forgotten(tx, &topic, &old_fact_typed, start.as_deref())?;
        } else if withdrawn {
            return Err(Error::AlreadyWithdrawn);
        }
        let now = timestamp(Utc::now());
        let mut old_end = end.clone();
        let mut new_start = start.clone();
        let (kind, source, next) = match &req.revision {
            Revision::Correct { replacement } => {
                ("correct", &replacement.source, Some(replacement))
            }
            Revision::Change { at, replacement } => {
                let at = timestamp(*at);
                if end.is_some() || start.as_ref().is_some_and(|s| s >= &at) {
                    return Err(Error::Invalid);
                }
                old_end = Some(at.clone());
                new_start = Some(at);
                ("change", &replacement.source, Some(replacement))
            }
            Revision::Retime {
                at,
                previous_id,
                previous_version,
                source,
            } => {
                validate_source(tx, source)?;
                let before = start.as_ref().ok_or(Error::Invalid)?;
                let after = timestamp(*at);
                if !req.mentions.is_empty()
                    || !req.entity_ids.is_empty()
                    || before == &after
                    || end.as_ref().is_some_and(|e| &after >= e)
                {
                    return Err(Error::Invalid);
                }
                // 本文の訂正で previous_id が撤回済みの旧版を指す場合もある。
                // 同じ系列で境界を共有する、撤回されていない二件だけを動かす。
                let prev = previous_id.to_string();
                let (pv, lower, upper, prev_fact) = tx.query_row(
                    "SELECT version,valid_from,valid_until,fact FROM memories WHERE id=?1 AND chain_id=?2 AND NOT withdrawn",
                    params![prev, chain], |r| Ok((
                        r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?, r.get::<_, String>(3)?
                    ))
                ).optional()?.ok_or(Error::Missing)?;
                if pv != *previous_version {
                    return Err(Error::Conflict);
                }
                if upper.as_ref() != Some(before) || lower.as_ref().is_some_and(|s| s >= &after) {
                    return Err(Error::Invalid);
                }
                check_not_forgotten(
                    tx,
                    &topic,
                    &serde_json::from_str(&old_fact_json)?,
                    Some(&after),
                )?;
                let audit = |field: &str| {
                    json!({"kind":"retime","field":field,"before":before,"after":after,
                    "reason":req.reason,"source":source,"by":actor,"at":now})
                    .to_string()
                };
                tx.execute(
                    "UPDATE memories SET version=version+1,valid_until=?1,
                    revisions=json_insert(revisions,'$[#]',json(?2)) WHERE id=?3",
                    params![after, audit("valid_until"), prev],
                )?;
                tx.execute(
                    "UPDATE memories SET version=version+1,valid_from=?1,
                    revisions=json_insert(revisions,'$[#]',json(?2)) WHERE id=?3",
                    params![after, audit("valid_from"), id],
                )?;
                // 切替が現在をまたぐと、一方は候補を外れ、もう一方は期間外から戻る。
                // 時間の経過だけで終了した記録にも以前の採否が残り得る。
                if (before <= &now) != (after <= now) {
                    crate::articles::editorial::clear_record_decisions(tx, &[&prev, &id])?;
                }
                let occurred = fact_occurred_at_nanos(&serde_json::from_str(&prev_fact)?);
                return Ok(
                    json!({"old":{"id":id,"version":version+1,"valid_from":after,"valid_until":end,
                    "temporal_kind":"interval","status":status(false,end.as_deref(),Some(&after),None,&now)},
                    "previous":{"id":prev,"version":pv+1,"valid_until":after,
                    "temporal_kind":temporal_kind(lower.as_deref(),occurred.is_some()),
                    "status":status(false,Some(&after),lower.as_deref(),occurred.as_deref(),&now)},"new":null}),
                );
            }
            Revision::Retract { source } => ("retract", source, None),
            Revision::Restore { source } => ("restore", source, None),
        };
        validate_source(tx, source)?;
        if let Some(fact) = next {
            check_not_forgotten(tx, &topic, fact, new_start.as_deref())?;
        }
        let revision = json!({"kind":kind,"reason":req.reason,"source":source,"by":actor,"at":now});
        let withdrawn = matches!(
            req.revision,
            Revision::Correct { .. } | Revision::Retract { .. }
        );
        tx.execute(
            "UPDATE memories SET version=version+1, withdrawn=?1, valid_until=?2,
                    revisions=json_insert(revisions, '$[#]', json(?3)) WHERE id=?4",
            params![withdrawn, old_end, revision.to_string(), id],
        )?;
        if withdrawn || restoring || old_end.as_ref().is_some_and(|end| end <= &now) {
            crate::articles::editorial::clear_record_decisions(tx, &[&id])?;
        }
        let new = next
            .map(|fact| {
                Entry {
                    topic: &topic,
                    fact,
                    start: new_start,
                    end,
                    previous: Some(&id),
                    chain: Some(&chain),
                }
                .insert(tx, actor, &now)
            })
            .transpose()?;
        if let Some(entry) = &new {
            crate::entities::attach(
                tx,
                actor,
                entry["id"].as_str().unwrap(),
                &req.mentions,
                &req.entity_ids,
            )?;
        } else if !req.mentions.is_empty() || !req.entity_ids.is_empty() {
            return Err(Error::Invalid);
        }
        let old_kind = temporal_kind(start.as_deref(), old_occurred_nanos.is_some());
        let state = status(
            withdrawn,
            old_end.as_deref(),
            start.as_deref(),
            old_occurred_nanos.as_deref(),
            &now,
        );
        Ok(json!({
            "old": {
                "id": id,
                "version": version + 1,
                "status": state,
                "temporal_kind": old_kind,
                "valid_until": old_end
            },
            "new": new
        }))
    })
}

pub enum Lookup {
    Search(Search),
    Get(Get),
}

// fact は chrono の JSON 表現で保存され、小数秒の桁数が固定の期間列とは異なる。
fn fact_time(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

// 古い記録の本文を置き換えず、同じ系列から現在読める ID だけを案内する。
fn record_reference(db: &Connection, key: &str, when: &str, visible: bool) -> Result<Value> {
    if visible {
        return Ok(json!({"kind":"record","key":key,"state":"resolved"}));
    }
    let Some(chain) = db
        .query_row("SELECT chain_id FROM memories WHERE id=?1", [key], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
    else {
        // 忘却済みの ID と未知の ID を区別しない。
        return Ok(json!({"state":"not_found"}));
    };
    let ids = db
        .prepare_cached(
            "SELECT id FROM memories WHERE chain_id=?1 AND NOT withdrawn
            AND (valid_from IS NULL OR valid_from<=?2) AND (valid_until IS NULL OR ?2<valid_until)
            ORDER BY recorded_at,rowid",
        )?
        .query_map(params![chain, when], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({"kind":"record","key":key,"state":"inactive","current_ids":ids}))
}

pub fn lookup(db: &Connection, lookup: Lookup) -> Result<Value> {
    let tx = db.unchecked_transaction()?;
    lookup_at(&tx, lookup, Utc::now())
}

fn lookup_at(tx: &Connection, lookup: Lookup, now: DateTime<Utc>) -> Result<Value> {
    let (key, at, exact, history, depth) = match lookup {
        Lookup::Search(req) => (normalize(&req.query), req.at, false, req.history, None),
        Lookup::Get(req) => (normalize(&req.key), req.at, true, req.history, req.depth),
    };
    check(&key)?;
    if (history && (at.is_some() || depth.is_some()))
        || depth.is_some_and(|d| !(1..=3).contains(&d))
    {
        return Err(Error::Invalid);
    }
    let when = timestamp(at.unwrap_or(now));
    let uuid = if exact {
        Uuid::parse_str(&key).ok()
    } else {
        None
    };
    let key = uuid.map(|id| id.to_string()).unwrap_or(key);
    let entities = crate::entities::candidates(tx, &key, exact)?;
    let topics = if exact && uuid.is_none() {
        tx.prepare_cached(
            "SELECT topic FROM memories WHERE topic=?1
             UNION SELECT topic FROM aliases WHERE alias=?1 ORDER BY topic",
        )?
        .query_map([&key], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        Vec::new()
    };
    // 旧スラッグや別名を保存しているクライアントには従来の記録群を返す。
    // 同名の対象は候補として返し、UUID で明示的に選べるようにする。
    let legacy_key = !topics.is_empty();
    let matched = if exact && (legacy_key || entities.len() > 1) {
        Vec::new()
    } else {
        entities.iter().map(|e| &e["id"]).collect()
    };
    if uuid.is_some()
        && (history || at.is_some())
        && tx
            .prepare_cached(
                "SELECT 1 FROM article_heads WHERE id=?1
             UNION ALL SELECT 1 FROM article_keys WHERE kind='section' AND target=?1",
            )?
            .exists([&key])?
    {
        return Err(Error::WikiRequiresCurrent);
    }
    if depth.is_some() && matched.len() != 1 {
        return Err(Error::DepthRequiresEntity);
    }
    let mut needle = key.clone();
    let predicate = if exact {
        if uuid.is_some() {
            if history {
                "chain_id = (SELECT chain_id FROM memories WHERE id=?1)"
            } else {
                "id=?1"
            }
        } else {
            "topic=?1 OR topic IN (SELECT topic FROM aliases WHERE alias=?1)"
        }
    } else if key.chars().count() < 3 {
        "instr(searchable,?1) OR instr(topic,?1) OR topic IN (SELECT topic FROM aliases WHERE instr(alias,?1))"
    } else {
        // MATCH の演算子や型番中のハイフンもリテラルとして扱う。
        needle = format!("\"{}\"", key.replace('"', "\"\""));
        "rowid IN (SELECT rowid FROM fulltext WHERE fulltext MATCH ?1)
         OR instr(topic,?2) OR topic IN (SELECT topic FROM aliases WHERE instr(alias,?2))"
    };
    let mention_match = if exact {
        ""
    } else {
        " OR id IN (SELECT memory_id FROM mentions WHERE instr(normalized,?2))"
    };
    let sql = format!(
        "SELECT id,topic,fact,valid_from,valid_until,recorded_at,recorded_by,version,
                withdrawn,previous_id,revisions FROM memories
         WHERE ({predicate}{mention_match}
            OR id IN (SELECT m.memory_id FROM current_mentions m JOIN entity_roots r ON r.id=m.entity_id
               WHERE r.root IN (SELECT value FROM json_each(?6)))) AND (?3 OR (
            NOT withdrawn AND (valid_from <= ?4 OR (valid_from IS NULL AND
                (?5 IS NULL OR json_extract(fact,'$.occurred_at')=?5)))
            AND (valid_until IS NULL OR ?4 < valid_until)))
         ORDER BY recorded_at, rowid"
    );
    let mut stmt = tx.prepare(&sql)?;
    let rows = stmt.query(params![
        needle,
        key,
        history,
        when,
        at.map(fact_time),
        serde_json::to_string(&matched)?
    ])?;
    let mut records = read_records(tx, rows, &when, history)?;
    if at.is_some() {
        for record in &mut records {
            record["time_match"] = json!(if record["valid_from"].is_null() {
                "occurrence"
            } else {
                "interval"
            });
        }
    }
    let mut result = json!({});
    if !history && at.is_none() {
        result["wiki"] = Value::Array(crate::wiki::lookup(tx, &key, exact, &records, &when)?);
    }
    if exact
        && !history
        && let [Value::String(root)] = matched.as_slice()
    {
        let (relations, plans) = crate::relations::explore(tx, root, &when, depth.unwrap_or(1))?;
        result["relations"] = Value::Array(relations);
        result["plans"] = Value::Array(plans);
        result["relations_at"] = json!(when);
    }
    if exact && !history && at.is_none() {
        result["reference"] = if topics.len() + entities.len() > 1 {
            json!({"state":"ambiguous","topics":topics})
        } else if let Some(topic) = topics.first() {
            json!({"kind":"topic","state":"resolved","key":topic})
        } else if let Some(entity) = entities.first() {
            // 統合の取り消し後も元の対象を追えるよう、入力された UUID は保持する。
            let original = if uuid.is_some() {
                json!(key)
            } else {
                entity["id"].clone()
            };
            json!({"kind":"entity","state":"resolved","key":original,"resolved_id":entity["id"]})
        } else if let Some((reference, evidence)) =
            crate::articles::recall(tx, &key, &result["wiki"], &when)?
        {
            result["evidence"] = Value::Array(evidence);
            reference
        } else {
            record_reference(tx, &key, &when, !records.is_empty())?
        };
    }
    if !entities.is_empty() {
        result["entities"] = Value::Array(entities);
    }
    result["records"] = Value::Array(records);
    Ok(result)
}

// 同一スナップショットでは ID ごとに現行版が一つだけある。
fn collect_records(rows: Value, records: &mut serde_json::Map<String, Value>) -> Result<Value> {
    let Value::Array(rows) = rows else {
        return Err(Error::Schema);
    };
    let mut ids = Vec::new();
    for row in rows {
        let id = row["id"].as_str().ok_or(Error::Schema)?.to_owned();
        records.entry(id.clone()).or_insert(row);
        ids.push(id);
    }
    Ok(json!(ids))
}

fn successor(item: &Value) -> Option<&str> {
    let reference = &item["reference"];
    let ids = match reference["state"].as_str()? {
        "inactive" => &reference["current_ids"],
        "redirect" => &item["wiki"]
            .as_array()?
            .iter()
            .find(|page| page["id"] == reference["page_id"])?["redirects"],
        _ => return None,
    };
    let [id] = ids.as_array()?.as_slice() else {
        return None;
    };
    id.as_str()
}

pub fn get_many(db: &Connection, req: GetMany) -> Result<Value> {
    const MAX_RESULTS: usize = 64;
    if !(1..=16).contains(&req.keys.len()) {
        return Err(Error::Invalid);
    }
    let mut keys = Vec::new();
    for raw in req.keys {
        let key = normalize(&raw);
        check(&key)?;
        let key = Uuid::parse_str(&key)
            .map(|id| id.to_string())
            .unwrap_or(key);
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let tx = db.unchecked_transaction()?;
    let now = Utc::now();
    let mut records = serde_json::Map::new();
    let mut wiki = serde_json::Map::new();
    let mut results = Vec::new();
    // 入力を先に確保し、長い転送経路でも後続の入力を取りこぼさない。
    while let Some(key) = keys.get(results.len()).cloned() {
        let mut item = lookup_at(
            &tx,
            Lookup::Get(Get {
                key: key.clone(),
                at: None,
                history: false,
                depth: None,
            }),
            now,
        )?;
        item["key"] = json!(key);
        if let Some(next) = successor(&item).map(str::to_owned) {
            if keys.contains(&next) {
                item["next_key"] = json!(next);
            } else if keys.len() < MAX_RESULTS {
                item["next_key"] = json!(next);
                keys.push(next);
            } else {
                item["follow_limit"] = json!(true);
            }
        }
        let fields = item.as_object_mut().ok_or(Error::Schema)?;
        let direct = fields.remove("records").ok_or(Error::Schema)?;
        let evidence = fields.remove("evidence").unwrap_or_else(|| json!([]));
        let Some(Value::Array(pages)) = fields.remove("wiki") else {
            return Err(Error::Schema);
        };
        let mut page_ids = Vec::new();
        for mut page in pages {
            let id = page["id"].as_str().ok_or(Error::Schema)?.to_owned();
            if !wiki.contains_key(&id) {
                let extra = page
                    .as_object_mut()
                    .and_then(|p| p.remove("unreflected"))
                    .ok_or(Error::Schema)?;
                page["unreflected_ids"] = collect_records(extra, &mut records)?;
                wiki.insert(id.clone(), page);
            }
            page_ids.push(id);
        }
        item["wiki_ids"] = json!(page_ids);
        item["record_ids"] = collect_records(direct, &mut records)?;
        item["evidence_ids"] = collect_records(evidence, &mut records)?;
        results.push(item);
    }
    Ok(json!({"as_of":timestamp(now),"results":results,"records":records,"wiki":wiki}))
}

// 未確認の最新版が引用版より新しい間だけ、回答に必要な版情報を示す。
// 原本のパスや本文は参照せず、確認後も引用時の版を維持する。
pub(crate) fn pending_sources(
    db: &Connection,
    memory_id: Option<&str>,
    wiki_topic: Option<&str>,
) -> Result<Vec<Value>> {
    let mut stmt = db.prepare_cached(
        "SELECT DISTINCT v.id, json_extract(m.fact,'$.source.document.version'), v.version
         FROM memories m JOIN document_versions v ON v.id=json_extract(m.fact,'$.source.document.id')
         WHERE m.id IN (SELECT ?1 UNION ALL SELECT memory_id FROM wiki_sources WHERE topic=?2)
           AND v.reviewed_at IS NULL AND v.version > json_extract(m.fact,'$.source.document.version')
           AND v.version=(SELECT max(version) FROM document_versions WHERE id=v.id)
         ORDER BY 1,2"
    )?;
    let mut rows = stmt.query(params![memory_id, wiki_topic])?;
    let mut updates = Vec::new();
    while let Some(row) = rows.next()? {
        updates.push(json!({"id":row.get::<_,String>(0)?,
            "cited_version":row.get::<_,i64>(1)?, "latest_version":row.get::<_,i64>(2)?}));
    }
    Ok(updates)
}

pub(crate) fn read_record(db: &Connection, id: &str, now: &str) -> Result<Value> {
    let mut stmt = db.prepare_cached(
        "SELECT id,topic,fact,valid_from,valid_until,recorded_at,recorded_by,
        version,withdrawn,previous_id FROM memories WHERE id=?1 AND NOT withdrawn",
    )?;
    read_records(db, stmt.query([id])?, now, false)?
        .pop()
        .ok_or(Error::Missing)
}

pub(crate) fn read_records(
    db: &Connection,
    mut rows: rusqlite::Rows<'_>,
    when: &str,
    history: bool,
) -> Result<Vec<Value>> {
    let mut records = vec![];
    while let Some(r) = rows.next()? {
        let start = r.get::<_, Option<String>>(3)?;
        let end = r.get::<_, Option<String>>(4)?;
        let fact: Value = serde_json::from_str(&r.get::<_, String>(2)?)?;
        let occurred_nanos = fact_occurred_at_nanos(&fact);
        let kind = temporal_kind(start.as_deref(), occurred_nanos.is_some());
        let status = status(
            r.get(8)?,
            end.as_deref(),
            start.as_deref(),
            occurred_nanos.as_deref(),
            when,
        );
        let id: String = r.get(0)?;
        let topic: String = r.get(1)?;
        let mut record = json!({
            "id":id, "topic":(!topic.is_empty()).then_some(topic),
            "fact":fact,
            "valid_from":start,"valid_until":end,
            "recorded_at":r.get::<_,String>(5)?, "recorded_by":r.get::<_,String>(6)?,
            "version":r.get::<_,i64>(7)?, "status":status, "temporal_kind":kind,
            "previous_id":r.get::<_,Option<String>>(9)?
        });
        let mentions = crate::entities::mentions(db, &id, history)?;
        if !mentions.is_empty() {
            record["mentions"] = Value::Array(mentions);
        }
        if record["fact"]["source"]["document"].is_object() {
            let updates = pending_sources(db, Some(&id), None)?;
            if !updates.is_empty() {
                record["pending_sources"] = json!(updates);
            }
        }
        if history {
            record["revisions"] = serde_json::from_str(&r.get::<_, String>(10)?)?;
        }
        records.push(record);
    }
    Ok(records)
}

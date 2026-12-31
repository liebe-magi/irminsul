//! 記事の巡回は差分の受領位置とは独立。作業一覧を失っても DB から再選出できる。
use super::{
    DREAM_LOCK, LockState, inspect_lock, lock_dreaming_dir, read_private_file, write_private_temp,
};
use crate::SetupError;
use chrono::{DateTime, Utc};
use irminsul::{articles, store::Error};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Key {
    id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory: Option<Uuid>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Pick {
    key: Key,
    first_selected: DateTime<Utc>,
    version: i64,
}

#[derive(Serialize, Deserialize)]
struct Round {
    started: DateTime<Utc>,
    remaining: Vec<Key>,
    retry: Vec<Pick>,
    active: Vec<Pick>,
    // 同じ集合が再登場しても前回の完了要求は受理しない。
    batch: Uuid,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finish {
    token: String,
    retry: BTreeSet<usize>,
}

struct Candidates {
    order: Vec<Key>,
    urgent: Vec<Key>,
    current: BTreeMap<Key, Value>,
}

fn uuid(v: &Value) -> Result<Uuid, Error> {
    v.as_str()
        .and_then(|id| id.parse().ok())
        .ok_or(Error::Schema)
}

fn candidates(db: &Connection, mode: &str, now: &str) -> Result<Candidates, SetupError> {
    let mut current = BTreeMap::new();
    let mut order = Vec::new();
    let mut urgent = Vec::new();
    if mode == "discover" {
        // 対象未同定・トピックなし・別の問いとして見送った記録にも順番を回す。
        let mut stmt = db.prepare(
            "SELECT id,version,recorded_at,topic FROM memories m WHERE NOT withdrawn
             AND id NOT IN (SELECT memory_id FROM dream_changes
                WHERE seq>(SELECT coalesce(max(through_seq),0) FROM dream_runs))
             ORDER BY CASE WHEN topic='' OR NOT EXISTS(SELECT 1 FROM article_heads WHERE topic=m.topic)
                 OR EXISTS(SELECT 1 FROM article_decisions WHERE memory_id=m.id AND reason='other_question')
                 THEN 0 ELSE 1 END, recorded_at,id")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let key = Key {
                id: row.get::<_, String>(0)?.parse()?,
                memory: None,
            };
            order.push(key);
            current.insert(
                key,
                json!({"id":key.id,"version":row.get::<_,i64>(1)?,
                "recorded_at":row.get::<_,String>(2)?,"topic":row.get::<_,String>(3)?}),
            );
        }
    } else {
        let mut stmt = db.prepare(
            "SELECT DISTINCT memory_id FROM dream_changes
            WHERE seq>(SELECT coalesce(max(through_seq),0) FROM dream_runs)",
        )?;
        let pending = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<BTreeSet<_>, _>>()?;
        let mut ranks = Vec::new();
        let mut priority = Vec::new();
        let mut pairs = Vec::new();
        for p in articles::round_pages(db, now)? {
            if p["content_state"].is_null() {
                continue;
            }
            let id = uuid(&p["id"])?;
            if mode == "pages" {
                let key = Key { id, memory: None };
                let at = p["editorial"]["at"].as_str().unwrap_or_default().to_owned();
                let counts = &p["review"]["counts"];
                let previous = &p["review"]["previous_counts"];
                let severity = if p["content_state"] != "current"
                    || counts["needs_update"] != 0
                    || previous["needs_update"] != 0
                {
                    0
                } else if p["editorial"]["result"] == "revise" {
                    1
                } else if p["heading_problem"] == true
                    || counts["deferred"] != 0
                    || previous["deferred"] != 0
                {
                    2
                } else {
                    3
                };
                if severity < 3 {
                    priority.push((severity, at.clone(), key));
                }
                ranks.push((at, key));
                current.insert(
                    key,
                    json!({"id":id,"version":p["version"],"title":p["title"],
                    "content_state":p["content_state"],"editorial":p["editorial"],"counts":counts,
                    "heading_problem":p["heading_problem"]}),
                );
            } else {
                let mut group = Vec::new();
                for item in p["review"]["items"].as_array().ok_or(Error::Schema)? {
                    if pending.contains(item["id"].as_str().ok_or(Error::Schema)?) {
                        continue;
                    }
                    let key = Key {
                        id,
                        memory: Some(uuid(&item["id"])?),
                    };
                    let rank = if item["decision"] == "needs_update"
                        || item["previous"] == "needs_update"
                    {
                        0
                    } else if item["previous"] == "deferred" {
                        1
                    } else if item["decision"] == "unreviewed" {
                        2
                    } else if item["decision"] == "deferred" {
                        3
                    } else {
                        continue;
                    };
                    group.push((rank, key));
                    current.insert(key,json!({"id":id,"version":p["version"],"memory":key.memory,
                        "memory_version":item["version"],"decision":item["decision"],"previous":item["previous"]}));
                }
                // 同順位は unreflected の記録順。ページを交互に読む。
                group.sort_by_key(|g| g.0);
                pairs.extend(group.into_iter().enumerate().map(|(n, (_, key))| (n, key)));
            }
        }
        ranks.sort();
        priority.sort();
        pairs.sort();
        order.extend(ranks.into_iter().map(|(_, key)| key));
        order.extend(pairs.into_iter().map(|(_, key)| key));
        urgent.extend(priority.into_iter().map(|(_, _, key)| key));
    }
    Ok(Candidates {
        order,
        urgent,
        current,
    })
}

impl Round {
    fn new(now: DateTime<Utc>) -> Self {
        Self {
            started: now,
            remaining: vec![],
            active: vec![],
            retry: vec![],
            batch: Uuid::nil(),
        }
    }

    fn select(&mut self, pool: &Candidates, pages: bool, now: DateTime<Utc>) {
        let live = |key: &Key| pool.current.contains_key(key);
        self.remaining.retain(live);
        self.retry.retain(|p| live(&p.key));
        if !self.active.is_empty() {
            // 公開・採否保存で全件が候補外になっても、同じ回に次の組を取り込まない。
            self.active.retain(|p| live(&p.key));
            return;
        }
        if self.remaining.is_empty() {
            self.started = now;
            let held: BTreeSet<_> = self.retry.iter().map(|p| p.key).collect();
            self.remaining = pool
                .order
                .iter()
                .copied()
                .filter(|key| !held.contains(key))
                .collect();
        }
        self.batch = Uuid::new_v4();
        let retry_count = if self.remaining.is_empty() {
            if pages { 3 } else { 10 }
        } else {
            1
        };
        self.active
            .extend(self.retry.drain(..retry_count.min(self.retry.len())));
        let count = if pages { 2 } else { 10 - self.active.len() };
        let mut keys: Vec<_> = self
            .remaining
            .drain(..count.min(self.remaining.len()))
            .collect();
        // 再試行が追加枠を使わない回は、巡回済みでも新たに要改稿になった記事を拾う。
        if pages
            && self.active.is_empty()
            && let Some(key) = pool.urgent.iter().find(|key| !keys.contains(key))
        {
            self.remaining.retain(|k| k != key);
            keys.push(*key);
        }
        for key in keys {
            self.active.push(Pick {
                key,
                first_selected: now,
                version: pool.current[&key]["version"]
                    .as_i64()
                    .expect("candidate version"),
            });
        }
    }
}

fn require_lock(dir: &Path, lock: &str) -> Result<(), SetupError> {
    match inspect_lock(&dir.join(DREAM_LOCK)) {
        LockState::Active(v) if v["token"] == lock => Ok(()),
        LockState::Expired(_) => Err("dreaming_lock_expired".into()),
        _ => Err(Error::Conflict.into()),
    }
}

pub fn run(
    dir: &Path,
    db: &mut Connection,
    mode: &str,
    lock: Option<&str>,
    finish: Option<Finish>,
) -> Result<Value, SetupError> {
    run_with_clock(dir, db, mode, lock, finish, Utc::now)
}

fn run_with_clock(
    dir: &Path,
    db: &mut Connection,
    mode: &str,
    lock: Option<&str>,
    finish: Option<Finish>,
    clock: impl FnOnce() -> DateTime<Utc>,
) -> Result<Value, SetupError> {
    if !matches!(mode, "discover" | "decisions" | "pages") {
        return Err(Error::Invalid.into());
    }
    let reports = dir.join("dreaming/reports");
    for folder in [dir.join("dreaming"), reports.clone()] {
        if folder.try_exists()? && !folder.symlink_metadata()?.is_dir() {
            return Err("expected a local dreaming directory".into());
        }
    }
    let path = reports.join(format!("round-{mode}.json"));
    let _guard = if let Some(lock) = lock {
        let guard = lock_dreaming_dir(&dir.join("dreaming"))?;
        require_lock(dir, lock)?;
        Some(guard)
    } else {
        None
    };
    let now = clock();
    let stamp = now.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let tx = db.transaction()?;
    let pool = candidates(&tx, mode, &stamp)?;
    let saved = if path.try_exists()? {
        serde_json::from_slice::<Round>(&read_private_file(&path)?).ok()
    } else {
        None
    };
    let rebuilt = saved.is_none();
    let mut round = saved.unwrap_or_else(|| Round::new(now));
    let previous = round.active.len();
    let mut result;
    if finish.is_none() {
        round.select(&pool, mode == "pages", now);
    }
    let items: Vec<_> = round
        .active
        .iter()
        .enumerate()
        .map(|(n, pick)| {
            let mut item = pool.current.get(&pick.key).cloned().unwrap_or(Value::Null);
            item["number"] = json!(n + 1);
            item["first_selected"] = json!(pick.first_selected);
            item["selected_version"] = json!(pick.version);
            item
        })
        .collect();
    // 件数が変わらなくても、確認後に根拠やリンク先が入れ替わることがある。
    let mut checks = BTreeMap::new();
    if lock.is_some() {
        for pick in &round.active {
            if !pool.current.contains_key(&pick.key) {
                return Err(Error::Conflict.into());
            }
            if let std::collections::btree_map::Entry::Vacant(entry) = checks.entry(pick.key.id) {
                entry.insert(if mode == "discover" {
                    articles::editorial::discovery_token(&tx, pick.key.id, &stamp)?
                } else {
                    articles::editorial::check_token(&tx, pick.key.id, &stamp)?
                });
            }
        }
    }
    let token = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(
            mode,
            lock,
            round.batch,
            &items,
            checks
        ))?)
    );
    if let Some(f) = finish {
        if f.token != token || items.is_empty() {
            return Err(Error::Conflict.into());
        }
        if f.retry.iter().any(|n| *n == 0 || *n > items.len()) {
            return Err(Error::Invalid.into());
        }
        let mut retried = 0;
        for (n, pick) in round.active.drain(..).enumerate() {
            let item = &items[n];
            if item["id"].is_null() {
                return Err(Error::Conflict.into());
            }
            if f.retry.contains(&(n + 1))
                || (mode == "pages" && item["editorial"].is_null())
                || (mode == "decisions" && item["decision"] != "deferred")
            {
                round.retry.push(pick);
                retried += 1;
            }
        }
        result = json!({"confirmed":items.len()-retried,"retried":retried});
    } else {
        result = json!({"mode":mode,"items":items,"rebuilt":rebuilt,"reserved":lock.is_some(),
            "removed":previous.saturating_sub(items.len())});
        if lock.is_some() && !items.is_empty() {
            result["token"] = json!(token);
        }
    }
    result["started"] = json!(round.started);
    result["remaining"] = json!(round.remaining.len());
    result["retry"] = json!(round.retry.len());
    result["oldest_retry"] = json!(round.retry.iter().map(|p| p.first_selected).min());
    if let Some(lock) = lock {
        if !reports.try_exists()? {
            super::private_dir(&reports)?;
        }
        let temp = write_private_temp(&reports, &serde_json::to_vec(&round)?)?;
        require_lock(dir, lock)?;
        temp.persist(path)?;
        fs::File::open(reports)?.sync_all()?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use irminsul::{dreaming, store};

    #[test]
    fn discovery_rechecks_record_status_at_valid_from() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = Connection::open_in_memory().unwrap();
        store::migrate(&mut db).unwrap();
        let start = "2035-05-01T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let record = json!({"request_id":Uuid::new_v4(),"topic":"lab","valid_from":start,
            "fact":{"text":"観測所を開設","source":{"kind":"statement","reference":"開設日"}}});
        store::record(&mut db, "editor", serde_json::from_value(record).unwrap()).unwrap();
        let changes = dreaming::changes(&db).unwrap();
        dreaming::finish(&mut db, "editor", 0, 1, changes["token"].as_str().unwrap()).unwrap();
        let lock = crate::workspace::dream_lock(dir.path(), "editor", None).unwrap();
        let mut run = |at, finish| {
            run_with_clock(
                dir.path(),
                &mut db,
                "discover",
                lock["token"].as_str(),
                finish,
                || at,
            )
        };
        let finish = |v: &Value| {
            Some(Finish {
                token: v["token"].as_str().unwrap().to_owned(),
                retry: BTreeSet::new(),
            })
        };
        let tick = chrono::Duration::nanoseconds(1);
        let scheduled = run(start - tick, None).unwrap();
        assert_eq!(
            run(start, finish(&scheduled)).unwrap_err().to_string(),
            "version_conflict"
        );
        let current = run(start, None).unwrap();
        assert_eq!(current["items"], scheduled["items"]);
        assert_eq!(run(start + tick, finish(&current)).unwrap()["confirmed"], 1);
    }
}

use crate::SetupError;
use irminsul::store;
use rusqlite::{Connection, MAIN_DB, OpenFlags};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

pub const DB: &str = "irminsul.sqlite3";
const DREAM_LOCK: &str = "dreaming/lock.json";
const MIN_LOCK_TTL_SECS: i64 = 1;
const MAX_LOCK_TTL_SECS: i64 = 604_800;
const DEFAULT_LOCK_TTL_SECS: i64 = 1800;
const MAX_LOCK_TOTAL_SECS: i64 = 86_400;

enum LockState {
    Active(Value),
    Expired(Value),
    Unreadable(String),
    Corrupted,
}

fn validate_ttl(ttl: i64) -> Result<chrono::Duration, SetupError> {
    if !(MIN_LOCK_TTL_SECS..=MAX_LOCK_TTL_SECS).contains(&ttl) {
        return Err(format!(
            "lock ttl must be between {MIN_LOCK_TTL_SECS} and {MAX_LOCK_TTL_SECS} seconds"
        )
        .into());
    }
    Ok(chrono::Duration::seconds(ttl))
}

/// dreaming/ ディレクトリに対する OS レベルの flock で全ロック操作を直列化する。
fn lock_dreaming_dir(dreaming: &Path) -> Result<fs::File, SetupError> {
    if !dreaming.try_exists()? {
        private_dir(dreaming)?;
    }
    let dir_file = fs::File::open(dreaming)?;
    dir_file.lock()?;
    Ok(dir_file)
}

fn write_private_temp(dir: &Path, content: &[u8]) -> std::io::Result<NamedTempFile> {
    use std::io::Write;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o600));
    }
    let mut temp = builder.tempfile_in(dir)?;
    temp.write_all(content)?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn inspect_lock(path: &Path) -> LockState {
    let bytes = match read_private_file(path) {
        Ok(b) => b,
        Err(err) => return LockState::Unreadable(err.to_string()),
    };
    let Ok(current) = serde_json::from_slice::<Value>(&bytes) else {
        return LockState::Corrupted;
    };
    let now = chrono::Utc::now();
    // expires_at がある場合はそれを正とし、旧形式（acquired_at のみ）は既定 TTL から失効を推定する。
    let expires = current["expires_at"]
        .as_str()
        .and_then(|s| s.parse::<chrono::DateTime<chrono::Utc>>().ok())
        .or_else(|| {
            current["acquired_at"]
                .as_str()
                .and_then(|s| s.parse::<chrono::DateTime<chrono::Utc>>().ok())
                .and_then(|t| {
                    t.checked_add_signed(chrono::Duration::seconds(DEFAULT_LOCK_TTL_SECS))
                })
        });
    match expires {
        Some(exp) if exp <= now => LockState::Expired(current),
        Some(_) => LockState::Active(current),
        None => LockState::Corrupted,
    }
}

/// 競合エラーにトークンを決して含めないよう、安全な項目だけを整形する。
fn describe_lock(state: &LockState) -> String {
    match state {
        LockState::Unreadable(reason) => {
            format!(
                "unreadable lock file ({reason}); fix permissions (chmod 600) or recover with dream-unlock --force"
            )
        }
        LockState::Corrupted => "corrupted lock file; recover with dream-unlock --force".to_owned(),
        LockState::Active(current) | LockState::Expired(current) => {
            let actor = current["actor"].as_str().unwrap_or("unknown");
            let acquired = current["acquired_at"].as_str().unwrap_or("unknown");
            let expires = current["expires_at"].as_str().unwrap_or("inferred");
            let kind = if matches!(state, LockState::Expired(_)) {
                "expired"
            } else {
                "active"
            };
            format!("actor={actor} acquired_at={acquired} expires_at={expires} state={kind}")
        }
    }
}

pub fn dream_lock(dir: &Path, actor: &str, ttl_secs: Option<i64>) -> Result<Value, SetupError> {
    let duration = validate_ttl(ttl_secs.unwrap_or(DEFAULT_LOCK_TTL_SECS))?;
    let dreaming = dir.join("dreaming");
    let _guard = lock_dreaming_dir(&dreaming)?;
    let path = dir.join(DREAM_LOCK);
    let mut reclaimed_actor: Option<String> = None;
    // 失効済みのロックだけ自動で回収し、回収した事実を応答に含める。
    if path.try_exists()? {
        match inspect_lock(&path) {
            LockState::Expired(prev) => {
                reclaimed_actor = Some(prev["actor"].as_str().unwrap_or("unknown").to_owned());
                fs::remove_file(&path)?;
            }
            state @ (LockState::Active(_) | LockState::Unreadable(_) | LockState::Corrupted) => {
                return Err(format!("dreaming_locked ({})", describe_lock(&state)).into());
            }
        }
    }
    let now = chrono::Utc::now();
    let expires = now
        .checked_add_signed(duration)
        .ok_or("lock ttl overflow")?;
    let token = Uuid::new_v4().to_string();
    let mut payload = json!({
        "token": token,
        "actor": actor,
        "pid": std::process::id(),
        "acquired_at": now.to_rfc3339(),
        "expires_at": expires.to_rfc3339()
    });
    // 明示的 0600 の一時ファイルへ書き切ってから原子配置し、空のロックファイルが残らないようにする。
    let temp = write_private_temp(&dreaming, payload.to_string().as_bytes())?;
    match temp.persist_noclobber(&path) {
        Ok(_) => {
            if let Some(prev) = reclaimed_actor {
                payload["reclaimed"] = json!(true);
                payload["previous_actor"] = json!(prev);
            }
            Ok(payload)
        }
        Err(err) if err.error.kind() == std::io::ErrorKind::AlreadyExists => {
            let state = inspect_lock(&path);
            Err(format!("dreaming_locked ({})", describe_lock(&state)).into())
        }
        Err(err) => Err(err.error.into()),
    }
}

pub fn dream_lock_renew(
    dir: &Path,
    token: &str,
    ttl_secs: Option<i64>,
) -> Result<Value, SetupError> {
    let duration = validate_ttl(ttl_secs.unwrap_or(DEFAULT_LOCK_TTL_SECS))?;
    let dreaming = dir.join("dreaming");
    let _guard = lock_dreaming_dir(&dreaming)?;
    let path = dir.join(DREAM_LOCK);
    if !path.try_exists()? {
        return Err(store::Error::Missing.into());
    }
    let mut current = match inspect_lock(&path) {
        LockState::Active(v) => v,
        LockState::Expired(_) => {
            return Err("dreaming_lock_expired: re-acquire with dream-lock".into());
        }
        LockState::Unreadable(reason) => {
            return Err(format!(
                "dreaming_lock_unreadable ({reason}); fix permissions (chmod 600) or recover with dream-unlock --force"
            )
            .into());
        }
        LockState::Corrupted => {
            return Err("corrupted lock file; recover with dream-unlock --force".into());
        }
    };
    if current["token"].as_str() != Some(token) {
        return Err(store::Error::Conflict.into());
    }
    let now = chrono::Utc::now();
    let expires = now
        .checked_add_signed(duration)
        .ok_or("lock ttl overflow")?;
    // 総保有時間の上限（acquired_at から最大 24 時間）を超える延長は拒否する。
    let acquired = current["acquired_at"]
        .as_str()
        .and_then(|s| s.parse::<chrono::DateTime<chrono::Utc>>().ok())
        .ok_or("corrupted lock acquired_at; recover with dream-unlock --force")?;
    let max_expires = acquired
        .checked_add_signed(chrono::Duration::seconds(MAX_LOCK_TOTAL_SECS))
        .ok_or("lock max duration overflow")?;
    if expires > max_expires {
        return Err(format!(
            "dreaming_lock_max_duration_exceeded: total hold cannot exceed {MAX_LOCK_TOTAL_SECS}s from acquired_at (limit {})",
            max_expires.to_rfc3339()
        )
        .into());
    }
    current["expires_at"] = json!(expires.to_rfc3339());
    let temp = write_private_temp(&dreaming, current.to_string().as_bytes())?;
    temp.persist(&path).map_err(|e| e.error)?;
    // renewed はディスクへ永続化せず、応答専用メタデータとして付与する。
    current["renewed"] = json!(true);
    Ok(current)
}

pub fn dream_unlock(
    dir: &Path,
    token: Option<&str>,
    force: bool,
    allow_active: bool,
) -> Result<Value, SetupError> {
    let dreaming = dir.join("dreaming");
    let _guard = lock_dreaming_dir(&dreaming)?;
    let path = dir.join(DREAM_LOCK);
    if !path.try_exists()? {
        return Ok(json!({"unlocked": false}));
    }
    let state = inspect_lock(&path);
    if !force {
        match &state {
            LockState::Active(current) | LockState::Expired(current) => {
                if current["token"].as_str() != token {
                    return Err(store::Error::Conflict.into());
                }
            }
            LockState::Unreadable(reason) => {
                return Err(format!(
                    "dreaming_lock_unreadable ({reason}); fix permissions (chmod 600) or use dream-unlock --force"
                )
                .into());
            }
            LockState::Corrupted => {
                return Err("corrupted lock file; use dream-unlock --force to recover".into());
            }
        }
    } else if matches!(state, LockState::Active(_)) && !allow_active {
        return Err(format!(
            "dreaming_lock_active ({}); pass the lock token, wait for expiration, or use --force --allow-active",
            describe_lock(&state)
        )
        .into());
    }
    fs::remove_file(&path)?;
    let mut out = json!({"unlocked": true});
    if force {
        out["forced"] = json!(true);
        match state {
            LockState::Active(current) => {
                eprintln!(
                    "warning: forcibly released active Dreaming lock held by {}",
                    current["actor"].as_str().unwrap_or("unknown")
                );
                out["forced_active"] = json!(true);
                out["previous_actor"] = current["actor"].clone();
                out["was_expired"] = json!(false);
            }
            LockState::Expired(current) => {
                out["previous_actor"] = current["actor"].clone();
                out["was_expired"] = json!(true);
            }
            LockState::Unreadable(_) => {
                out["unreadable"] = json!(true);
            }
            LockState::Corrupted => {
                out["corrupted"] = json!(true);
            }
        }
    }
    Ok(out)
}

pub fn data_dir(path: &Path) -> Result<PathBuf, SetupError> {
    let dir = path.canonicalize()?;
    if dir.starts_with(env!("CARGO_MANIFEST_DIR")) {
        return Err("choose a data directory outside the repository".into());
    }
    Ok(dir)
}

pub fn open(path: &Path, writable: bool) -> Result<Connection, SetupError> {
    let flags = if writable {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let db = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    store::configure_connection(&db)?;
    Ok(db)
}

struct VerifyInfo {
    schema: i64,
    forget_meta_missing: bool,
    claim_salt_missing: bool,
}

fn verify(db: &Connection) -> Result<VerifyInfo, SetupError> {
    let version = db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?;
    if !(1..=store::SCHEMA).contains(&version) {
        return Err(store::Error::Schema.into());
    }
    db.prepare("SELECT id, topic, version, fact, revisions FROM memories LIMIT 0")?;
    db.prepare("SELECT alias, topic FROM aliases LIMIT 0")?;
    db.prepare("SELECT actor, request_id, digest, response FROM receipts LIMIT 0")?;
    db.prepare("SELECT rowid FROM fulltext WHERE fulltext MATCH ?1")?;
    // SQLite 自体の整合性検査では、索引や変更の更新処理が欠けても検出できない。
    let triggers: i64 = db.query_row(
        "SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND tbl_name='memories'
         AND name IN ('index_memory', 'dream_insert', 'dream_revision', 'unindex_memory')",
        [],
        |r| r.get(0),
    )?;
    let expected_triggers = match version {
        1 => 1,
        2..=4 => 3,
        _ => 4,
    };
    if triggers != expected_triggers {
        return Err(store::Error::Schema.into());
    }
    if version >= 2 {
        db.prepare("SELECT seq, memory_id, version FROM dream_changes LIMIT 0")?;
        db.prepare("SELECT through_seq, actor, completed_at FROM dream_runs LIMIT 0")?;
    }
    if version >= 3 {
        db.prepare("SELECT topic, markdown, questions, searchable, published_at, published_by FROM wiki_pages LIMIT 0")?;
        db.prepare("SELECT topic, invalid, expires_at FROM wiki_dependencies LIMIT 0")?;
        db.prepare("SELECT rowid FROM wiki_fulltext WHERE wiki_fulltext MATCH ?1")?;
        let count: i64 = db.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND tbl_name='wiki_pages'
             AND name IN ('wiki_insert','wiki_delete')",
            [],
            |r| r.get(0),
        )?;
        if count != 2 {
            return Err(store::Error::Schema.into());
        }
    }
    if version >= 4 {
        db.prepare("SELECT id, storage, key FROM documents LIMIT 0")?;
        db.prepare("SELECT id, version, sha256, registered_at, registered_by, reviewed_at, reviewed_by FROM document_versions LIMIT 0")?;
        db.prepare("SELECT document_id, document_version, memory_id FROM document_links LIMIT 0")?;
        if db
            .prepare(
                "SELECT 1 FROM document_links l LEFT JOIN document_versions v
            ON v.id=l.document_id AND v.version=l.document_version WHERE v.id IS NULL",
            )?
            .exists([])?
        {
            return Err("broken document reference".into());
        }
    }
    let mut forget_meta_missing = false;
    let mut claim_salt_missing = false;
    if version >= 5 {
        db.prepare(
            "SELECT memory_id, chain_id, forgotten_at, forgotten_by, reason FROM forgotten_records LIMIT 0",
        )?;
        db.prepare("SELECT claim_hash, forgotten_at FROM forgotten_claims LIMIT 0")?;
        let has_meta = db
            .prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='forget_meta'")?
            .exists([])?;
        let has_claims = db
            .prepare("SELECT 1 FROM forgotten_claims LIMIT 1")?
            .exists([])?;
        if has_meta {
            db.prepare("SELECT key, value FROM forget_meta LIMIT 0")?;
            if has_claims {
                let has_salt = db
                    .prepare("SELECT 1 FROM forget_meta WHERE key='claim_salt'")?
                    .exists([])?;
                if !has_salt {
                    claim_salt_missing = true;
                }
            }
        } else {
            // 中間開発版の v5 DB でも check / backup / restore が止まらないよう欠損を記録して通す。
            forget_meta_missing = true;
            if has_claims {
                claim_salt_missing = true;
            }
        }
    }
    if version >= 6 {
        db.prepare("SELECT id,name,normalized,version,merged_into FROM entities LIMIT 0")?;
        db.prepare("SELECT id,name FROM entity_names LIMIT 0")?;
        db.prepare("SELECT entity_id,version,operation,other_id,reason,actor,at FROM entity_events LIMIT 0")?;
        db.prepare(
            "SELECT id,memory_id,label,normalized,entity_id,version FROM current_mentions LIMIT 0",
        )?;
        if db
            .prepare(
                "SELECT 1 FROM entities WHERE id NOT IN (SELECT id FROM entity_roots)
            UNION ALL SELECT 1 FROM mentions WHERE id NOT IN (SELECT id FROM current_mentions)",
            )?
            .exists([])?
        {
            return Err("broken entity reference".into());
        }
    }
    if version >= 7 {
        db.prepare("SELECT id,version,kind,basis,valid_from,valid_until,occurred_at,from_root,to_root,state FROM latest_relations LIMIT 0")?;
        if db.prepare("SELECT 1 FROM relation_versions v
            WHERE NOT EXISTS (SELECT 1 FROM resolved_relations r WHERE r.id=v.id AND r.version=v.version)
            OR 2<>(SELECT count(DISTINCT a.entity_id) FROM relation_bindings b
                JOIN assignments a ON a.mention_id=b.mention_id AND a.version=b.assignment_version
                JOIN mentions m ON m.id=b.mention_id
                JOIN relation_sources s ON s.id=b.id AND s.version=b.version AND s.memory_id=m.memory_id
                WHERE b.id=v.id AND b.version=v.version AND a.entity_id IN (v.from_id,v.to_id))")?.exists([])? {
            return Err("broken relation reference".into());
        }
    }
    if version >= 8 {
        irminsul::articles::verify(db)?;
    }
    if version >= 9
        && db.query_row(
            "SELECT count(*) FROM review_progress WHERE generation>=0 AND position IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0),
        )? != 2
    {
        return Err(store::Error::Schema.into());
    }
    let result: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if result != "ok" || db.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err("database integrity check failed".into());
    }
    Ok(VerifyInfo {
        schema: version,
        forget_meta_missing,
        claim_salt_missing,
    })
}

pub fn read_private_file(path: &Path) -> Result<Vec<u8>, SetupError> {
    use rustix::fs::{Mode, OFlags, open};
    use std::io::Read;

    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let mut file = fs::File::from(open(path, flags, Mode::empty())?);
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(format!("{}: expected a regular file", path.display()).into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(format!(
                "insecure permissions ({mode:04o}) on {}: restrict to owner only (chmod 600)",
                path.display()
            )
            .into());
        }
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn write_private_file(path: &Path, content: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(content)?;
    file.sync_all()
}

pub fn check(db: &Connection, full: bool) -> Result<Value, SetupError> {
    let info = verify(db)?;
    if full {
        let scratch = tempfile::tempdir()?;
        let path = scratch.path().canonicalize()?.join("check.sqlite3");
        db.backup(MAIN_DB, &path, rusqlite::backup::NO_PROGRESS)?;
        let copy = open(&path, true)?;
        verify_fts(&copy, info.schema)?;
    }
    let mut out = json!({"integrity":"ok","schema":info.schema,"fts_verified":full});
    if info.forget_meta_missing {
        out["forget_meta_missing"] = json!(true);
    }
    if info.claim_salt_missing {
        out["claim_salt_missing"] = json!(true);
    }
    Ok(out)
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn verify_fts(copy: &Connection, version: i64) -> Result<(), SetupError> {
    // 外部コンテンツの FTS5 索引と正本の一致もコピー側で検査する。
    copy.execute(
        "INSERT INTO fulltext(fulltext, rank) VALUES('integrity-check', 1)",
        [],
    )?;
    if version >= 8 {
        copy.execute(
            "INSERT INTO article_fts(article_fts,rank) VALUES('integrity-check',1)",
            [],
        )?;
    }
    if version >= 3 {
        copy.execute(
            "INSERT INTO wiki_fulltext(wiki_fulltext, rank) VALUES('integrity-check', 1)",
            [],
        )?;
    }
    Ok(())
}

// SQLite のスナップショットを検証し終わるまで、最終ファイル名では公開しない。
fn snapshot(db: &Connection, target: &Path, upgrade: bool) -> Result<(), SetupError> {
    let temp = NamedTempFile::new_in(target.parent().unwrap())?;
    db.backup(MAIN_DB, temp.path(), rusqlite::backup::NO_PROGRESS)?;
    let mut copy = open(temp.path(), true)?;
    if upgrade {
        store::migrate(&mut copy)?;
    }
    let info = verify(&copy)?;
    verify_fts(&copy, info.schema)?;
    // 複製先を単一ファイルとして公開できるよう WAL を集約して解除し、成否を確認する。
    let (busy, _, _): (i64, i64, i64) =
        copy.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    if busy != 0 {
        return Err("snapshot wal_checkpoint remained busy".into());
    }
    let mode: String = copy.query_row("PRAGMA journal_mode = DELETE", [], |r| r.get(0))?;
    if !mode.eq_ignore_ascii_case("delete") {
        return Err(format!("failed to switch snapshot journal_mode to delete: {mode}").into());
    }
    drop(copy);
    temp.as_file().sync_all()?;
    temp.persist_noclobber(target)?;
    Ok(())
}

fn backup_filename() -> String {
    format!(
        "{}-{}.sqlite3",
        chrono::Utc::now().format("%Y%m%dT%H%M%SZ"),
        Uuid::new_v4()
    )
}

pub fn backup(dir: &Path, db: &Connection, output: Option<&Path>) -> Result<Value, SetupError> {
    let target = match output {
        None => {
            let backups = dir.join("backups");
            if !backups.try_exists()? {
                private_dir(&backups)?;
            }
            backups.join(backup_filename())
        }
        Some(path) => {
            if path.is_dir() {
                data_dir(path)?.join(backup_filename())
            } else {
                let parent = path.parent().ok_or("expected a valid backup output path")?;
                let parent_path = if parent.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    parent
                };
                let parent = data_dir(parent_path).map_err(|e| {
                    format!(
                        "backup output parent directory {} is not accessible (create it first): {e}",
                        parent_path.display()
                    )
                })?;
                let name = path
                    .file_name()
                    .ok_or("expected a valid backup file name")?;
                parent.join(name)
            }
        }
    };
    snapshot(db, &target, false)?;
    Ok(json!({"backup":target}))
}

pub fn initialize(path: &Path, name: &str, source: Option<&Path>) -> Result<Value, SetupError> {
    if name.trim().is_empty() {
        return Err("empty local agent name".into());
    }
    let parent = path.parent().ok_or("expected a new directory")?;
    let parent = data_dir(if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    })?;
    let dir = parent.join(path.file_name().ok_or("expected a new directory")?);
    let restored = source.is_some();
    let source = source.map(|p| open(p, false)).transpose()?;
    if let Some(db) = &source {
        verify(db)?;
    }
    // 新しいディレクトリに限定し、稼働中の DB や利用者の設定を上書きしない。
    private_dir(&dir)?;
    let database = dir.join(DB);
    if let Some(db) = source {
        snapshot(&db, &database, true)?;
    } else {
        store::migrate(&mut Connection::open(&database)?)?;
    }
    for subdir in [
        "wiki",
        "sources",
        "dreaming/reports",
        "dreaming/proposals",
        "backups",
        ".agents/skills/irminsul-dreaming",
    ] {
        fs::create_dir_all(dir.join(subdir))?;
    }
    fs::write(
        dir.join("AGENTS.md"),
        include_str!("../assets/workspace.md"),
    )?;
    fs::write(
        dir.join(".agents/skills/irminsul-dreaming/SKILL.md"),
        include_str!("../assets/irminsul-dreaming/SKILL.md"),
    )?;
    write_private_file(
        &dir.join("stdio.json"),
        json!({"name":name}).to_string().as_bytes(),
    )?;
    let mut result = json!({"directory":dir,"name":name});
    if restored {
        result["notes"] = json!([
            "sources/ の原本と HTTP 用の agents.json はバックアップに含まれません。必要に応じて復元・再配置してください。",
            "原本を配置した後は source-index --verify で照合できます。"
        ]);
    }
    Ok(result)
}

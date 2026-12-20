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

pub fn dream_lock(dir: &Path, actor: &str) -> Result<Value, SetupError> {
    let dreaming = dir.join("dreaming");
    if !dreaming.try_exists()? {
        private_dir(&dreaming)?;
    }
    let path = dir.join(DREAM_LOCK);
    let token = Uuid::new_v4().to_string();
    let payload = json!({
        "token": token,
        "actor": actor,
        "pid": std::process::id(),
        "acquired_at": chrono::Utc::now().to_rfc3339()
    });
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(&path) {
        Ok(mut file) => {
            use std::io::Write;
            file.write_all(payload.to_string().as_bytes())?;
            file.sync_all()?;
            Ok(payload)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let existing = fs::read_to_string(&path).unwrap_or_default();
            Err(format!("dreaming_locked: {existing}").into())
        }
        Err(e) => Err(e.into()),
    }
}

pub fn dream_unlock(dir: &Path, token: Option<&str>, force: bool) -> Result<Value, SetupError> {
    let path = dir.join(DREAM_LOCK);
    let content = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(json!({"unlocked": false}));
        }
        Err(e) => return Err(e.into()),
    };
    if !force {
        let current: Value = serde_json::from_str(&content)?;
        if current["token"].as_str() != token {
            return Err(store::Error::Conflict.into());
        }
    }
    fs::remove_file(&path)?;
    Ok(json!({"unlocked": true}))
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
    store::configure(&db, writable)?;
    Ok(db)
}

fn verify(db: &Connection) -> Result<i64, SetupError> {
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
    if version >= 5 {
        db.prepare(
            "SELECT memory_id, chain_id, forgotten_at, forgotten_by, reason FROM forgotten_records LIMIT 0",
        )?;
        db.prepare("SELECT claim_hash, forgotten_at FROM forgotten_claims LIMIT 0")?;
    }
    let result: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if result != "ok" || db.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err("database integrity check failed".into());
    }
    Ok(version)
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
    let schema = verify(db)?;
    if full {
        let scratch = tempfile::tempdir()?;
        let path = scratch.path().canonicalize()?.join("check.sqlite3");
        db.backup(MAIN_DB, &path, rusqlite::backup::NO_PROGRESS)?;
        let copy = open(&path, true)?;
        verify_fts(&copy, schema)?;
    }
    Ok(json!({"integrity":"ok","schema":schema,"fts_verified":full}))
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
    let version = verify(&copy)?;
    verify_fts(&copy, version)?;
    // 複製先を単一ファイルとして公開できるよう WAL を集約して解除する。
    copy.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode = DELETE;")?;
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
                let parent = data_dir(if parent.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    parent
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

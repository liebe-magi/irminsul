use irminsul::{dreaming, store};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
use uuid::Uuid;

fn cli(dir: &Path, args: &[&str], input: Option<&Value>) -> Result<Value, String> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_irminsul"))
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(input) = input {
        write!(child.stdin.take().unwrap(), "{input}").unwrap();
    }
    let output = child.wait_with_output().unwrap();
    if !output.status.success() {
        assert!(output.stdout.is_empty());
        return Err(String::from_utf8(output.stderr).unwrap().trim().to_owned());
    }
    Ok(serde_json::from_slice(&output.stdout).unwrap())
}

fn record() -> Value {
    json!({"request_id":Uuid::new_v4(),"topic":"camera-a","aliases":["前のカメラ"],
        "valid_from":"2025-01-01T00:00:00Z",
        "fact":{"text":"白いカメラ","source":{"kind":"document","reference":"台帳 #1"}}})
}

#[test]
fn local_review_leaves_concurrent_changes_pending_and_round_trips_backup() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("tree");
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join(".agents/skills/irminsul-dreaming/SKILL.md")).unwrap(),
        include_str!("../assets/irminsul-dreaming/SKILL.md")
    );
    for path in [
        "wiki",
        "sources",
        "dreaming/reports",
        "dreaming/proposals",
        "backups",
    ] {
        assert!(dir.join(path).is_dir());
    }
    let cmd = |args: &[&str]| cli(&dir, args, None).unwrap();
    let payload = record();
    let first = cli(&dir, &["record"], Some(&payload)).unwrap();
    let before = cmd(&["changes", "--since-last-dream"]);
    assert_eq!(before["after"], 0);
    assert_eq!(before["through"], 1);
    assert_eq!(before["changes"][0]["id"], first["id"]);
    let retract = json!({"request_id":Uuid::new_v4(),"id":first["id"],"version":1,
        "reason":"重複","revision":{"retract":{"source":{"kind":"document","reference":"台帳 #2"}}}});
    cli(&dir, &["correct"], Some(&retract)).unwrap();
    assert!(cli(&dir, &["finish-dream", "0", "3"], None).is_err());
    cmd(&["finish-dream", "0", "1"]);
    assert_eq!(
        cli(&dir, &["finish-dream", "0", "2"], None).unwrap_err(),
        "version_conflict"
    );
    let pending = cmd(&["changes", "--since-last-dream"]);
    assert_eq!(pending["changes"].as_array().unwrap().len(), 1);
    assert_eq!(pending["changes"][0]["version"], 2);
    assert_eq!(cmd(&["stats"])["withdrawn"], 1);
    assert_eq!(
        cmd(&["inspect", "前のカメラ", "--at", "2025-02-01T00:00:00Z"])["records"],
        json!([])
    );
    let backup = cmd(&["backup"]);
    let file = backup["backup"].as_str().unwrap();
    cmd(&["finish-dream", "1", "2"]);
    assert_eq!(cmd(&["stats"])["pending_changes"], 0);
    assert!(cli(root.path(), &["restore", file, "tree", "other"], None).is_err());
    assert!(cli(root.path(), &["init", "tree", "other"], None).is_err());
    cli(root.path(), &["restore", file, "restored", "local"], None).unwrap();
    let copy = root.path().join("restored");
    assert_eq!(cli(&copy, &["check"], None).unwrap()["integrity"], "ok");
    assert_eq!(
        cli(&copy, &["changes", "--since-last-dream"], None).unwrap(),
        pending
    );
    assert_eq!(cli(&copy, &["record"], Some(&payload)).unwrap(), first);
    let history = cli(&copy, &["search", "白いカメラ", "--history"], None).unwrap();
    assert_eq!(history["records"][0]["revisions"][0]["reason"], "重複");
    assert_eq!(
        cli(
            root.path(),
            &["--dir", "restored", "inspect", "前のカメラ", "--history"],
            None
        )
        .unwrap(),
        history
    );
}

#[test]
fn backup_includes_uncheckpointed_v1_writes_and_upgrades_only_the_copy() {
    let root = tempfile::tempdir().unwrap();
    let mut db = Connection::open(root.path().join("irminsul.sqlite3")).unwrap();
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
        .unwrap();
    db.execute_batch(include_str!("../src/schema.sql")).unwrap();
    let payload = record();
    let saved = store::record(&mut db, "local", serde_json::from_value(payload).unwrap()).unwrap();
    let backup = cli(root.path(), &["backup"], None).unwrap();
    let file = backup["backup"].as_str().unwrap();
    cli(root.path(), &["restore", file, "copy", "local"], None).unwrap();
    assert_eq!(cli(root.path(), &["check"], None).unwrap()["schema"], 1);
    let dir = root.path().join("copy");
    assert_eq!(cli(&dir, &["check"], None).unwrap()["schema"], 3);
    let changes = cli(&dir, &["changes", "--since-last-dream"], None).unwrap();
    assert_eq!(changes["changes"][0]["id"], saved["id"]);
    assert_eq!(
        cli(&dir, &["search", "白いカメラ"], None).unwrap()["records"][0]["id"],
        saved["id"]
    );
}

#[test]
fn failed_reads_and_invalid_restore_do_not_create_a_database() {
    let root = tempfile::tempdir().unwrap();
    assert!(cli(root.path(), &["stats"], None).is_err());
    assert!(!root.path().join("irminsul.sqlite3").exists());
    std::fs::write(root.path().join("bad"), "broken").unwrap();
    assert!(cli(root.path(), &["restore", "bad", "copy", "local"], None).is_err());
    assert!(!root.path().join("copy").exists());
}

#[test]
fn missing_revision_trigger_fails_check_and_backup() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let db = Connection::open(dir.join("irminsul.sqlite3")).unwrap();
    db.execute_batch("DROP TRIGGER dream_revision").unwrap();
    assert!(cli(&dir, &["check"], None).is_err());
    assert!(cli(&dir, &["backup"], None).is_err());
    assert_eq!(std::fs::read_dir(dir.join("backups")).unwrap().count(), 0);
}

#[test]
fn pages_cannot_skip_unseen_changes() {
    let mut db = Connection::open_in_memory().unwrap();
    store::migrate(&mut db).unwrap();
    for _ in 0..101 {
        store::record(&mut db, "local", serde_json::from_value(record()).unwrap()).unwrap();
    }
    assert_eq!(dreaming::changes(&db).unwrap()["through"], 100);
    assert!(dreaming::finish(&mut db, "local", 0, 101).is_err());
    dreaming::finish(&mut db, "local", 0, 100).unwrap();
    let next = dreaming::changes(&db).unwrap();
    assert_eq!(next["after"], 100);
    assert_eq!(next["changes"][0]["seq"], 101);
}

#[test]
fn published_wiki_is_searchable_restorable_and_separate_from_working_files() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let cmd = |args: &[&str]| cli(&dir, args, None).unwrap();
    let publish = |page: &Value| cli(&dir, &["wiki-publish"], Some(page));
    let saved = cli(&dir, &["record"], Some(&record())).unwrap();
    let source = json!({"id":saved["id"],"version":1});
    let mut page = json!({"topic":"camera-a","markdown":"# 旅行機材\nＡＢＣ-123 の装備","sources":[source],
        "questions":["持ち出す日は未定"]});
    std::fs::write(dir.join("wiki/draft.md"), "未公開の下書き").unwrap();
    assert_eq!(cmd(&["wiki-index"])["pages"][0]["state"], "missing");
    publish(&page).unwrap();
    assert_eq!(
        cmd(&["wiki-index"])["pages"][0],
        json!({"topic":"camera-a","title":"旅行機材","state":"current"})
    );
    for query in ["旅行", "abc-123", "持ち出す日"] {
        let result = cmd(&["search", query]);
        assert_eq!(result["records"], json!([]));
        assert_eq!(result["wiki"][0]["markdown"], page["markdown"]);
        assert_eq!(result["wiki"][0]["questions"], page["questions"]);
    }
    assert_eq!(cmd(&["search", "未公開"])["wiki"], json!([]));
    assert_eq!(cmd(&["inspect", "旅行機材"])["wiki"], json!([]));
    assert_eq!(
        cmd(&["inspect", "前のカメラ"])["wiki"][0]["sources"],
        json!([source])
    );
    assert_eq!(
        cmd(&["inspect", saved["id"].as_str().unwrap()])["wiki"][0]["state"],
        "current"
    );
    assert!(
        cmd(&["inspect", "camera-a", "--history"])
            .get("wiki")
            .is_none()
    );
    assert!(
        cmd(&["search", "旅行", "--at", "2025-02-01T00:00:00Z"])
            .get("wiki")
            .is_none()
    );

    for invalid in [
        json!([]),
        json!([source, source]),
        json!([{"id":saved["id"],"version":10}]),
        json!([{"id":Uuid::new_v4(),"version":1}]),
    ] {
        let mut bad = page.clone();
        bad["sources"] = invalid;
        bad["markdown"] = json!("置換失敗");
        assert!(publish(&bad).is_err());
    }
    assert_eq!(
        cmd(&["search", "旅行機材"])["wiki"][0]["markdown"],
        page["markdown"]
    );
    page["markdown"] = json!("# 散歩道具");
    page["questions"] = json!([]);
    publish(&page).unwrap();
    assert_eq!(cmd(&["search", "旅行機材"])["wiki"], json!([]));
    assert_eq!(cmd(&["stats"])["pending_changes"], 1);
    let backup = cmd(&["backup"]);
    cli(
        root.path(),
        &[
            "restore",
            backup["backup"].as_str().unwrap(),
            "copy",
            "local",
        ],
        None,
    )
    .unwrap();
    let restored = cli(&root.path().join("copy"), &["search", "散歩道具"], None).unwrap();
    assert_eq!(restored["wiki"][0]["markdown"], page["markdown"]);
    cmd(&["wiki-unpublish", "camera-a"]);
    assert_eq!(cmd(&["search", "散歩道具"])["wiki"], json!([]));
    assert_eq!(
        cmd(&["inspect", "camera-a"])["records"][0]["id"],
        saved["id"]
    );
}

#[test]
fn schema_two_migration_retains_dream_position_and_lists_unpublished_topics() {
    let root = tempfile::tempdir().unwrap();
    let mut db = Connection::open(root.path().join("irminsul.sqlite3")).unwrap();
    db.execute_batch(include_str!("../src/schema.sql")).unwrap();
    db.execute_batch(include_str!("../src/dreaming.sql"))
        .unwrap();
    store::record(&mut db, "a", serde_json::from_value(record()).unwrap()).unwrap();
    dreaming::finish(&mut db, "a", 0, 1).unwrap();
    let file = cli(root.path(), &["backup"], None).unwrap();
    cli(
        root.path(),
        &["restore", file["backup"].as_str().unwrap(), "new", "local"],
        None,
    )
    .unwrap();
    let dir = root.path().join("new");
    assert_eq!(cli(&dir, &["stats"], None).unwrap()["last_dream"], 1);
    assert_eq!(
        cli(&dir, &["wiki-index"], None).unwrap()["pages"][0]["state"],
        "missing"
    );
    assert_eq!(cli(root.path(), &["check"], None).unwrap()["schema"], 2);
}

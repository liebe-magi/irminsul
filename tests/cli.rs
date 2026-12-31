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

const DROP_VOCABULARY: &str = "DROP TRIGGER clear_article_check; DROP TABLE article_checks;
    DROP TABLE article_decisions; DROP TABLE vocabulary_progress; DROP TABLE kind_names;
    DROP VIEW latest_kinds; DROP TABLE kind_versions;
    DROP INDEX relations_by_kind; DROP INDEX relations_by_pair; PRAGMA user_version=10;";

fn definition() -> Value {
    json!({"meaning":"A と B の関係を示す","from_role":"利用側","to_role":"対象","distinction":"試験用の定義"})
}

fn vocabulary_case(dir: &Path) -> Value {
    let send = |cmd: &str, v: Value| cli(dir, &[cmd], Some(&v)).unwrap();
    let [a, b] = ["service", "server"]
        .map(|name| send("entity-edit", json!({"op":"create","name":name}))["id"].clone());
    let record = send(
        "record",
        json!({"request_id":Uuid::new_v4(),"entity_ids":[a,b],
        "valid_from":"2025-01-01T00:00:00Z","fact":{"text":"架空のサービス構成","source":{"kind":"statement","reference":"試験"}}}),
    );
    json!({"op":"create","define_kind":definition(),"relation":{"from":a,"to":b,"kind":"runs_on",
        "basis":"stated","sources":[{"id":record["id"],"version":1}]}})
}

#[test]
fn vocabulary_atomic_creation_search_and_alias_rules() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let mut req = vocabulary_case(&dir);
    let read = |args: &[&str]| cli(&dir, args, None).unwrap();
    let write = |q: &Value| cli(&dir, &["relation-edit"], Some(q));
    let edit = |q: Value| cli(&dir, &["relation-kind-edit"], Some(&q));
    let before = changes(&dir);
    req["relation"]["sources"][0]["version"] = json!(2);
    assert_eq!(write(&req).unwrap_err(), "version_conflict");
    assert_eq!(read(&["relation-kinds"])["items"], json!([]));
    req["relation"]["sources"][0]["version"] = json!(1);
    for name in ["runs-on", "runs__on", "_runs", "runs_", "run 1"] {
        req["relation"]["kind"] = json!(name);
        assert_eq!(write(&req).unwrap_err(), "invalid_input");
    }
    req["relation"]["kind"] = json!(" ＲＵＮＳ_ON ");
    std::thread::scope(|s| {
        let first = s.spawn(|| write(&req));
        let second = write(&req);
        let results = [first.join().unwrap(), second];
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        assert!(
            results
                .iter()
                .any(|r| matches!(r,Err(err) if err.starts_with("kind_name_conflict")))
        );
    });
    for kind in ["use", "use_a", "use_b", "use_c", "use_d", "use_e"] {
        req["relation"]["kind"] = json!(kind);
        write(&req).unwrap();
    }
    let update = json!({"kind":"runs_on","version":1,"aliases":[" ＵＳＥ_host ","稼働"],"reason":"同じ向き"});
    assert_eq!(edit(update.clone()).unwrap()["version"], 2);
    assert_eq!(edit(update).unwrap_err(), "version_conflict");
    assert_eq!(
        edit(json!({"kind":"runs_on","version":2,"aliases":["稼働","use_host"],"reason":"再送"}))
            .unwrap_err(),
        "duplicate_claim"
    );
    for aliases in [json!(["use_host"]), json!(["RUNS_ON"]), json!(["x", "Ｘ"])] {
        assert!(
            edit(json!({"kind":"use","version":1,"aliases":aliases,"reason":"衝突"}))
                .unwrap_err()
                .starts_with("kind_name_conflict")
        );
    }
    let hits = read(&["relation-kinds", "--query", "use"]);
    assert_eq!(hits["items"].as_array().unwrap().len(), 5);
    assert_eq!(hits["items"][0]["kind"], "use");
    assert_eq!(hits["more"], true);
    assert_eq!(
        read(&["relation-kinds", "--query", "use", "--offset", "5"])["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        read(&["relation-kinds", "--query", "ＵＳＥ_HOST"])["items"][0]["kind"],
        "runs_on"
    );
    assert_eq!(read(&["relation-kinds", "--query", "利用側"])["more"], true);
    assert_eq!(
        read(&["relation-kinds", "--kind", "稼働", "--history"])["items"][1]["version"],
        1
    );
    req.as_object_mut().unwrap().remove("define_kind");
    req["relation"]["kind"] = json!("run");
    assert!(write(&req).unwrap_err().contains("runs_on"));
    req["relation"]["kind"] = json!("稼働");
    assert_eq!(write(&req).unwrap_err(), "duplicate_claim");
    req["relation"]["basis"] = json!("planned");
    write(&req).unwrap();
    let list = read(&["relation-kinds", "--limit", "1"]);
    assert_eq!(
        list["items"][0]["by_basis"],
        json!({"stated":1,"planned":1})
    );
    assert_eq!(list["items"][0]["by_state"]["verified"], 2);
    let first = read(&["relation-index", "--kind", "稼働", "--limit", "1"]);
    assert_eq!(first["more"], true);
    assert_eq!(first["relations"][0]["kind"], "runs_on");
    assert_ne!(
        first["relations"][0]["id"],
        read(&[
            "relation-index",
            "--kind",
            "runs_on",
            "--limit",
            "1",
            "--offset",
            "1"
        ])["relations"][0]["id"]
    );
    assert_eq!(before, changes(&dir));
    let initial = read(&["relation-kinds", "--kind", "稼働"])["examples"][0]["id"].clone();
    for name in ["use_a", "use_b", "use_c"] {
        let id = read(&["relation-kinds", "--kind", name])["examples"][0]["id"].clone();
        let mut rel = req["relation"].clone();
        rel["basis"] = json!("inference");
        rel["reason"] = json!("試験");
        // 用例には別の根拠を使う。
        let memory=cli(&dir,&["record"],Some(&json!({"request_id":Uuid::new_v4(),
            "entity_ids":[rel["from"],rel["to"]],"fact":{"text":name,"source":{"kind":"statement","reference":"試験"}}}))).unwrap();
        rel["sources"] = json!([{"id":memory["id"],"version":1}]);
        write(&json!({"op":"replace","id":id,"version":1,"relation":rel})).unwrap();
    }
    let examples = read(&["relation-kinds", "--kind", "runs_on"])["examples"].clone();
    assert_eq!(examples.as_array().unwrap().len(), 3);
    assert_eq!(examples[0]["id"], initial);
    assert_eq!(
        read(&["relation-index", "--id", initial.as_str().unwrap()])["relations"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(read(&["check", "--full"])["integrity"], "ok");
}

#[test]
fn vocabulary_migration_preserves_lookup_and_pinned_sections() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "old", "editor"], None).unwrap();
    let dir = root.path().join("old");
    let mut req = vocabulary_case(&dir);
    let send = |cmd: &str, q: &Value| cli(&dir, &[cmd], Some(q)).unwrap();
    let original = send("relation-edit", &req);
    let doc = send(
        "wiki-edit",
        &json!({"pages":[{"version":0,"title":"実行環境","sections":[
        {"version":0,"markdown":"説明","relations":[original]}]}]}),
    );
    let page = doc["pages"][0]["id"].as_str().unwrap();
    req["relation"]["kind"] = json!("uses");
    let target = send("relation-edit", &req);
    req["relation"]["basis"] = json!("planned");
    req["relation"]["kind"] = json!("connects_to");
    send("relation-edit", &req);
    finish_changes(&dir, &changes(&dir)).unwrap();
    let lookup = |d: &Path| {
        let at = cli(
            d,
            &["inspect", "service", "--at", "2026-01-01T00:00:00Z"],
            None,
        )
        .unwrap();
        json!([
            at["relations"],
            at["plans"],
            cli(d, &["relation-index", "--history"], None).unwrap(),
            cli(d, &["inspect", page], None).unwrap()["wiki"],
            changes(d)
        ])
    };
    let before = lookup(&dir);
    Connection::open(dir.join("irminsul.sqlite3"))
        .unwrap()
        .execute_batch(DROP_VOCABULARY)
        .unwrap();
    let backup = cli(&dir, &["backup"], None).unwrap();
    cli(
        root.path(),
        &[
            "restore",
            backup["backup"].as_str().unwrap(),
            "copy",
            "editor",
        ],
        None,
    )
    .unwrap();
    let copy = root.path().join("copy");
    let read = |args: &[&str]| cli(&copy, args, None).unwrap();
    assert_eq!(read(&["check", "--full"])["schema"], 12);
    assert_eq!(lookup(&copy), before);
    let inventory = read(&["relation-kinds"]);
    assert_eq!(inventory["items"].as_array().unwrap().len(), 3);
    assert!(
        inventory["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["status"] == "unreviewed")
    );
    req.as_object_mut().unwrap().remove("define_kind");
    assert!(
        cli(&copy, &["relation-edit"], Some(&req))
            .unwrap_err()
            .contains("unreviewed")
    );
    let edit = |q: Value| cli(&copy, &["relation-kind-edit"], Some(&q)).unwrap();
    for name in ["runs_on", "uses"] {
        edit(
            json!({"kind":name,"version":1,"status":"active","definition":definition(),"reason":"原文照合"}),
        );
    }
    edit(json!({"kind":"runs_on","version":2,"aliases":["稼働"],"reason":"表記"}));
    let impact = read(&[
        "relation-index",
        "--kind",
        "稼働",
        "--impact",
        "--target",
        "uses",
    ]);
    assert_eq!(impact["relations"][0]["duplicates"][0], target);
    assert_eq!(impact["relations"][0]["wiki_sections"][0]["page_id"], page);
    edit(
        json!({"kind":"runs_on","version":3,"status":"retired","successor":"uses","reason":"統合試験"}),
    );
    assert_eq!(lookup(&copy), before);
    req["relation"]["kind"] = json!("稼働");
    assert!(
        cli(&copy, &["relation-edit"], Some(&req))
            .unwrap_err()
            .contains("retired")
    );
    let mut replacement = json!({"op":"replace","id":original["id"],"version":1,"relation":req["relation"],"define_kind":definition()});
    replacement["relation"]["kind"] = json!("backs_up_to");
    replacement["relation"]["basis"] = json!("stated");
    cli(&copy, &["relation-edit"], Some(&replacement)).unwrap();
    assert_ne!(lookup(&copy)[3], before[3]);
    let source = req["relation"]["sources"][0]["id"].as_str().unwrap();
    read(&["forget", source, "--reason", "試験", "--yes"]);
    assert_eq!(
        read(&["relation-kinds", "--kind", "backs_up_to"])["examples"],
        json!([])
    );
    assert_eq!(read(&["dream-review", "vocabulary"])["samples"], json!([]));
    assert_eq!(read(&["check", "--full"])["integrity"], "ok");
}

#[test]
fn vocabulary_review_is_bounded_resumable_and_independent() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let mut req = vocabulary_case(&dir);
    finish_changes(&dir, &changes(&dir)).unwrap();
    let read = |args: &[&str]| cli(&dir, args, None).unwrap();
    let review = || read(&["dream-review", "vocabulary"]);
    let finish = |batch: &Value| {
        cli(
            &dir,
            &[
                "finish-review",
                "vocabulary",
                batch["token"].as_str().unwrap(),
            ],
            None,
        )
    };
    assert!(review()["token"].is_null());
    let daily = changes(&dir);
    for name in ["one", "two", "three", "four"] {
        req["relation"]["kind"] = json!(name);
        cli(&dir, &["relation-edit"], Some(&req)).unwrap();
    }
    let first = review();
    let structure = read(&["dream-review", "structure"]);
    assert_eq!(first, review());
    assert_eq!(first["samples"].as_array().unwrap().len(), 3);
    for version in 1..=26 {
        cli(&dir,&["relation-kind-edit"],Some(&json!({"kind":"one","version":version,"aliases":[format!("名称{version}")],"reason":"表記更新"}))).unwrap();
    }
    assert_eq!(finish(&first).unwrap()["complete"], false);
    assert_eq!(finish(&first).unwrap_err(), "version_conflict");
    let second = review();
    assert_eq!(second["after"], first["through"]);
    assert_eq!(second["items"].as_array().unwrap().len(), 25);
    assert_eq!(second["remaining"], 1);
    assert_ne!(first["samples"][0]["kind"], second["samples"][0]["kind"]);
    let backup = read(&["backup"]);
    cli(
        root.path(),
        &[
            "restore",
            backup["backup"].as_str().unwrap(),
            "copy",
            "editor",
        ],
        None,
    )
    .unwrap();
    assert_eq!(
        cli(
            &root.path().join("copy"),
            &["dream-review", "vocabulary"],
            None
        )
        .unwrap(),
        second
    );
    finish(&second).unwrap();
    let last = review();
    assert_eq!(last["items"][0]["version"], 27);
    assert_eq!(finish(&last).unwrap()["complete"], true);
    let sample = review();
    assert_eq!(sample["items"], json!([]));
    assert_eq!(daily, changes(&dir));
    assert_eq!(structure, read(&["dream-review", "structure"]));
    cli(
        &dir,
        &["relation-edit"],
        Some(&json!({"op":"retract","id":sample["samples"][0]["id"],"version":1,"reason":"誤り"})),
    )
    .unwrap();
    assert_eq!(finish(&sample).unwrap_err(), "version_conflict");
}

fn changes(dir: &Path) -> Value {
    cli(dir, &["changes", "--since-last-dream"], None).unwrap()
}

fn finish_changes(dir: &Path, batch: &Value) -> Result<Value, String> {
    cli(
        dir,
        &[
            "finish-dream",
            &batch["after"].to_string(),
            &batch["through"].to_string(),
            batch["token"].as_str().unwrap(),
        ],
        None,
    )
}

fn record() -> Value {
    json!({"request_id":Uuid::new_v4(),"topic":"camera-a","aliases":["前のカメラ"],
        "valid_from":"2025-01-01T00:00:00Z",
        "fact":{"text":"白いカメラ","source":{"kind":"document","reference":"台帳 #1"}}})
}

#[test]
fn installed_dreaming_examples_preserve_the_observation_time_on_correction() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let skill =
        std::fs::read_to_string(dir.join(".agents/skills/irminsul-dreaming/SKILL.md")).unwrap();
    let mut examples = skill
        .split("```json")
        .skip(1)
        .map(|block| serde_json::from_str::<Value>(block.split_once("```").unwrap().0).unwrap())
        .filter(|input| input.get("request_id").is_some());
    let mut owner = examples.next().unwrap();
    let mut sighting = examples.next().unwrap();
    let mut correction = examples.next().unwrap();

    // ID だけを試験環境のものに差し替え、資料と記録の版は掲載値で検査する。
    let note = dir.join("sources/gear.md");
    let register = |place: &str| {
        std::fs::write(&note, format!("所有欄：8月1日から所有\n巡回欄：{place}")).unwrap();
        cli(&dir, &["source-register", "gear.md"], None).unwrap()
    };
    let doc = register("西桟橋の作業台");
    let example_id = owner["fact"]["source"]["document"]["id"].clone();
    Uuid::parse_str(example_id.as_str().unwrap()).unwrap();
    for fact in [
        &mut owner["fact"],
        &mut sighting["fact"],
        &mut correction["revision"]["correct"]["replacement"],
    ] {
        assert_eq!(fact["source"]["document"]["id"], example_id);
        fact["source"]["document"]["id"] = doc["id"].clone();
    }
    let state = cli(&dir, &["record"], Some(&owner)).unwrap();
    let event = cli(&dir, &["record"], Some(&sighting)).unwrap();
    let at = |time: &str| {
        cli(&dir, &["inspect", "recorder-r36", "--at", time], None).unwrap()["records"].take()
    };
    let instant = "2025-09-14T16:25:00+09:00";
    let later = "2025-09-14T16:25:01+09:00";
    let before = at(instant);
    assert_eq!(before[0]["time_match"], "interval");
    assert_eq!(before[1]["time_match"], "occurrence");
    assert_eq!(at(later), json!([before[0]]));

    register("東防波堤のベンチに訂正");
    Uuid::parse_str(correction["id"].as_str().unwrap()).unwrap();
    correction["id"] = event["id"].clone();
    let result = cli(&dir, &["correct"], Some(&correction)).unwrap();
    let after = at(instant);
    assert_eq!(after.as_array().unwrap().len(), 2);
    assert_eq!(after[0]["id"], state["id"]);
    assert_eq!(after[1]["id"], result["new"]["id"]);
    assert_eq!(after[1]["time_match"], "occurrence");
    assert_eq!(at(later), json!([after[0]]));
}

#[test]
fn daily_dream_rejects_stale_batch_after_forgetting_tail_or_interior() {
    for forget_tail in [true, false] {
        let root = tempfile::tempdir().unwrap();
        cli(root.path(), &["init", "tree", "local"], None).unwrap();
        let dir = root.path().join("tree");
        let first = cli(&dir, &["record"], Some(&record())).unwrap();
        let last = cli(&dir, &["record"], Some(&record())).unwrap();
        let stale = changes(&dir);
        assert_eq!(stale["through"], 2);
        let removed = if forget_tail { last } else { first };
        cli(
            &dir,
            &[
                "forget",
                removed["id"].as_str().unwrap(),
                "--reason",
                "試験",
                "--yes",
            ],
            None,
        )
        .unwrap();
        let mut replacement = record();
        replacement["fact"]["text"] = json!("別の記録");
        let added = cli(&dir, &["record"], Some(&replacement)).unwrap();
        assert_eq!(
            finish_changes(&dir, &stale).unwrap_err(),
            "version_conflict"
        );
        let current = changes(&dir);
        assert_eq!(current["after"], 0);
        assert_eq!(current["through"], 3);
        assert_eq!(current["changes"][1]["id"], added["id"]);
        assert_eq!(finish_changes(&dir, &current).unwrap()["last_dream"], 3);
        assert!(changes(&dir).get("token").is_none());
    }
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
    finish_changes(&dir, &before).unwrap();
    assert_eq!(
        finish_changes(&dir, &before).unwrap_err(),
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
    finish_changes(&dir, &pending).unwrap();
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
    assert_eq!(
        cli(&dir, &["check"], None).unwrap()["schema"],
        store::SCHEMA
    );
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
    let batch = dreaming::changes(&db).unwrap();
    assert!(dreaming::finish(&mut db, "local", 0, 101, batch["token"].as_str().unwrap()).is_err());
    dreaming::finish(&mut db, "local", 0, 100, batch["token"].as_str().unwrap()).unwrap();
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
        json!({"topic":"camera-a","title":"旅行機材","state":"current","content_state":"current",
            "editorial":null,"review":{"counts":{"unreviewed":0,"needs_update":0,"deferred":0,"excluded":0},
                "previous_counts":{"needs_update":0,"deferred":0}}})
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
    let batch = dreaming::changes(&db).unwrap();
    dreaming::finish(&mut db, "a", 0, 1, batch["token"].as_str().unwrap()).unwrap();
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

#[test]
fn document_review_tracks_verified_versions_and_does_not_reimport_claims() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let cmd = |args: &[&str]| cli(&dir, args, None).unwrap();
    let path = dir.join("sources/機器.md");
    std::fs::write(&path, "# 機器\n白いカメラ").unwrap();
    assert_eq!(cmd(&["source-index"])["sources"], json!([]));
    let register = || cmd(&["source-register", "機器.md"]);
    let doc = register();
    let id = doc["id"].as_str().unwrap();
    assert_eq!(doc["version"], 1);
    assert_eq!(register()["changed"], false);
    assert_eq!(cmd(&["stats"])["pending_sources"], 1);
    assert_eq!(cmd(&["stats"])["pending_changes"], 0);
    assert_eq!(
        cmd(&["source-read", id, "1"])["markdown"],
        "# 機器\n白いカメラ"
    );
    let mut payload = record();
    payload["fact"]["source"]["document"] = json!({"id":id,"version":1});
    let saved = cli(&dir, &["record"], Some(&payload)).unwrap();
    cmd(&["source-finish", id, "1"]);
    assert_eq!(register()["version"], 1);
    assert_eq!(cmd(&["stats"])["pending_sources"], 0);
    assert_eq!(cmd(&["stats"])["pending_changes"], 1);
    std::fs::write(&path, "# 機器\n別のカメラと取り違えた").unwrap();
    assert_eq!(
        cmd(&["source-index", "--verify"])["sources"][0]["file"],
        "changed"
    );
    for op in ["source-read", "source-finish"] {
        assert_eq!(
            cli(&dir, &[op, id, "1"], None).unwrap_err(),
            "source_hash_mismatch"
        );
    }
    let updated = register();
    assert_eq!(updated["id"], id);
    assert_eq!(updated["version"], 2);
    assert_ne!(updated["sha256"], doc["sha256"]);
    assert_eq!(
        cli(&dir, &["source-finish", id, "1"], None).unwrap_err(),
        "version_conflict"
    );
    assert_eq!(cli(&dir, &["record"], Some(&payload)).unwrap(), saved);
    payload["request_id"] = json!(Uuid::new_v4());
    assert_eq!(
        cli(&dir, &["record"], Some(&payload)).unwrap_err(),
        "version_conflict"
    );
    let mut retract = json!({"request_id":Uuid::new_v4(),"id":saved["id"],"version":1,
        "reason":"取り違え","revision":{"retract":{"source":payload["fact"]["source"]}}});
    assert_eq!(
        cli(&dir, &["correct"], Some(&retract)).unwrap_err(),
        "version_conflict"
    );
    retract["revision"]["retract"]["source"]["document"]["version"] = json!(2);
    cli(&dir, &["correct"], Some(&retract)).unwrap();
    payload["fact"]["source"]["document"]["version"] = json!(2);
    assert_eq!(
        cli(&dir, &["record"], Some(&payload)).unwrap_err(),
        "duplicate_claim"
    );
    assert_eq!(cmd(&["stats"])["records"], 1);
    assert_eq!(cmd(&["inspect", "camera-a"])["records"], json!([]));
    finish_changes(&dir, &changes(&dir)).unwrap();
    assert_eq!(cmd(&["stats"])["pending_sources"], 1);
    cmd(&["source-finish", id, "2"]);
    let info = cmd(&["source-inspect", id]);
    assert_eq!(info["links"].as_array().unwrap().len(), 2);
    assert_eq!(info["links"][0]["memory_id"], saved["id"]);
    assert_eq!(info["links"][1]["document_version"], 2);
    assert_eq!(info["versions"][0]["reviewed_by"], "local");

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
    let copy = root.path().join("copy");
    assert_eq!(cli(&copy, &["source-inspect", id], None).unwrap(), info);
    assert_eq!(
        cli(&copy, &["source-index", "--verify"], None).unwrap()["sources"][0]["file"],
        "unavailable"
    );
    assert!(cli(&copy, &["source-read", id, "2"], None).is_err());
    let new_path = copy.join("sources/archive");
    std::fs::create_dir(&new_path).unwrap();
    std::fs::write(new_path.join("note.md"), "別の資料").unwrap();
    let relocate = ["source-relocate", id, "2", "archive/note.md"];
    assert_eq!(
        cli(&copy, &relocate, None).unwrap_err(),
        "source_hash_mismatch"
    );
    std::fs::copy(path, new_path.join("note.md")).unwrap();
    cli(&copy, &relocate, None).unwrap();
    assert_eq!(
        cli(&copy, &["source-read", id, "2"], None).unwrap()["sha256"],
        updated["sha256"]
    );
    assert_eq!(
        cli(&copy, &["source-inspect", id], None).unwrap()["links"],
        info["links"]
    );
}

#[test]
fn only_explicit_local_files_can_be_registered_and_only_markdown_is_read() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let sources = dir.join("sources");
    std::fs::write(dir.join("private.md"), "範囲外").unwrap();
    std::os::unix::fs::symlink("../private.md", sources.join("link.md")).unwrap();
    std::os::unix::fs::symlink("..", sources.join("outside")).unwrap();
    for key in [
        "/etc/hosts",
        "../private.md",
        "link.md",
        "outside/private.md",
        ".",
        "",
    ] {
        assert!(cli(&dir, &["source-register", key], None).is_err(), "{key}");
    }
    std::fs::write(sources.join("sample.pdf"), [0, 1, 2, 255]).unwrap();
    let doc = cli(&dir, &["source-register", "sample.pdf"], None).unwrap();
    assert!(
        cli(
            &dir,
            &["source-read", doc["id"].as_str().unwrap(), "1"],
            None
        )
        .is_err()
    );
    assert_eq!(
        cli(&dir, &["source-index"], None).unwrap()["sources"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn schema_three_restore_preserves_wiki_and_receipts() {
    let root = tempfile::tempdir().unwrap();
    let mut db = Connection::open(root.path().join("irminsul.sqlite3")).unwrap();
    for schema in [
        include_str!("../src/schema.sql"),
        include_str!("../src/dreaming.sql"),
        include_str!("../src/wiki.sql"),
    ] {
        db.execute_batch(schema).unwrap();
    }
    let payload = record();
    let saved = store::record(
        &mut db,
        "a",
        serde_json::from_value(payload.clone()).unwrap(),
    )
    .unwrap();
    let page = json!({"topic":"camera-a","markdown":"旅の記録","sources":[{"id":saved["id"],"version":1}]});
    irminsul::wiki::publish(&mut db, "a", serde_json::from_value(page).unwrap()).unwrap();
    let snapshot = cli(root.path(), &["backup"], None).unwrap();
    cli(
        root.path(),
        &["restore", snapshot["backup"].as_str().unwrap(), "copy", "a"],
        None,
    )
    .unwrap();
    let copy = root.path().join("copy");
    assert_eq!(
        cli(&copy, &["check"], None).unwrap()["schema"],
        store::SCHEMA
    );
    assert_eq!(cli(&copy, &["record"], Some(&payload)).unwrap(), saved);
    assert_eq!(
        cli(&copy, &["search", "旅"], None).unwrap()["wiki"][0]["markdown"],
        "旅の記録"
    );
    assert_eq!(cli(root.path(), &["check"], None).unwrap()["schema"], 3);
}

#[test]
fn point_observations_match_only_their_instant_while_states_span_time() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let cmd = |args: &[&str]| cli(&dir, args, None).unwrap();
    let file = dir.join("sources/inventory.md");
    std::fs::write(&file, "北棟の棚で2回確認").unwrap();
    let doc = cmd(&["source-register", "inventory.md"]);
    let mut event = record();
    event["valid_from"] = Value::Null;
    event["fact"]["text"] = json!("北棟の棚で確認");
    event["fact"]["source"]["document"] = json!({"id":doc["id"],"version":1});
    event["fact"]["occurred_at"] = json!("2025-05-03T12:00:00.123456789+09:00");
    let first = cli(&dir, &["record"], Some(&event)).unwrap();
    event["request_id"] = json!(Uuid::new_v4());
    event["fact"]["occurred_at"] = json!("2025-05-03T12:01:00+09:00");
    let second = cli(&dir, &["record"], Some(&event)).unwrap();
    event["request_id"] = json!(Uuid::new_v4());
    assert_eq!(
        cli(&dir, &["record"], Some(&event)).unwrap_err(),
        "duplicate_claim"
    );

    let mut state = record();
    state["fact"]["text"] = json!("所有中");
    let owner = cli(&dir, &["record"], Some(&state)).unwrap();
    let mut unknown = record();
    unknown["valid_from"] = Value::Null;
    unknown["fact"]["confirmed_at"] = event["fact"]["occurred_at"].clone();
    let unknown = cli(&dir, &["record"], Some(&unknown)).unwrap();
    assert_eq!(unknown["status"], "current");
    assert_eq!(unknown["temporal_kind"], "unspecified");
    assert_eq!(first["status"], "occurred");
    assert_eq!(first["temporal_kind"], "occurrence");
    assert_eq!(owner["status"], "current");
    assert_eq!(owner["temporal_kind"], "interval");
    let usual = cmd(&["inspect", "前のカメラ"])["records"].take();
    assert_eq!(usual[0]["status"], "occurred");
    assert_eq!(usual[0]["temporal_kind"], "occurrence");
    assert_eq!(usual[2]["status"], "current");
    assert_eq!(usual[2]["temporal_kind"], "interval");
    assert_eq!(usual[3]["status"], "current");
    assert_eq!(usual[3]["temporal_kind"], "unspecified");
    let at = |time: &str| cmd(&["inspect", "前のカメラ", "--at", time])["records"].take();
    let hits = at("2025-05-03T03:00:00.123456789Z");
    assert_eq!(hits.as_array().unwrap().len(), 2);
    assert_eq!(hits[0]["id"], first["id"]);
    assert_eq!(hits[0]["time_match"], "occurrence");
    assert_eq!(hits[1]["time_match"], "interval");
    for instant in [
        "2025-05-03T03:00:00.123456788Z",
        "2025-05-03T03:00:00.123456790Z",
    ] {
        let hits = at(instant);
        assert_eq!(hits.as_array().unwrap().len(), 1);
        assert_eq!(hits[0]["id"], owner["id"]);
    }
    let instant = "2025-05-03T03:01:00.000Z";
    let hits = at(instant);
    assert_eq!(hits.as_array().unwrap().len(), 2);
    assert_eq!(hits[0]["id"], second["id"]);
    let retract = json!({"request_id":Uuid::new_v4(),"id":second["id"],"version":1,
        "reason":"取り違え","revision":{"retract":{"source":{"kind":"statement","reference":"本人"}}}});
    cli(&dir, &["correct"], Some(&retract)).unwrap();
    assert_eq!(
        cmd(&["search", "北棟", "--at", instant])["records"],
        json!([])
    );
    assert_eq!(
        cmd(&["search", "北棟", "--history"])["records"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn pending_editions_follow_wiki_citations_across_topics_until_review() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let cmd = |args: &[&str]| cli(&dir, args, None).unwrap();
    let file = dir.join("sources/gear.md");
    std::fs::write(&file, "白いカメラ").unwrap();
    let register = || cmd(&["source-register", "gear.md"]);
    let doc = register();
    let id = doc["id"].as_str().unwrap();
    let mut item = record();
    item["fact"]["source"]["document"] = json!({"id":id,"version":1});
    let camera = cli(&dir, &["record"], Some(&item)).unwrap();
    let mut trip = record();
    trip["topic"] = json!("trip");
    trip["aliases"] = json!([]);
    trip["fact"]["text"] = json!("旅行に持参");
    let trip = cli(&dir, &["record"], Some(&trip)).unwrap();
    let page = json!({"topic":"trip","markdown":"# 旅の道具\n白い機材",
        "sources":[{"id":camera["id"],"version":1},{"id":trip["id"],"version":1}]});
    cli(&dir, &["wiki-publish"], Some(&page)).unwrap();
    cmd(&["source-finish", id, "1"]);
    let original = cmd(&["search", "旅の道具"]);
    let index = cmd(&["wiki-index"]);
    assert_eq!(original["wiki"][0]["state"], "current");
    std::fs::write(&file, "白いカメラ。備考追記").unwrap();
    register();
    let pending = json!([{"id":id,"cited_version":1,"latest_version":2}]);
    let wiki_only = cmd(&["search", "旅の道具"]);
    assert_eq!(wiki_only["records"], json!([]));
    assert_eq!(wiki_only["wiki"][0]["state"], "pending_review");
    assert_eq!(wiki_only["wiki"][0]["content_state"], "pending_review");
    assert_eq!(wiki_only["wiki"][0]["pending_sources"], pending);
    assert_eq!(wiki_only["wiki"][0]["markdown"], page["markdown"]);
    assert_eq!(cmd(&["wiki-index"])["pages"][1]["state"], "pending_review");
    assert_eq!(
        cmd(&["inspect", "camera-a"])["records"][0]["pending_sources"],
        pending
    );
    assert!(
        cmd(&["inspect", "trip"])["records"][0]
            .get("pending_sources")
            .is_none()
    );
    std::fs::write(&file, "白いカメラ。再追記").unwrap();
    register();
    assert!(cli(&dir, &["source-finish", id, "2"], None).is_err());
    assert_eq!(
        cmd(&["inspect", "trip"])["wiki"][0]["pending_sources"][0]["latest_version"],
        3
    );
    cmd(&["source-finish", id, "3"]);
    assert_eq!(cmd(&["search", "旅の道具"]), original);
    assert_eq!(cmd(&["wiki-index"]), index);
    let reviewed = cmd(&["inspect", "camera-a"]);
    assert!(reviewed["records"][0].get("pending_sources").is_none());
    assert_eq!(
        reviewed["records"][0]["fact"]["source"]["document"]["version"],
        1
    );
}

#[test]
fn backup_supports_external_file_and_directory_targets_without_clobbering() {
    let root = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    cli(&dir, &["record"], Some(&record())).unwrap();

    let file_target = external.path().join("snapshot.sqlite3");
    let res_file = cli(
        &dir,
        &["backup", "--output", file_target.to_str().unwrap()],
        None,
    )
    .unwrap();
    assert_eq!(
        std::path::Path::new(res_file["backup"].as_str().unwrap()),
        file_target.canonicalize().unwrap()
    );
    assert!(
        cli(
            &dir,
            &["backup", "--output", file_target.to_str().unwrap()],
            None
        )
        .is_err()
    );

    let res_dir = cli(
        &dir,
        &["backup", "--output", external.path().to_str().unwrap()],
        None,
    )
    .unwrap();
    let dir_backup = res_dir["backup"].as_str().unwrap();
    assert!(std::path::Path::new(dir_backup).starts_with(external.path().canonicalize().unwrap()));

    let restored = cli(
        root.path(),
        &["restore", dir_backup, "restored", "local"],
        None,
    )
    .unwrap();
    assert!(restored["notes"].as_array().is_some_and(|n| !n.is_empty()));
    assert_eq!(
        cli(&root.path().join("restored"), &["stats"], None).unwrap()["records"],
        1
    );
}

#[test]
fn topic_rename_keeps_old_slug_as_alias_and_migrates_wiki_and_aliases() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let cmd = |args: &[&str]| cli(&dir, args, None).unwrap();

    let saved = cli(&dir, &["record"], Some(&record())).unwrap();
    let page = json!({
        "topic": "camera-a",
        "markdown": "# 旅行カメラ\n旧スラッグから移行",
        "sources": [{"id": saved["id"], "version": 1}]
    });
    cli(&dir, &["wiki-publish"], Some(&page)).unwrap();

    let renamed = cmd(&["topic-rename", "camera-a", "camera-main"]);
    assert_eq!(renamed["old_topic"], "camera-a");
    assert_eq!(renamed["new_topic"], "camera-main");
    assert_eq!(renamed["records"], 1);
    assert_eq!(renamed["wiki_moved"], true);
    assert_eq!(renamed["alias_kept"], "camera-a");

    // 新スラッグ・旧スラッグ（別名）・元の別名のいずれからも記録と Wiki が取れる。
    for key in ["camera-main", "camera-a", "前のカメラ"] {
        let got = cmd(&["inspect", key]);
        assert_eq!(
            got["reference"],
            json!({"kind":"topic","state":"resolved","key":"camera-main"})
        );
        assert_eq!(got["records"][0]["topic"], "camera-main");
        assert_eq!(got["wiki"][0]["topic"], "camera-main");
        assert_eq!(got["wiki"][0]["state"], "current");
    }
    assert_eq!(
        cmd(&["search", "旅行カメラ"])["wiki"][0]["topic"],
        "camera-main"
    );

    // 誤登録した別名だけを削除でき、DB 整合性と FTS 整合性（backup）も保たれる。
    let removed = cmd(&["alias-remove", "前のカメラ", "camera-main"]);
    assert_eq!(removed["removed"], 1);
    assert_eq!(cmd(&["inspect", "前のカメラ"])["records"], json!([]));
    assert_eq!(
        cmd(&["inspect", "camera-a"])["records"][0]["topic"],
        "camera-main"
    );

    // 他トピックの別名（camera-a）と同じ名前への改名は Conflict で拒否する。
    let mut other = record();
    other["topic"] = json!("camera-sub");
    other["aliases"] = json!(["共通愛称"]);
    cli(&dir, &["record"], Some(&other)).unwrap();
    assert_eq!(
        cli(&dir, &["topic-rename", "camera-sub", "camera-a"], None).unwrap_err(),
        "version_conflict"
    );

    // 複数トピックが共有する別名を持つトピックの改名では ambiguous_aliases を通知する。
    let mut third = record();
    third["topic"] = json!("camera-third");
    third["aliases"] = json!(["共通愛称"]);
    cli(&dir, &["record"], Some(&third)).unwrap();
    let renamed_sub = cmd(&["topic-rename", "camera-sub", "camera-backup"]);
    assert_eq!(renamed_sub["ambiguous_aliases"], json!(["共通愛称"]));

    assert_eq!(cmd(&["check"])["integrity"], "ok");
    let full = cmd(&["check", "--full"]);
    assert_eq!(full["integrity"], "ok");
    assert_eq!(full["fts_verified"], true);
    cmd(&["backup"]);
}

#[test]
fn dreaming_lock_blocks_concurrent_runs_and_stats_counts_wiki_states() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let cmd = |args: &[&str]| cli(&dir, args, None).unwrap();

    // TTL の範囲外（0・負数・極端な巨大値）はパニックせずエラーになる。
    for bad_ttl in ["0", "-1", "604801", "10000000000000"] {
        assert!(
            cli(&dir, &["dream-lock", "--ttl", bad_ttl], None).is_err(),
            "ttl {bad_ttl} must be rejected"
        );
    }

    let lock = cmd(&["dream-lock"]);
    let token = lock["token"].as_str().unwrap();
    // ロックファイルが 0600 権限で作成されていることを検証する。
    let lock_path = dir.join("dreaming/lock.json");
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&lock_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "dreaming/lock.json must be 0600");
    }
    let conflict_err = cli(&dir, &["dream-lock"], None).unwrap_err();
    assert!(conflict_err.contains("dreaming_locked"), "{conflict_err}");
    assert!(
        !conflict_err.contains(token),
        "lock conflict error must not leak token: {conflict_err}"
    );
    // --renew で期限を延長でき、誤トークンは拒否される。
    let renewed = cmd(&["dream-lock", "--renew", token, "--ttl", "3600"]);
    assert_eq!(renewed["renewed"], true);
    assert_eq!(
        cli(&dir, &["dream-lock", "--renew", "wrong-token"], None).unwrap_err(),
        "version_conflict"
    );
    assert_eq!(
        cli(&dir, &["dream-unlock", "wrong-token"], None).unwrap_err(),
        "version_conflict"
    );
    // 有効期限内のロックに対する素の --force は拒否される。
    assert!(
        cli(&dir, &["dream-unlock", "--force"], None)
            .unwrap_err()
            .contains("dreaming_lock_active")
    );
    // --force --allow-active で緊急解放できる。
    let forced_active = cmd(&["dream-unlock", "--force", "--allow-active"]);
    assert_eq!(forced_active["unlocked"], true);
    assert_eq!(forced_active["forced_active"], true);
    assert_eq!(cmd(&["dream-unlock", token])["unlocked"], false);

    // 失効済みロックへの --renew は dreaming_lock_expired で拒否され、次回 dream-lock で回収される。
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&lock_path)
            .unwrap();
        write!(
            f,
            r#"{{"token":"old-tok","actor":"prev-agent","pid":1,"acquired_at":"2020-01-01T00:00:00Z","expires_at":"2020-01-01T00:30:00Z"}}"#
        )
        .unwrap();
    }
    assert!(
        cli(&dir, &["dream-lock", "--renew", "old-tok"], None)
            .unwrap_err()
            .contains("dreaming_lock_expired")
    );
    let reacquired = cmd(&["dream-lock"]);
    assert_eq!(reacquired["reclaimed"], true);
    assert_eq!(reacquired["previous_actor"], "prev-agent");
    cmd(&["dream-unlock", reacquired["token"].as_str().unwrap()]);

    // acquired_at から 24 時間を超える --renew は上限で拒否される。
    {
        use std::os::unix::fs::OpenOptionsExt;
        let old_acquired = (chrono::Utc::now() - chrono::Duration::hours(25)).to_rfc3339();
        let still_active = (chrono::Utc::now() + chrono::Duration::minutes(10)).to_rfc3339();
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&lock_path)
            .unwrap();
        write!(
            f,
            r#"{{"token":"long-tok","actor":"prev-agent","pid":1,"acquired_at":"{old_acquired}","expires_at":"{still_active}"}}"#
        )
        .unwrap();
    }
    assert!(
        cli(&dir, &["dream-lock", "--renew", "long-tok"], None)
            .unwrap_err()
            .contains("dreaming_lock_max_duration_exceeded")
    );
    cmd(&["dream-unlock", "long-tok"]);

    // 権限不備（0644）のロックファイルは corrupted と区別して unreadable / chmod 600 を案内する。
    {
        use std::os::unix::fs::PermissionsExt;
        let valid_exp = (chrono::Utc::now() + chrono::Duration::minutes(10)).to_rfc3339();
        let now_str = chrono::Utc::now().to_rfc3339();
        std::fs::write(
            &lock_path,
            format!(
                r#"{{"token":"perm-tok","actor":"prev-agent","pid":1,"acquired_at":"{now_str}","expires_at":"{valid_exp}"}}"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    let perm_err = cli(&dir, &["dream-lock"], None).unwrap_err();
    assert!(perm_err.contains("unreadable"), "{perm_err}");
    assert!(perm_err.contains("chmod 600"), "{perm_err}");
    assert!(!perm_err.contains("corrupted"), "{perm_err}");
    assert!(
        cli(&dir, &["dream-lock", "--renew", "perm-tok"], None)
            .unwrap_err()
            .contains("dreaming_lock_unreadable")
    );
    let perm_recovered = cmd(&["dream-unlock", "--force"]);
    assert_eq!(perm_recovered["unlocked"], true);
    assert_eq!(perm_recovered["unreadable"], true);

    // 旧形式（expires_at なしの過去 acquired_at）も既定 TTL から失効推定して回収できる。
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&lock_path)
            .unwrap();
        write!(
            f,
            r#"{{"token":"legacy-tok","actor":"legacy-agent","pid":1,"acquired_at":"2020-01-01T00:00:00Z"}}"#
        )
        .unwrap();
    }
    let reclaimed_legacy = cmd(&["dream-lock"]);
    assert_eq!(reclaimed_legacy["reclaimed"], true);
    assert_eq!(reclaimed_legacy["previous_actor"], "legacy-agent");
    cmd(&["dream-unlock", reclaimed_legacy["token"].as_str().unwrap()]);

    // 破損したロックファイルは dream-unlock --force で回収できる。
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&lock_path)
            .unwrap();
        write!(f, "not-json").unwrap();
    }
    assert!(
        cli(&dir, &["dream-lock"], None)
            .unwrap_err()
            .contains("corrupted")
    );
    let recovered = cmd(&["dream-unlock", "--force"]);
    assert_eq!(recovered["unlocked"], true);
    assert_eq!(recovered["corrupted"], true);

    // stats の wiki 集計（missing / current / partial / pending_review / stale）と楽観ロックを確認する。
    let file = dir.join("sources/gear.md");
    std::fs::write(&file, "カメラ記録v1").unwrap();
    let doc = cmd(&["source-register", "gear.md"]);
    let mut rec1 = record();
    rec1["fact"]["source"]["document"] = json!({"id": doc["id"], "version": 1});
    let saved = cli(&dir, &["record"], Some(&rec1)).unwrap();
    cmd(&["source-finish", doc["id"].as_str().unwrap(), "1"]);
    assert_eq!(cmd(&["stats"])["wiki"]["missing"], 1);
    let page = json!({
        "topic": "camera-a",
        "markdown": "# カメラ\n初回",
        "sources": [{"id": saved["id"], "version": 1}],
        "expected_published_at": ""
    });
    let published = cli(&dir, &["wiki-publish"], Some(&page)).unwrap();
    assert_eq!(cmd(&["stats"])["wiki"]["current"], 1);
    assert_eq!(cmd(&["stats"])["wiki"]["missing"], 0);

    // 未引用記録を追加すると partial が計上される。
    let mut extra = record();
    extra["fact"]["text"] = json!("ストラップ付き");
    cli(&dir, &["record"], Some(&extra)).unwrap();
    assert_eq!(cmd(&["stats"])["wiki"]["partial"], 1);

    // 参照資料の新版を登録すると pending_review が計上される。
    std::fs::write(&file, "カメラ記録v2").unwrap();
    cmd(&["source-register", "gear.md"]);
    assert_eq!(cmd(&["stats"])["wiki"]["pending_review"], 1);

    // 同じ expected_published_at: "" の再投入は競合で拒否される。
    assert_eq!(
        cli(&dir, &["wiki-publish"], Some(&page)).unwrap_err(),
        "version_conflict"
    );
    let mut updated = page;
    updated["markdown"] = json!("# カメラ\n更新");
    updated["expected_published_at"] = published["published_at"].clone();
    cli(&dir, &["wiki-publish"], Some(&updated)).unwrap();

    // 記録を撤回すると stats の wiki.stale が増える。
    let retract = json!({
        "request_id": Uuid::new_v4(),
        "id": saved["id"],
        "version": 1,
        "reason": "誤記",
        "revision": {"retract": {"source": {"kind": "statement", "reference": "本人"}}}
    });
    cli(&dir, &["correct"], Some(&retract)).unwrap();
    assert_eq!(cmd(&["stats"])["wiki"]["stale"], 1);
}

#[test]
fn version_and_skill_check_detect_local_skill_drift() {
    let root = tempfile::tempdir().unwrap();
    let info = cli(root.path(), &["version"], None).unwrap();
    assert_eq!(info["name"], "irminsul");
    assert_eq!(info["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(info["schema"], store::SCHEMA);

    let shown = cli(root.path(), &["skill", "show"], None).unwrap();
    assert_eq!(shown["name"], "irminsul");
    assert_eq!(shown["sha256"], info["skills"]["irminsul"]);

    let copy = root.path().join("SKILL.md");
    std::fs::write(&copy, shown["markdown"].as_str().unwrap()).unwrap();
    let checked = cli(
        root.path(),
        &["skill", "check", copy.to_str().unwrap()],
        None,
    )
    .unwrap();
    assert_eq!(checked["matched"], true);

    std::fs::write(&copy, "古い Skill").unwrap();
    assert!(
        cli(
            root.path(),
            &["skill", "check", copy.to_str().unwrap()],
            None
        )
        .unwrap_err()
        .contains("skill_mismatch")
    );

    // init が配置した Dreaming 用 Skill も検査できる。
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dreaming_skill = root
        .path()
        .join("tree/.agents/skills/irminsul-dreaming/SKILL.md");
    assert_eq!(
        cli(
            root.path(),
            &[
                "skill",
                "check",
                dreaming_skill.to_str().unwrap(),
                "dreaming"
            ],
            None
        )
        .unwrap()["matched"],
        true
    );
}

#[test]
fn forget_physically_deletes_memory_blocks_reimport_and_keeps_dream_paging_working() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let cmd = |args: &[&str]| cli(&dir, args, None).unwrap();

    // 資料付きの記録と訂正チェーン、および引用 Wiki を用意する。
    let secret_word = "秘密の合言葉XYZ987";
    let path = dir.join("sources/memo.md");
    std::fs::write(&path, format!("# 秘密\n{secret_word}")).unwrap();
    let doc = cmd(&["source-register", "memo.md"]);
    let mut first_req = record();
    first_req["topic"] = json!("secret-topic");
    first_req["aliases"] = json!(["秘密の別名"]);
    first_req["fact"]["text"] = json!(secret_word);
    first_req["fact"]["source"]["document"] = json!({"id": doc["id"], "version": 1});
    let first = cli(&dir, &["record"], Some(&first_req)).unwrap();

    let mut edit = json!({
        "request_id": Uuid::new_v4(),
        "id": first["id"],
        "version": 1,
        "reason": "補足",
        "revision": {"correct": {"replacement": {
            "text": "秘密の合言葉XYZ987・改",
            "source": {"kind": "document", "reference": "台帳 #1", "document": {"id": doc["id"], "version": 1}}
        }}}
    });
    let edited = cli(&dir, &["correct"], Some(&edit)).unwrap();
    let second_id = edited["new"]["id"].as_str().unwrap().to_owned();

    // 生存中の別レコード（public_rec）も同一トピックに用意し、忘却対象と混在した Wiki を作る。
    let mut public_req = record();
    public_req["topic"] = json!("secret-topic");
    public_req["aliases"] = json!([]);
    public_req["fact"]["text"] = json!("公開できる備考");
    let public_rec = cli(&dir, &["record"], Some(&public_req)).unwrap();

    let page = json!({
        "topic": "secret-topic",
        "markdown": format!("# 秘密まとめ\n{secret_word}"),
        "questions": ["未確認の質問A"],
        "sources": [
            {"id": second_id, "version": 1},
            {"id": public_rec["id"], "version": 1}
        ]
    });
    cli(&dir, &["wiki-publish"], Some(&page)).unwrap();
    // 一度 dream_runs に記録しておく（forget 時の FK 整合と adjusted_dream_runs も検証する）。
    let changes = cmd(&["changes", "--since-last-dream"]);
    let dream_through = changes["through"].as_i64().unwrap();
    finish_changes(&dir, &changes).unwrap();

    // --reason に別フラグを誤指定した場合、--yes 欠落、重複フラグはいずれも拒否する。
    assert!(
        cli(
            &dir,
            &["forget", &second_id, "--reason", "--chain", "--yes"],
            None
        )
        .is_err()
    );
    let no_yes_err = cli(&dir, &["forget", &second_id, "--reason", "確認漏れ"], None).unwrap_err();
    assert!(no_yes_err.contains("--yes"), "{no_yes_err}");
    assert!(
        cli(
            &dir,
            &["forget", &second_id, "--reason", "重複", "--yes", "--yes"],
            None
        )
        .unwrap_err()
        .contains("duplicate")
    );
    assert!(
        cli(
            &dir,
            &[
                "forget", &second_id, "--chain", "--chain", "--reason", "重複", "--yes"
            ],
            None
        )
        .unwrap_err()
        .contains("duplicate")
    );

    // --dry-run で削除せずに対象・残存チェーン件数・Wiki 影響をプレビューできる。
    let preview_single = cmd(&["forget", &second_id, "--dry-run"]);
    assert_eq!(preview_single["dry_run"], true);
    assert_eq!(preview_single["irreversible"], true);
    assert_eq!(preview_single["remaining_chain_records"], 1);
    assert_eq!(
        preview_single["unpublished_wiki_topics"],
        json!(["secret-topic"])
    );
    assert_eq!(cmd(&["stats"])["records"], 3);

    // 系列全体を物理削除する（フラグ順不同でも受け付ける）。
    let forgotten = cmd(&[
        "forget",
        &second_id,
        "--reason",
        "本人依頼による削除",
        "--chain",
        "--yes",
    ]);
    assert_eq!(forgotten["irreversible"], true);
    assert_eq!(forgotten["compacted"], true);
    assert_eq!(forgotten["remaining_chain_records"], 0);
    assert_eq!(forgotten["forgotten_ids"].as_array().unwrap().len(), 2);
    assert_eq!(
        forgotten["unpublished_wiki_topics"],
        json!(["secret-topic"])
    );
    assert!(forgotten["not_deleted"].as_array().unwrap().len() >= 5);

    // wiki_sources にも孤立行が残らず、忘却した Wiki 本文の単純再登録（questions を変えた場合も含む）が forgotten_claim で阻止される。
    {
        let conn = Connection::open(dir.join("irminsul.sqlite3")).unwrap();
        let ws_count: i64 = conn
            .query_row("SELECT count(*) FROM wiki_sources", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ws_count, 0);
    }
    let republish_same_md_diff_q = json!({
        "topic": "secret-topic",
        "markdown": format!("# 秘密まとめ\n{secret_word}"),
        "questions": ["別の質問B"],
        "sources": [{"id": public_rec["id"], "version": 1}]
    });
    assert_eq!(
        cli(&dir, &["wiki-publish"], Some(&republish_same_md_diff_q)).unwrap_err(),
        "forgotten_claim"
    );
    // 同じトピックでも本文を書き換えれば再公開できる。
    let republish_new_md = json!({
        "topic": "secret-topic",
        "markdown": "# 公開まとめ\n公開できる備考のみ",
        "sources": [{"id": public_rec["id"], "version": 1}]
    });
    cli(&dir, &["wiki-publish"], Some(&republish_new_md)).unwrap();
    cmd(&["wiki-unpublish", "secret-topic"]);

    // 検証用の生存レコード（public_rec）を忘却すると、dream_runs.through_seq 調整（adjusted_dream_runs）も返る。
    let forgotten_public = cmd(&[
        "forget",
        public_rec["id"].as_str().unwrap(),
        "--reason",
        "検証後片付け",
        "--yes",
    ]);
    assert_eq!(
        forgotten_public["adjusted_dream_runs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        forgotten_public["adjusted_dream_runs"][0]["removed_seq"],
        dream_through
    );
    assert!(forgotten_public["adjusted_dream_runs"][0]["fallback_seq"].is_null());

    // 通常・履歴・FTS・Wiki のいずれにも残らず、DB 本体および -wal/-shm 生バイトにも痕跡が残らない。
    assert_eq!(cmd(&["search", secret_word])["records"], json!([]));
    assert_eq!(
        cmd(&["search", secret_word, "--history"])["records"],
        json!([])
    );
    assert_eq!(cmd(&["inspect", "秘密の別名"])["records"], json!([]));
    assert_eq!(cmd(&["search", "秘密まとめ"])["wiki"], json!([]));
    for filename in [
        "irminsul.sqlite3",
        "irminsul.sqlite3-wal",
        "irminsul.sqlite3-shm",
    ] {
        let p = dir.join(filename);
        if !p.exists() {
            continue;
        }
        let bytes = std::fs::read(&p).unwrap();
        for forbidden in [
            secret_word,
            "秘密の合言葉XYZ987・改",
            "secret-topic",
            "秘密の別名",
            "秘密まとめ",
        ] {
            assert!(
                !bytes
                    .windows(forbidden.len())
                    .any(|w| w == forbidden.as_bytes()),
                "forgotten marker {forbidden} must not remain in {filename}"
            );
        }
    }

    // check --full（FTS5 integrity-check を含む）と backup に合格する。
    assert_eq!(cmd(&["check", "--full"])["fts_verified"], true);
    cmd(&["backup"]);

    // 同じ主張の再登録・再送は forgotten_claim で復活を阻止する。
    first_req["request_id"] = json!(Uuid::new_v4());
    assert_eq!(
        cli(&dir, &["record"], Some(&first_req)).unwrap_err(),
        "forgotten_claim"
    );
    edit["request_id"] = json!(Uuid::new_v4());
    assert_eq!(
        cli(&dir, &["correct"], Some(&edit)).unwrap_err(),
        "not_found"
    );

    let mut unclassified = first_req.clone();
    unclassified.as_object_mut().unwrap().remove("topic");
    unclassified.as_object_mut().unwrap().remove("aliases");
    assert_eq!(
        cli(&dir, &["record"], Some(&unclassified)).unwrap_err(),
        "forgotten_claim"
    );

    // 生存中の別レコードを correct で忘却済みトピック＋本文へ書き換える復活バイパスも阻止する。
    let mut decoy = record();
    decoy["topic"] = json!("secret-topic");
    decoy["aliases"] = json!([]);
    decoy["fact"]["text"] = json!("別の無関係なメモ");
    let decoy_saved = cli(&dir, &["record"], Some(&decoy)).unwrap();
    let bypass = json!({
        "request_id": Uuid::new_v4(),
        "id": decoy_saved["id"],
        "version": 1,
        "reason": "バイパス試行",
        "revision": {"correct": {"replacement": {
            "text": secret_word,
            "source": {"kind": "statement", "reference": "別経路"}
        }}}
    });
    assert_eq!(
        cli(&dir, &["correct"], Some(&bypass)).unwrap_err(),
        "forgotten_claim"
    );
    // Change によるバイパスも阻止される（valid_from が一致する時点で切替試行）。
    let mut decoy_before = record();
    decoy_before["topic"] = json!("secret-topic");
    decoy_before["aliases"] = json!([]);
    decoy_before["valid_from"] = json!("2024-01-01T00:00:00Z");
    decoy_before["fact"]["text"] = json!("切替前のメモ");
    let decoy_before_saved = cli(&dir, &["record"], Some(&decoy_before)).unwrap();
    let bypass_change = json!({
        "request_id": Uuid::new_v4(),
        "id": decoy_before_saved["id"],
        "version": 1,
        "reason": "Change バイパス試行",
        "revision": {"change": {
            "at": "2025-01-01T00:00:00Z",
            "replacement": {
                "text": secret_word,
                "source": {"kind": "statement", "reference": "別経路2"}
            }
        }}
    });
    assert_eq!(
        cli(&dir, &["correct"], Some(&bypass_change)).unwrap_err(),
        "forgotten_claim"
    );
    // 別トピックに対して同じ Wiki markdown を公開する操作は topic 境界が異なるため許可される（過剰ブロックしない）。
    let mut other_topic_req = record();
    other_topic_req["topic"] = json!("other-topic");
    other_topic_req["aliases"] = json!([]);
    other_topic_req["fact"]["text"] = json!("別トピックの記録");
    let other_topic_rec = cli(&dir, &["record"], Some(&other_topic_req)).unwrap();
    let other_topic_page = json!({
        "topic": "other-topic",
        "markdown": format!("# 秘密まとめ\n{secret_word}"),
        "sources": [{"id": other_topic_rec["id"], "version": 1}]
    });
    cli(&dir, &["wiki-publish"], Some(&other_topic_page)).unwrap();
    cmd(&["wiki-unpublish", "other-topic"]);
    cmd(&[
        "forget",
        other_topic_rec["id"].as_str().unwrap(),
        "--reason",
        "検証後片付け",
        "--yes",
    ]);

    cmd(&[
        "forget",
        decoy_before_saved["id"].as_str().unwrap(),
        "--reason",
        "検証後片付け",
        "--yes",
    ]);

    // 同じトピック・本文でも別の時点（valid_from が異なる）の新しい主張は過剰ブロックしない。
    let mut different_time = record();
    different_time["topic"] = json!("secret-topic");
    different_time["aliases"] = json!([]);
    different_time["valid_from"] = json!("2026-01-01T00:00:00Z");
    different_time["fact"]["text"] = json!(secret_word);
    cli(&dir, &["record"], Some(&different_time)).unwrap();
    // テスト後半の欠番件数計算を単純にするため、直前の検証用2件は忘却して初期化する。
    cmd(&[
        "forget",
        decoy_saved["id"].as_str().unwrap(),
        "--reason",
        "検証後片付け",
        "--yes",
    ]);

    // 欠番がある状態でも 100 件超の changes / finish-dream が実件数ベースで通る。
    let mut ids = Vec::new();
    for i in 0..105 {
        let mut req = record();
        req["topic"] = json!(format!("bulk-{i}"));
        req["aliases"] = json!([]);
        req["fact"]["text"] = json!(format!("記録-{i}"));
        ids.push(
            cli(&dir, &["record"], Some(&req)).unwrap()["id"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    // 途中の 10 件を物理削除して dream_changes.seq に欠番を作る。
    for id in &ids[0..10] {
        cmd(&["forget", id, "--reason", "欠番テスト", "--yes"]);
    }
    let page1 = cmd(&["changes", "--since-last-dream"]);
    assert_eq!(page1["changes"].as_array().unwrap().len(), 96);
    assert!(page1["through"].as_i64().unwrap() - page1["after"].as_i64().unwrap() > 100);
    finish_changes(&dir, &page1).unwrap();
    assert_eq!(cmd(&["stats"])["pending_changes"], 0);
}

#[test]
fn schema_four_restore_upgrades_copy_to_current_schema_without_touching_source_journal_mode() {
    let root = tempfile::tempdir().unwrap();
    let db_path = root.path().join("irminsul.sqlite3");
    let mut db = Connection::open(&db_path).unwrap();
    for schema in [
        include_str!("../src/schema.sql"),
        include_str!("../src/dreaming.sql"),
        include_str!("../src/wiki.sql"),
        include_str!("../src/sources.sql"),
    ] {
        db.execute_batch(schema).unwrap();
    }
    store::record(&mut db, "local", serde_json::from_value(record()).unwrap()).unwrap();
    let before_mode: String = db
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(before_mode.to_ascii_lowercase(), "delete");
    drop(db);

    // 書き込み CLI は旧スキーマを拒否し、元 DB の journal_mode を WAL へ書き換えない。
    assert!(cli(root.path(), &["record"], Some(&record())).is_err());
    assert!(!root.path().join("irminsul.sqlite3-wal").exists());
    let conn = Connection::open(&db_path).unwrap();
    let after_mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(after_mode.to_ascii_lowercase(), "delete");
    drop(conn);

    // backup → restore でコピー先だけ現行スキーマ へ移行し、forget も動作する。
    let snap = cli(root.path(), &["backup"], None).unwrap();
    cli(
        root.path(),
        &[
            "restore",
            snap["backup"].as_str().unwrap(),
            "current",
            "local",
        ],
        None,
    )
    .unwrap();
    let current = root.path().join("current");
    assert_eq!(cli(root.path(), &["check"], None).unwrap()["schema"], 4);
    assert_eq!(
        cli(&current, &["check", "--full"], None).unwrap()["schema"],
        store::SCHEMA
    );
    assert_eq!(cli(&current, &["stats"], None).unwrap()["records"], 1);
    // 復元先の DB で初回 forget（ソルト生成＋物理削除＋VACUUM）が正常に動作することまで確認する。
    let id = cli(&current, &["inspect", "camera-a"], None).unwrap()["records"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let forgotten = cli(
        &current,
        &["forget", &id, "--reason", "移行後検証", "--yes"],
        None,
    )
    .unwrap();
    assert_eq!(forgotten["compacted"], true);
    assert_eq!(cli(&current, &["stats"], None).unwrap()["records"], 0);
}

#[test]
fn missing_forget_meta_can_be_checked_backed_up_and_repaired_via_restore() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let saved = cli(&dir, &["record"], Some(&record())).unwrap();
    let page = json!({
        "topic": "camera-a",
        "markdown": "# カメラ\n修復テスト",
        "sources": [{"id": saved["id"], "version": 1}]
    });
    cli(&dir, &["wiki-publish"], Some(&page)).unwrap();

    // 中間開発版の v5 DB（forget_meta 欠損）を再現する。
    {
        let db = Connection::open(dir.join("irminsul.sqlite3")).unwrap();
        db.execute_batch("DROP TABLE forget_meta;").unwrap();
    }

    // check と backup は止まらず、check には forget_meta_missing: true が付く。
    let checked = cli(&dir, &["check"], None).unwrap();
    assert_eq!(checked["integrity"], "ok");
    assert_eq!(checked["forget_meta_missing"], true);
    let snap = cli(&dir, &["backup"], None).unwrap();
    assert_eq!(snap["schema"], store::SCHEMA);
    assert_eq!(snap["sha256"], {
        use sha2::{Digest, Sha256};
        let bytes = std::fs::read(snap["backup"].as_str().unwrap()).unwrap();
        format!("{:x}", Sha256::digest(bytes))
    });

    // restore 先では forget_meta が自動修復され、check --full・通常書き込み・forget・Wiki 再公開阻止が通る。
    cli(
        root.path(),
        &[
            "restore",
            snap["backup"].as_str().unwrap(),
            "repaired",
            "local",
        ],
        None,
    )
    .unwrap();
    let repaired = root.path().join("repaired");
    let repaired_check = cli(&repaired, &["check", "--full"], None).unwrap();
    assert_eq!(repaired_check["integrity"], "ok");
    assert!(repaired_check.get("forget_meta_missing").is_none());

    let mut extra = record();
    extra["fact"]["text"] = json!("修復後の新規記録");
    let extra_saved = cli(&repaired, &["record"], Some(&extra)).unwrap();
    cli(
        &repaired,
        &[
            "forget",
            saved["id"].as_str().unwrap(),
            "--reason",
            "修復後forget検証",
            "--yes",
        ],
        None,
    )
    .unwrap();
    let republish = json!({
        "topic": "camera-a",
        "markdown": "# カメラ\n修復テスト",
        "sources": [{"id": extra_saved["id"], "version": 1}]
    });
    assert_eq!(
        cli(&repaired, &["wiki-publish"], Some(&republish)).unwrap_err(),
        "forgotten_claim"
    );

    let db_path = repaired.join("irminsul.sqlite3").canonicalize().unwrap();
    for damage in [
        "DELETE FROM forget_meta WHERE key='claim_salt';",
        "INSERT INTO forget_meta VALUES('claim_salt', x'01');",
    ] {
        Connection::open(&db_path)
            .unwrap()
            .execute_batch(damage)
            .unwrap();
        let failed_backup = root.path().join("unrestorable.sqlite3");
        let mut preview = vec!["forget", extra_saved["id"].as_str().unwrap(), "--dry-run"];
        for args in [
            vec!["check"],
            vec!["check", "--full"],
            vec!["backup", "--output", failed_backup.to_str().unwrap()],
            preview.clone(),
        ] {
            assert_eq!(
                cli(&repaired, &args, None).unwrap_err(),
                "missing_claim_salt"
            );
        }
        preview.pop();
        preview.extend(["--reason", "試験", "--yes"]);
        assert_eq!(
            cli(&repaired, &preview, None).unwrap_err(),
            "missing_claim_salt"
        );
        let rejected = root.path().join("rejected");
        assert_eq!(
            cli(
                root.path(),
                &["restore", db_path.to_str().unwrap(), "rejected", "local"],
                None
            )
            .unwrap_err(),
            "missing_claim_salt"
        );
        assert!(!failed_backup.exists());
        assert!(!rejected.exists());
    }
}

#[test]
fn forget_finds_verbatim_wiki_copies_across_editions_and_removes_dependents() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let run = |args: &[&str]| cli(&dir, args, None).unwrap();
    let save = |text: &str| {
        let mut request = record();
        request["fact"]["text"] = json!(text);
        cli(&dir, &["record"], Some(&request)).unwrap()["id"].clone()
    };
    let forgotten = save("架空の識別子 ABC");
    let kept = save("機体は稼働中");
    let page = Uuid::new_v4().to_string();
    let section = Uuid::new_v4();
    let derived = Uuid::new_v4();
    let copied = Uuid::new_v4();
    let title_only = Uuid::new_v4().to_string();
    let edit = |pages: Value| cli(&dir, &["wiki-edit"], Some(&json!({"pages":pages}))).unwrap();
    edit(
        json!([{"id":page,"title":"資料","version":0,"sections":[{"id":section,"version":0,
        "markdown":"無関係な旧版","sources":[{"id":kept,"version":1}]}]}]),
    );
    edit(
        json!([{"id":page,"title":"資料","version":1,"sections":[{"id":section,"version":1,
        "markdown":"架空の識別子 ＡＢＣ","sources":[{"id":kept,"version":1}]}]}]),
    );
    edit(json!([
        {"id":page,"title":"資料","version":2,"sections":[{"id":section,"version":2,
         "markdown":"出典を訂正した説明","sources":[{"id":forgotten,"version":1}]}]},
        {"id":title_only,"title":"架空の識別子 ABC","version":0,"sections":[
                  {"version":0,"markdown":"独立した説明","sources":[{"id":kept,"version":1}]},
         {"id":copied,"version":0,"markdown":"別の説明","questions":["架空の識別子 ABC"],"sources":[{"id":kept,"version":1}]},
         {"id":derived,"version":0,"markdown":"派生した説明","requires":[{"id":copied,"version":1}]}]}
    ]));
    cli(
        &dir,
        &["wiki-publish"],
        Some(&json!({"topic":"camera-a",
        "markdown":"別の説明","questions":["架空の識別子 ABC"],
        "sources":[{"id":kept,"version":1}]})),
    )
    .unwrap();

    let id = forgotten.as_str().unwrap();
    let preview = run(&["forget", id, "--dry-run"]);
    assert!(!preview.to_string().contains("架空の識別子"));
    assert_eq!(preview["unpublished_wiki_topics"], json!(["camera-a"]));
    let edits = preview["affected_wiki"].as_array().unwrap();
    assert!(edits.iter().any(|e| e["id"] == page && e["version"] == 2));
    assert!(
        edits
            .iter()
            .any(|e| e["id"] == title_only && e["title_matches"] == true)
    );
    let erased = run(&["forget", id, "--reason", "試験", "--yes"]);
    assert_eq!(preview["affected_wiki"], erased["affected_wiki"]);
    let history = run(&["wiki-history", &page]);
    assert_eq!(history["editions"].as_array().unwrap().len(), 1);
    assert_eq!(
        history["editions"][0]["page"]["sections"][0]["markdown"],
        "無関係な旧版"
    );
    let surviving = run(&["wiki-history", &title_only]);
    assert_eq!(surviving["editions"].as_array().unwrap().len(), 1);
    assert_eq!(surviving["editions"][0]["page"]["title"], "");
    assert_eq!(
        surviving["editions"][0]["page"]["sections"][0]["markdown"],
        "独立した説明"
    );
    assert!(!surviving.to_string().contains("派生した説明"));
    assert_eq!(run(&["search", "架空の識別子"])["wiki"], json!([]));
    assert_eq!(run(&["check", "--full"])["integrity"], "ok");
}

#[test]
fn cli_correct_reports_distinct_lifecycle_errors() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");

    let saved = cli(&dir, &["record"], Some(&record())).unwrap();
    let id = saved["id"].as_str().unwrap();

    // 現行記録への restore -> not_withdrawn
    let restore_active = json!({
        "request_id": Uuid::new_v4(), "id": id, "version": 1, "reason": "現行へのrestore",
        "revision": {"restore": {"source": {"kind": "statement", "reference": "r1"}}}
    });
    assert_eq!(
        cli(&dir, &["correct"], Some(&restore_active)).unwrap_err(),
        "not_withdrawn"
    );

    // 撤回後の再撤回（最新 version） -> already_withdrawn
    let retract = json!({
        "request_id": Uuid::new_v4(), "id": id, "version": 1, "reason": "撤回",
        "revision": {"retract": {"source": {"kind": "statement", "reference": "r2"}}}
    });
    cli(&dir, &["correct"], Some(&retract)).unwrap();
    let retract_again = json!({
        "request_id": Uuid::new_v4(), "id": id, "version": 2, "reason": "二重撤回",
        "revision": {"retract": {"source": {"kind": "statement", "reference": "r3"}}}
    });
    assert_eq!(
        cli(&dir, &["correct"], Some(&retract_again)).unwrap_err(),
        "already_withdrawn"
    );

    // 復帰 → correct で後続を作成した後の restore -> has_successor
    let restore = json!({
        "request_id": Uuid::new_v4(), "id": id, "version": 2, "reason": "復帰",
        "revision": {"restore": {"source": {"kind": "statement", "reference": "r4"}}}
    });
    cli(&dir, &["correct"], Some(&restore)).unwrap();
    let replace = json!({
        "request_id": Uuid::new_v4(), "id": id, "version": 3, "reason": "訂正",
        "revision": {"correct": {"replacement": {
            "text": "銀色のカメラ",
            "source": {"kind": "statement", "reference": "r5"}
        }}}
    });
    cli(&dir, &["correct"], Some(&replace)).unwrap();
    let restore_replaced = json!({
        "request_id": Uuid::new_v4(), "id": id, "version": 4, "reason": "後続ありのrestore",
        "revision": {"restore": {"source": {"kind": "statement", "reference": "r6"}}}
    });
    assert_eq!(
        cli(&dir, &["correct"], Some(&restore_replaced)).unwrap_err(),
        "has_successor"
    );
}

#[test]
fn dreaming_lock_serializes_concurrent_lock_renew_and_unlock() {
    use std::sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
    };

    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");

    let workers = 4;
    let rounds = 6;
    for _ in 0..rounds {
        let barrier = Arc::new(Barrier::new(workers));
        let winners = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for _ in 0..workers {
            let dir = dir.clone();
            let barrier = barrier.clone();
            let winners = winners.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                match cli(&dir, &["dream-lock", "--ttl", "60"], None) {
                    Ok(lock) => {
                        winners.fetch_add(1, Ordering::SeqCst);
                        let tok = lock["token"].as_str().unwrap();
                        let renewed =
                            cli(&dir, &["dream-lock", "--renew", tok, "--ttl", "120"], None)
                                .unwrap();
                        assert_eq!(renewed["renewed"], true);
                        let unlocked = cli(&dir, &["dream-unlock", tok], None).unwrap();
                        assert_eq!(unlocked["unlocked"], true);
                    }
                    Err(err) => {
                        assert!(
                            err.contains("dreaming_locked"),
                            "concurrent contender must fail cleanly with dreaming_locked, got: {err}"
                        );
                    }
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert!(winners.load(Ordering::SeqCst) >= 1);
        assert!(
            !dir.join("dreaming/lock.json").exists(),
            "lock file must not remain after all winners unlock"
        );
    }

    // シナリオ (3): 同一の有効トークンに対する --renew と dream-unlock の同時競合でもゾンビ復活しない。
    for _ in 0..6 {
        let lock = cli(&dir, &["dream-lock", "--ttl", "60"], None).unwrap();
        let tok = lock["token"].as_str().unwrap().to_owned();
        let barrier = Arc::new(Barrier::new(2));
        let h_renew = {
            let dir = dir.clone();
            let tok = tok.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                match cli(&dir, &["dream-lock", "--renew", &tok, "--ttl", "120"], None) {
                    Ok(v) => assert_eq!(v["renewed"], true),
                    Err(e) => assert_eq!(e, "not_found"),
                }
            })
        };
        let h_unlock = {
            let dir = dir.clone();
            let tok = tok.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                let res = cli(&dir, &["dream-unlock", &tok], None).unwrap();
                assert_eq!(res["unlocked"], true);
            })
        };
        h_renew.join().unwrap();
        h_unlock.join().unwrap();
        assert!(
            !dir.join("dreaming/lock.json").exists(),
            "renew racing with unlock must never revive a zombie lock"
        );
    }

    // 失効ロック回収と renew / unlock が同時競合しても破損・ゾンビ復活・新ロック誤削除が起きないことを検証する。
    let lock_path = dir.join("dreaming/lock.json");
    for _ in 0..4 {
        {
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&lock_path)
                .unwrap();
            write!(
                f,
                r#"{{"token":"expired-tok","actor":"old","pid":1,"acquired_at":"2020-01-01T00:00:00Z","expires_at":"2020-01-01T00:30:00Z"}}"#
            )
            .unwrap();
        }
        let barrier = Arc::new(Barrier::new(4));
        let winner_token = Arc::new(std::sync::Mutex::new(None::<String>));
        let mut handles = Vec::new();
        // 2スレッドが dream-lock で回収を試みる（勝者は解放せずトークンを保持して後段で誤削除されていないことを検証）
        for _ in 0..2 {
            let dir = dir.clone();
            let barrier = barrier.clone();
            let winner_token = winner_token.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                if let Ok(lock) = cli(&dir, &["dream-lock", "--ttl", "60"], None) {
                    let tok = lock["token"].as_str().unwrap().to_owned();
                    let mut guard = winner_token.lock().unwrap();
                    assert!(
                        guard.is_none(),
                        "at most one contender may hold the reclaimed lock"
                    );
                    *guard = Some(tok);
                }
            }));
        }
        // 1スレッドが失効トークンで --renew を試みる（必ず拒否されること）
        {
            let dir = dir.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let res = cli(&dir, &["dream-lock", "--renew", "expired-tok"], None);
                assert!(res.is_err(), "expired token must never be renewed: {res:?}");
            }));
        }
        // 1スレッドが失効トークンで dream-unlock を試みる（回収後の他者ロックは消せない）
        {
            let dir = dir.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                match cli(&dir, &["dream-unlock", "expired-tok"], None) {
                    Ok(v) => assert!(v["unlocked"].is_boolean()),
                    Err(e) => assert_eq!(e, "version_conflict"),
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        // 勝者の新ロックが旧トークンの unlock に誤削除されておらず、自身のトークンで解放できること。
        let tok = winner_token
            .lock()
            .unwrap()
            .take()
            .expect("one contender must have acquired the lock");
        let unlocked = cli(&dir, &["dream-unlock", &tok], None).unwrap();
        assert_eq!(
            unlocked["unlocked"], true,
            "winner's newly acquired lock must not be deleted by stale unlock"
        );
        // 後続で通常通りロック取得・解放できる（破損・ゾンビなし）
        let check_lock = cli(&dir, &["dream-lock", "--ttl", "60"], None).unwrap();
        cli(
            &dir,
            &["dream-unlock", check_lock["token"].as_str().unwrap()],
            None,
        )
        .unwrap();
    }
}

#[test]
fn entity_identification_is_reversible_and_independent_of_the_record() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let cmd = |args: &[&str]| cli(&dir, args, None).unwrap();
    let edit = |v: Value| cli(&dir, &["entity-edit"], Some(&v));
    let camera = || {
        edit(json!({"op":"create","name":"試作機","aliases":["ＴＥＳＴ"]})).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let a = camera();
    let b = camera();
    let collision = edit(json!({"op":"alias_add","id":b,"version":1,"alias":"試作甲"})).unwrap();
    assert!(collision.get("ambiguous_key").is_none());
    let mut req = json!({"request_id":Uuid::new_v4(),"mentions":["試作機"],"fact":{"text":"白色","source":{"kind":"statement","reference":"台帳1"}}});
    let saved = cli(&dir, &["record"], Some(&req)).unwrap();
    let id = saved["id"].as_str().unwrap();
    let before = cmd(&["search", "試作機"]);
    assert_eq!(before["records"][0]["id"], id);
    assert!(before["records"][0]["topic"].is_null());
    let mention = &before["records"][0]["mentions"][0];
    assert!(mention["entity_id"].is_null());
    assert_eq!(cmd(&["inspect", &a])["records"], json!([]));
    assert_eq!(cmd(&["entity-index"])["pending_memory_ids"], json!([id]));
    assert_eq!(cmd(&["wiki-index"])["pages"], json!([]));
    assert_eq!(cmd(&["stats"])["topics"], 0);
    let bind = json!({"op":"assign","mention_id":mention["id"],"version":1,"entity_id":a});
    edit(bind.clone()).unwrap();
    assert_eq!(edit(bind).unwrap_err(), "version_conflict");
    assert_eq!(cmd(&["entity-index"])["pending_memory_ids"], json!([]));
    assert_eq!(cmd(&["inspect", &a])["records"][0]["id"], id);
    let ambiguous = cmd(&["inspect", "test"]);
    assert_eq!(ambiguous["entities"].as_array().unwrap().len(), 2);
    assert_eq!(ambiguous["reference"]["state"], "ambiguous");
    assert_eq!(
        cli(&dir, &["inspect", "test", "--depth", "2"], None).unwrap_err(),
        "depth_requires_unique_entity"
    );
    assert_eq!(ambiguous["records"], json!([]));
    let renamed = edit(json!({"op":"rename","id":a,"version":1,"name":"試作甲"})).unwrap();
    assert_eq!(
        renamed["ambiguous_key"]["entities"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    edit(json!({"op":"alias_remove","id":b,"version":2,"alias":"試作甲"})).unwrap();
    assert_eq!(cmd(&["inspect", "試作甲"])["records"][0]["id"], id);
    assert_eq!(
        cmd(&["inspect", "試作機"])["entities"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    edit(json!({"op":"alias_add","id":b,"version":3,"alias":"旧試験機"})).unwrap();
    let second = json!({"request_id":Uuid::new_v4(),"entity_ids":[b],"fact":{"text":"青色","source":{"kind":"statement","reference":"台帳2"}}});
    let second_id = cli(&dir, &["record"], Some(&second)).unwrap()["id"].clone();
    edit(json!({"op":"merge","id":b,"version":4,"into":a,"reason":"同一と仮定"})).unwrap();
    let preview = cmd(&["forget", id, "--dry-run", "--audit-terms"]);
    let terms = preview["audit_terms"].as_array().unwrap();
    // This record links only to the root. A saved reference may still use the merged UUID.
    assert!(terms.contains(&json!(b)));
    assert!(terms.contains(&json!("試作機")));
    assert!(terms.contains(&json!("旧試験機")));
    for key in [&a, &b] {
        let joined = cmd(&["inspect", key]);
        assert_eq!(joined["reference"]["key"], *key);
        assert_eq!(joined["reference"]["resolved_id"], a);
        assert_eq!(joined["records"].as_array().unwrap().len(), 2);
        assert_eq!(joined["records"][1]["mentions"][0]["entity_id"], b);
        assert_eq!(joined["records"][1]["mentions"][0]["resolved_id"], a);
    }
    assert!(edit(json!({"op":"merge","id":a,"version":2,"into":b,"reason":"循環"})).is_err());
    edit(json!({"op":"unmerge","id":b,"version":5,"reason":"製造番号が異なる"})).unwrap();
    assert_eq!(cmd(&["inspect", &b])["records"][0]["id"], second_id);
    let history = cmd(&["inspect", &a, "--history"]);
    assert_eq!(history["records"].as_array().unwrap().len(), 1);
    let now = &history["records"][0];
    assert_eq!(now["mentions"][0]["history"].as_array().unwrap().len(), 2);
    for field in ["id", "version", "fact", "recorded_at", "recorded_by"] {
        assert_eq!(now[field], before["records"][0][field]);
    }
    assert_eq!(cli(&dir, &["record"], Some(&req)).unwrap(), saved);
    req["mentions"] = json!(["別名"]);
    assert_eq!(
        cli(&dir, &["record"], Some(&req)).unwrap_err(),
        "request_id_reused"
    );
    edit(json!({"op":"unassign","mention_id":mention["id"],"version":2})).unwrap();
    assert_eq!(cmd(&["inspect", &a])["records"], json!([]));
    assert_eq!(cmd(&["search", "試作機"])["records"][0]["id"], id);
    assert_eq!(cmd(&["stats"])["pending_changes"], 2);
    assert_eq!(cmd(&["check", "--full"])["integrity"], "ok");
}

#[test]
fn many_to_many_links_survive_restore_and_forget_only_removes_exclusive_entities() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let create = |name: &str| {
        cli(
            &dir,
            &["entity-edit"],
            Some(&json!({"op":"create","name":name})),
        )
        .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let private = create("一時端末");
    let shared = create("共用端末");
    let mut payload = json!({"request_id":Uuid::new_v4(),"entity_ids":[private,shared],"mentions":["試験呼称"],"fact":{"text":"移設","source":{"kind":"statement","reference":"試験"}}});
    let saved = cli(&dir, &["record"], Some(&payload)).unwrap();
    let id = saved["id"].as_str().unwrap();
    let mut invalid = payload.clone();
    invalid["request_id"] = json!(Uuid::new_v4());
    invalid["entity_ids"] = json!([shared, Uuid::new_v4()]);
    assert_eq!(
        cli(&dir, &["record"], Some(&invalid)).unwrap_err(),
        format!(
            "unknown_entity_id: {}",
            invalid["entity_ids"][1].as_str().unwrap()
        )
    );
    invalid["entity_ids"] = json!([shared, shared]);
    assert_eq!(
        cli(&dir, &["record"], Some(&invalid)).unwrap_err(),
        format!("duplicate_entity_id: {shared}")
    );
    let preview = cli(&dir, &["forget", id, "--dry-run", "--audit-terms"], None).unwrap();
    for term in [id, &private, &shared, "試験呼称", "共用端末"] {
        assert!(
            preview["audit_terms"]
                .as_array()
                .unwrap()
                .contains(&json!(term))
        );
    }
    assert!(
        !preview["audit_terms"]
            .as_array()
            .unwrap()
            .contains(&json!("移設"))
    );
    assert!(
        cli(
            &dir,
            &["forget", id, "--audit-terms", "--yes", "--reason", "試験"],
            None
        )
        .is_err()
    );
    assert!(
        cli(
            &dir,
            &["forget", id, "--dry-run", "--audit-terms", "--audit-terms"],
            None
        )
        .is_err()
    );
    assert!(
        cli(&dir, &["forget", id, "--dry-run"], None)
            .unwrap()
            .get("audit_terms")
            .is_none()
    );
    invalid["entity_ids"] = json!([]);
    invalid["aliases"] = json!(["未分類"]);
    assert_eq!(
        cli(&dir, &["record"], Some(&invalid)).unwrap_err(),
        "invalid_input"
    );
    let other = cli(&dir, &["record"], Some(&record())).unwrap();
    cli(
        &dir,
        &["entity-edit"],
        Some(&json!({"op":"link","memory_id":other["id"],"version":1,"entity_id":shared})),
    )
    .unwrap();
    let snap = cli(&dir, &["backup"], None).unwrap();
    cli(
        root.path(),
        &["restore", snap["backup"].as_str().unwrap(), "copy", "local"],
        None,
    )
    .unwrap();
    let copy = root.path().join("copy");
    let cmd = |args: &[&str]| cli(&copy, args, None).unwrap();
    assert_eq!(
        cmd(&["inspect", &shared])["records"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(cmd(&["inspect", &private])["records"][0]["id"], id);
    let dry = cmd(&["forget", id, "--dry-run"]);
    assert_eq!(dry["removed_entities"], json!([private]));
    let deleted = cmd(&["forget", id, "--reason", "試験", "--yes"]);
    assert_eq!(
        cmd(&["inspect", id])["reference"],
        json!({"state":"not_found"})
    );
    assert_eq!(deleted["removed_entities"], dry["removed_entities"]);
    assert_eq!(cmd(&["inspect", &shared])["records"][0]["id"], other["id"]);
    assert_eq!(cmd(&["search", "試験呼称"])["records"], json!([]));
    assert!(!cmd(&["entity-index"]).to_string().contains("一時端末"));
    assert_eq!(cmd(&["check", "--full"])["integrity"], "ok");
    payload["request_id"] = json!(Uuid::new_v4());
    assert_eq!(
        cli(&copy, &["record"], Some(&payload)).unwrap_err(),
        "forgotten_claim"
    );
    payload["topic"] = json!("renamed");
    assert_eq!(
        cli(&copy, &["record"], Some(&payload)).unwrap_err(),
        "forgotten_claim"
    );
}

#[test]
fn schema_five_restore_does_not_infer_entities_or_change_legacy_receipt_digests() {
    use sha2::{Digest, Sha256};
    let root = tempfile::tempdir().unwrap();
    let mut db = Connection::open(root.path().join("irminsul.sqlite3")).unwrap();
    for sql in [
        include_str!("../src/schema.sql"),
        include_str!("../src/dreaming.sql"),
        include_str!("../src/wiki.sql"),
        include_str!("../src/sources.sql"),
        include_str!("../src/forget.sql"),
    ] {
        db.execute_batch(sql).unwrap();
    }
    let req = record();
    let saved = store::record(
        &mut db,
        "local",
        serde_json::from_value(req.clone()).unwrap(),
    )
    .unwrap();
    let old = format!(
        r#"{{"request_id":{},"topic":"camera-a","aliases":["前のカメラ"],"fact":{{"text":"白いカメラ","experienced_by":null,"source":{{"kind":"document","reference":"台帳 #1","reported_by":null}},"occurred_at":null,"confirmed_at":null}},"valid_from":"2025-01-01T00:00:00Z"}}"#,
        req["request_id"]
    );
    db.execute(
        "UPDATE receipts SET digest=?1",
        [Sha256::digest(old.as_bytes()).to_vec()],
    )
    .unwrap();
    let batch = dreaming::changes(&db).unwrap();
    dreaming::finish(&mut db, "local", 0, 1, batch["token"].as_str().unwrap()).unwrap();
    drop(db);
    let snap = cli(root.path(), &["backup"], None).unwrap();
    cli(
        root.path(),
        &["restore", snap["backup"].as_str().unwrap(), "copy", "local"],
        None,
    )
    .unwrap();
    let copy = root.path().join("copy");
    assert_eq!(cli(root.path(), &["check"], None).unwrap()["schema"], 5);
    assert_eq!(cli(&copy, &["record"], Some(&req)).unwrap(), saved);
    assert_eq!(cli(&copy, &["stats"], None).unwrap()["last_dream"], 1);
    assert_eq!(
        cli(&copy, &["inspect", "前のカメラ"], None).unwrap()["records"][0]["id"],
        saved["id"]
    );
    assert_eq!(
        cli(&copy, &["entity-index"], None).unwrap(),
        json!({"entities":[],"pending_memory_ids":[saved["id"]]})
    );
}

#[test]
fn exact_topic_lookup_survives_entity_name_collision_and_correction_reidentifies() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let run = |args: &[&str], v: Option<&Value>| cli(&dir, args, v).unwrap();
    let legacy = run(&["record"], Some(&record()));
    let edit = |v: Value| run(&["entity-edit"], Some(&v));
    let a = edit(json!({"op":"create","name":"camera-a"}));
    let b = edit(json!({"op":"create","name":"camera-b"}));
    let aid = a["id"].as_str().unwrap();
    let bid = b["id"].as_str().unwrap();
    edit(json!({"op":"alias_add","alias":"前のカメラ","id":aid,"version":1}));
    let payload = json!({"request_id":Uuid::new_v4(),"entity_ids":[aid],
        "fact":{"text":"南棟で確認","source":{"kind":"statement","reference":"test"}}});
    let saved = run(&["record"], Some(&payload));
    for key in ["camera-a", "前のカメラ"] {
        let found = run(&["inspect", key], None);
        assert_eq!(found["records"].as_array().unwrap().len(), 1);
        assert_eq!(found["records"][0]["id"], legacy["id"]);
        assert_eq!(found["entities"][0]["id"], aid);
    }
    edit(json!({"op":"alias_remove","alias":"前のカメラ","id":aid,"version":2}));
    assert!(
        run(&["inspect", "前のカメラ"], None)
            .get("entities")
            .is_none()
    );
    let mut correction = json!({"request_id":Uuid::new_v4(),"id":saved["id"],"version":1,
        "reason":"取り違え","revision":{"correct":{"replacement":payload["fact"]}},
        "entity_ids":[Uuid::new_v4()]});
    assert_eq!(
        cli(&dir, &["correct"], Some(&correction)).unwrap_err(),
        format!(
            "unknown_entity_id: {}",
            correction["entity_ids"][0].as_str().unwrap()
        )
    );
    assert_eq!(run(&["inspect", aid], None)["records"][0]["version"], 1);
    correction["entity_ids"] = json!([bid]);
    let corrected = run(&["correct"], Some(&correction));
    assert_eq!(run(&["inspect", aid], None)["records"], json!([]));
    assert_eq!(
        run(&["inspect", bid], None)["records"][0]["id"],
        corrected["new"]["id"]
    );
    let original = saved["id"].as_str().unwrap();
    let history = run(&["inspect", original, "--history"], None);
    assert_eq!(history["records"][0]["mentions"][0]["entity_id"], aid);
    assert_eq!(history["records"][1]["mentions"][0]["entity_id"], bid);
}

#[test]
fn relation_move_retime_and_withdrawal_respect_boundaries_and_versions() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let entity = |name: &str| send("entity-edit", json!({"op":"create","name":name}))["id"].clone();
    let service = entity("写真");
    let a = entity("北棟");
    let b = entity("南棟");
    let source = json!({"kind":"statement","reference":"架空の移設試験"});
    let write = |text: &str, host: &Value| {
        send("record",json!({"request_id":Uuid::new_v4(),
        "entity_ids":[service,host],"valid_from":"2025-01-01T00:00:00Z","fact":{"text":text,"source":source}}))["id"].clone()
    };
    let old = write("北棟で稼働", &a);
    let plan = write("南棟へ移す予定", &b);
    let relation = |host: &Value, id: &Value, version: i64, basis: &str| {
        json!({"from":service,"to":host,
        "kind":"runs_on","basis":basis,"sources":[{"id":id,"version":version}]})
    };
    let create =
        |r: Value| send("relation-edit", json!({"op":"create","relation":r}))["id"].clone();
    let replace = |id: &Value, version: i64, r: Value| {
        send(
            "relation-edit",
            json!({"op":"replace","id":id,"version":version,"relation":r}),
        )
    };
    let original = send(
        "relation-edit",
        json!({"op":"create","relation":relation(&a,&old,1,"stated"),"define_kind":definition()}),
    )["id"]
        .clone();
    create(relation(&b, &plan, 1, "planned"));
    let at = |name: &str, time: &str| cli(&dir, &["inspect", name, "--at", time], None).unwrap();
    let before = "2025-06-01T11:59:59.999999999Z";
    let noon = "2025-06-01T12:00:00Z";
    let half = "2025-06-01T12:30:00Z";
    let one = "2025-06-01T13:00:00Z";
    assert_eq!(at("写真", noon)["relations"].as_array().unwrap().len(), 1);
    assert_eq!(at("写真", noon)["plans"][0]["to"], b);
    assert_eq!(at("北棟", noon)["relations"][0]["from"], service);
    let change = send(
        "correct",
        json!({"request_id":Uuid::new_v4(),"id":old,"version":1,"reason":"移設",
        "entity_ids":[service,b],"revision":{"change":{"at":noon,"replacement":{"text":"南棟で稼働","source":source}}}}),
    );
    let new = &change["new"]["id"];
    assert_eq!(at("写真", noon)["relations"], json!([]));
    assert!(
        at("写真", noon)["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == *new)
    );
    replace(&original, 1, relation(&a, &old, 2, "stated"));
    let second = create(relation(&b, new, 1, "stated"));
    assert_eq!(at("写真", before)["relations"][0]["to"], a);
    assert_eq!(at("写真", noon)["relations"][0]["to"], b);
    assert_eq!(at("北棟", noon)["relations"], json!([]));
    let mut fix = json!({"request_id":Uuid::new_v4(),"id":new,"version":1,"reason":"切替ログを再確認",
        "revision":{"retime":{"at":one,"previous_id":old,"previous_version":1,"source":source}}});
    assert_eq!(
        cli(&dir, &["correct"], Some(&fix)).unwrap_err(),
        "version_conflict"
    );
    assert_eq!(at("写真", half)["relations"][0]["to"], b);
    fix["revision"]["retime"]["previous_version"] = json!(2);
    let result = send("correct", fix.clone());
    assert_eq!(result["previous"]["version"], 3);
    assert_eq!(result, send("correct", fix));
    assert_eq!(at("写真", half)["relations"], json!([]));
    assert_eq!(at("写真", before)["relations"], json!([]));
    replace(&original, 2, relation(&a, &old, 3, "stated"));
    replace(&second, 1, relation(&b, new, 2, "stated"));
    assert_eq!(at("写真", half)["relations"][0]["to"], a);
    assert_eq!(at("写真", one)["relations"][0]["to"], b);
    let history = cli(&dir, &["inspect", new.as_str().unwrap(), "--history"], None).unwrap();
    assert_eq!(
        history["records"][1]["revisions"][0]["before"],
        "2025-06-01T12:00:00.000000000Z"
    );
    assert!(history.get("relations").is_none());
    send(
        "correct",
        json!({"request_id":Uuid::new_v4(),"id":new,"version":2,"reason":"誤認","revision":{"retract":{"source":source}}}),
    );
    assert_eq!(at("写真", one)["relations"], json!([]));
    assert_eq!(at("写真", half)["relations"][0]["to"], a);
    let snap = cli(&dir, &["backup"], None).unwrap();
    cli(
        root.path(),
        &["restore", snap["backup"].as_str().unwrap(), "copy", "local"],
        None,
    )
    .unwrap();
    let copy = root.path().join("copy");
    let cmd = |args: &[&str]| cli(&copy, args, None).unwrap();
    assert_eq!(
        cmd(&["inspect", "写真", "--at", half])["relations"][0]["id"],
        original
    );
    let id = new.as_str().unwrap();
    let dry = cmd(&["forget", id, "--dry-run"]);
    assert_eq!(dry["removed_relations"], json!([second]));
    assert_eq!(
        cmd(&["forget", id, "--reason", "試験", "--yes"])["removed_relations"],
        dry["removed_relations"]
    );
    assert!(
        !cmd(&["relation-index", "--history"])
            .to_string()
            .contains(id)
    );
    assert_eq!(cmd(&["check", "--full"])["integrity"], "ok");
    let replay = json!({"request_id":Uuid::new_v4(),"valid_from":noon,"fact":{"text":"南棟で稼働","source":source}});
    assert_eq!(
        cli(&copy, &["record"], Some(&replay)).unwrap_err(),
        "forgotten_claim"
    );
}

#[test]
fn relation_traversal_uses_one_instant_and_pins_assignments() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let entity = |name: &str| send("entity-edit", json!({"op":"create","name":name}))["id"].clone();
    let (a, b, c, d) = (entity("A"), entity("B"), entity("C"), entity("D"));
    let instant = "2025-02-01T00:00:00.123Z";
    let save = |from: &Value, to: &Value, start: Option<&str>, at: Option<&str>| {
        send(
            "record",
            json!({"entity_ids":[from,to],
        "request_id":Uuid::new_v4(),"valid_from":start,"fact":{"text":"架空の試験","occurred_at":at,
        "source":{"kind":"statement","reference":"試験会話"}}}),
        )["id"]
            .clone()
    };
    let ab = save(&a, &b, Some("2025-01-01T00:00:00Z"), None);
    let bc = save(&b, &c, None, Some(instant));
    let cd = save(&c, &d, Some("2025-03-01T00:00:00Z"), None);
    let da = save(&d, &a, None, None);
    let create = |from: &Value, to: &Value, ids: &[&Value]| {
        json!({"op":"create","relation":{"from":from,"to":to,"basis":"stated",
        "kind":"depends_on","sources":ids.iter().map(|id|json!({"id":id,"version":1})).collect::<Vec<_>>()}})
    };
    let reject = |mut req: Value| {
        req["define_kind"] = definition();
        assert_eq!(
            cli(&dir, &["relation-edit"], Some(&req)).unwrap_err(),
            "invalid_input"
        )
    };
    reject(create(&a, &b, &[]));
    reject(create(&a, &d, &[&ab]));
    reject(create(&a, &b, &[&ab, &ab]));
    reject(create(&b, &d, &[&bc, &cd]));
    let mut inferred = create(&b, &c, &[&ab, &bc]);
    inferred["relation"]["basis"] = json!("inference");
    reject(inferred.clone());
    inferred["relation"]["reason"] = json!("架空の接続試験による推論");
    let mut first = create(&a, &b, &[&ab]);
    first["define_kind"] = definition();
    let edge = send("relation-edit", first);
    assert_eq!(
        cli(&dir, &["relation-edit"], Some(&create(&a, &b, &[&ab]))).unwrap_err(),
        "duplicate_claim"
    );
    let inferred_id = send("relation-edit", inferred)["id"].clone();
    let review = cli(&dir, &["dream-review", "reflection"], None).unwrap();
    assert!(review["items"].as_array().unwrap().iter().any(|m| {
        m["relations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == inferred_id && r["basis"] == "inference")
    }));
    send("relation-edit", create(&c, &d, &[&cd]));
    send("relation-edit", create(&d, &a, &[&da]));
    let query = |time: &str| {
        cli(&dir, &["inspect", "A", "--at", time, "--depth", "3"], None).unwrap()["relations"]
            .clone()
    };
    let found = query("2025-02-01T09:00:00.123+09:00");
    assert_eq!(found.as_array().unwrap().len(), 2);
    assert_eq!(found[1]["hop"], 2);
    assert_eq!(found[1]["basis"], "inference");
    assert_eq!(found[1]["sources"].as_array().unwrap().len(), 2);
    assert_eq!(
        query("2025-02-01T00:00:00.123000001Z")
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(query("2025-04-01T00:00:00Z").as_array().unwrap().len(), 1);
    assert!(cli(&dir, &["inspect", "A", "--depth", "4"], None).is_err());
    let index = || {
        cli(&dir, &["relation-index"], None).unwrap()["relations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == edge["id"])
            .unwrap()
            .clone()
    };
    let mention = index()["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["entity_id"] == a)
        .unwrap()
        .clone();
    send(
        "entity-edit",
        json!({"op":"unassign","mention_id":mention["id"],"version":mention["version"]}),
    );
    assert_eq!(query(instant), json!([]));
    assert_eq!(index()["state"], "assignment_changed");
    assert_eq!(
        cli(
            &dir,
            &["relation-index", "--state", "assignment_changed"],
            None
        )
        .unwrap()["relations"][0]["id"],
        edge["id"]
    );
    send(
        "entity-edit",
        json!({"op":"assign","mention_id":mention["id"],"version":2,"entity_id":a}),
    );
    assert_eq!(query(instant), json!([]));
    send(
        "relation-edit",
        json!({"op":"replace","id":edge["id"],"version":1,"relation":create(&a,&b,&[&ab])["relation"]}),
    );
    let mut expected = found;
    expected[0]["version"] = json!(2);
    assert_eq!(query(instant), expected);
    let mut retract = json!({"op":"retract","id":edge["id"],"version":1,"reason":"誤認"});
    assert_eq!(
        cli(&dir, &["relation-edit"], Some(&retract)).unwrap_err(),
        "version_conflict"
    );
    retract["version"] = json!(2);
    send("relation-edit", retract);
    assert_eq!(query(instant), json!([]));
    assert_eq!(index()["state"], "retracted");
}

#[test]
fn schema_six_restore_keeps_entity_ids_and_does_not_infer_relations_from_cooccurrence() {
    use irminsul::entities;
    let root = tempfile::tempdir().unwrap();
    let mut db = Connection::open(root.path().join("irminsul.sqlite3")).unwrap();
    for sql in [
        include_str!("../src/schema.sql"),
        include_str!("../src/dreaming.sql"),
        include_str!("../src/wiki.sql"),
        include_str!("../src/sources.sql"),
        include_str!("../src/forget.sql"),
        include_str!("../src/entities.sql"),
    ] {
        db.execute_batch(sql).unwrap();
    }
    let ids = ["service", "server"].map(|name| {
        entities::edit(
            &mut db,
            "local",
            serde_json::from_value(json!({"op":"create","name":name})).unwrap(),
        )
        .unwrap()["id"]
            .clone()
    });
    let mut input = record();
    input["entity_ids"] = json!(ids);
    let receipt = store::record(
        &mut db,
        "local",
        serde_json::from_value(input.clone()).unwrap(),
    )
    .unwrap();
    drop(db);
    let backup = cli(root.path(), &["backup"], None).unwrap();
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
    let copy = root.path().join("copy");
    assert_eq!(cli(root.path(), &["check"], None).unwrap()["schema"], 6);
    assert_eq!(
        cli(&copy, &["check", "--full"], None).unwrap()["schema"],
        store::SCHEMA
    );
    assert_eq!(cli(&copy, &["record"], Some(&input)).unwrap(), receipt);
    for id in ids {
        let found = cli(&copy, &["inspect", id.as_str().unwrap()], None).unwrap();
        assert_eq!(found["records"][0]["id"], receipt["id"]);
        assert_eq!(found["relations"], json!([]));
    }
}

#[test]
fn every_cited_endpoint_is_checked_and_forgetting_an_old_citation_removes_the_whole_relation() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let [a, b, c] = ["service", "server", "standby"]
        .map(|name| send("entity-edit", json!({"op":"create","name":name}))["id"].clone());
    let save = |to: &Value, text: &str| {
        send("record",json!({"request_id":Uuid::new_v4(),"entity_ids":[a,to],
        "valid_from":"2025-01-01T00:00:00Z","fact":{"text":text,"source":{"kind":"statement","reference":"架空の申告"}}}))["id"].clone()
    };
    let x = save(&b, "稼働先は一号機");
    let y = save(&b, "一号機で稼働を再確認");
    let z = save(&c, "稼働先は二号機との別の申告");
    let relation = |to: &Value, ids: &[&Value]| {
        json!({"from":a,"to":to,"kind":"runs_on","basis":"stated",
        "sources":ids.iter().map(|id|json!({"id":id,"version":1})).collect::<Vec<_>>()})
    };
    let edge = send(
        "relation-edit",
        json!({"op":"create","relation":relation(&b,&[&x,&y]),"define_kind":definition()}),
    );
    send(
        "relation-edit",
        json!({"op":"create","relation":relation(&c,&[&z])}),
    );
    let cmd = |args: &[&str]| cli(&dir, args, None).unwrap();
    let live = || {
        cmd(&["inspect", "service"])["relations"]
            .as_array()
            .unwrap()
            .clone()
    };
    assert_eq!(live().len(), 2);
    send(
        "entity-edit",
        json!({"op":"merge","id":b,"version":1,"into":a,"reason":"統合試験"}),
    );
    assert_eq!(live().len(), 1);
    let merged = cmd(&[
        "relation-index",
        "--entity",
        c.as_str().unwrap(),
        "--other",
        b.as_str().unwrap(),
    ]);
    assert_eq!(merged["relations"].as_array().unwrap().len(), 1);
    assert_eq!(merged["relations"][0]["from_id"], a);
    send(
        "entity-edit",
        json!({"op":"unmerge","id":b,"version":2,"reason":"解除試験"}),
    );
    assert_eq!(live().len(), 2);
    let second = cmd(&["inspect", y.as_str().unwrap()]);
    let mention = second["records"][0]["mentions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["entity_id"] == b)
        .unwrap();
    send(
        "entity-edit",
        json!({"op":"unassign","mention_id":mention["id"],"version":1}),
    );
    assert_eq!(live().len(), 1);
    assert_eq!(live()[0]["to"], c);
    send(
        "relation-edit",
        json!({"op":"replace","id":edge["id"],"version":1,"relation":relation(&b,&[&x])}),
    );
    assert_eq!(live().len(), 2);
    let deleted = cmd(&["forget", y.as_str().unwrap(), "--reason", "試験", "--yes"]);
    assert_eq!(deleted["removed_relations"], json!([edge["id"]]));
    assert_eq!(live().len(), 1);
    assert_eq!(
        cmd(&["relation-index", "--history"])["relations"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(cmd(&["check", "--full"])["integrity"], "ok");
}

#[test]
fn wiki_cross_topic_sections_links_cycles_moves_and_atomic_conflicts() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let run = |args: &[&str]| cli(&dir, args, None).unwrap();
    let edit = |pages: Value| cli(&dir, &["wiki-edit"], Some(&json!({"pages":pages})));
    let save = |text: &str| {
        cli(
            &dir,
            &["record"],
            Some(&json!({"request_id":Uuid::new_v4(),
       "fact":{"text":text,"source":{"kind":"statement","reference":"試験"}}})),
        )
        .unwrap()["id"]
            .clone()
    };
    let x = save("一号機の記録");
    let y = save("二号機の記録");
    let [a, b, c, s, t, u] = std::array::from_fn(|_| Uuid::new_v4().to_string());
    let mut first = json!({"id":s,"version":0,"markdown":"旧説明甲","questions":["非表示の問い"],"sources":[{"id":x,"version":1}]});
    let mut second =
        json!({"id":t,"version":0,"markdown":"独立した解説","sources":[{"id":y,"version":1}]});
    let mut alpha =
        json!({"id":a,"version":0,"title":"比較見出し","sections":[first,second],"links":[b]});
    let mut beta = json!({"id":b,"version":0,"title":"判断","links":[a],"sections":[{"id":u,"version":0,"markdown":"派生した結論","requires":[{"id":s,"version":1}]}]});
    let mut toc = json!({"id":c,"version":0,"title":"案内","links":[a,b]});
    assert_eq!(edit(json!([alpha])).unwrap_err(), "not_found");
    assert_eq!(run(&["wiki-index"])["pages"], json!([]));
    edit(json!([alpha, beta, toc])).unwrap();
    let page = |key: &str| run(&["inspect", key])["wiki"][0].clone();
    assert_eq!(page(&s)["id"], a);
    assert_eq!(page(&a)["backlinks"].as_array().unwrap().len(), 2);
    assert_eq!(page(&b)["sources"][0]["id"], x);
    assert_eq!(run(&["search", "非表示の問い"])["wiki"][0]["id"], a);
    assert_eq!(edit(json!([alpha])).unwrap_err(), "version_conflict");
    first["version"] = json!(1);
    second["version"] = json!(1);
    alpha["version"] = json!(1);
    alpha["sections"] = json!([first, second]);
    beta["version"] = json!(1);
    beta["sections"][0]["version"] = json!(1);
    toc["version"] = json!(1);
    let mut cycle = alpha.clone();
    cycle["sections"][0]["requires"] = json!([{"id":u,"version":1}]);
    assert!(edit(json!([toc, cycle])).is_err());
    assert_eq!(page(&c)["version"], 1);
    let mut invalid = beta.clone();
    invalid["sections"][0]["requires"][0]["version"] = json!(2);
    assert!(edit(json!([invalid])).is_err());
    // 旧ページから二つの行き先を案内し、移動した節への依存はそのまま保つ。
    alpha = json!({"id":a,"version":1,"title":"移転先","redirects":[b,c]});
    toc["sections"] = json!([first]);
    beta["sections"].as_array_mut().unwrap().push(second);
    edit(json!([alpha, beta, toc])).unwrap();
    assert_eq!(run(&["inspect", &a])["reference"]["state"], "redirect");
    let batch = run(&["inspect-many", &a, &s, &u, &s]);
    assert_eq!(batch["results"].as_array().unwrap().len(), 3);
    assert!(batch["results"][0].get("next_key").is_none());
    assert_eq!(batch["wiki"][&a]["redirects"], json!([b, c]));
    assert_eq!(batch["results"][1]["reference"]["page_id"], c);
    assert_eq!(batch["results"][1]["evidence_ids"], json!([x]));
    assert_eq!(batch["results"][2]["evidence_ids"], json!([x]));
    assert_eq!(batch["records"].as_object().unwrap().len(), 1);
    let moved = run(&["inspect", &s]);
    assert_eq!(
        moved["reference"],
        json!({"kind":"section","key":s,"state":"resolved","page_id":c})
    );
    assert_eq!(moved["evidence"][0]["id"], x);
    let via_requirement = run(&["inspect", &u]);
    assert_eq!(via_requirement["evidence"].as_array().unwrap().len(), 1);
    assert_eq!(via_requirement["evidence"][0]["id"], x);
    assert_eq!(
        cli(&dir, &["inspect", &a, "--history"], None).unwrap_err(),
        "wiki_requires_current_lookup"
    );
    assert_eq!(
        cli(&dir, &["inspect", &s, "--at", "2025-02-01T00:00:00Z"], None).unwrap_err(),
        "wiki_requires_current_lookup"
    );
    assert_eq!(page(&a)["redirects"], json!([b, c]));
    let targets = json!([{"id":b,"title":"判断"},{"id":c,"title":"案内"}]);
    assert_eq!(page(&a)["redirect_targets"], targets);
    assert_eq!(
        run(&["search", "移転先"])["wiki"][0]["redirect_targets"],
        targets
    );
    assert_eq!(page(&s)["id"], c);
    assert_eq!(page(&s)["sections"][0]["version"], 1);
    assert_eq!(page(&b)["state"], "current");
    assert_eq!(
        run(&["wiki-history", &a])["editions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let backup = run(&["backup"]);
    cli(
        root.path(),
        &[
            "restore",
            backup["backup"].as_str().unwrap(),
            "copy",
            "reader",
        ],
        None,
    )
    .unwrap();
    assert_eq!(
        cli(&root.path().join("copy"), &["inspect", &b], None).unwrap()["wiki"][0],
        page(&b)
    );
    let retract = json!({"request_id":Uuid::new_v4(),"id":x,"version":1,"reason":"試験",
        "revision":{"retract":{"source":{"kind":"statement","reference":"確認"}}}});
    cli(&dir, &["correct"], Some(&retract)).unwrap();
    let stale = run(&["inspect", &u]);
    assert_eq!(stale["reference"]["state"], "stale");
    assert_eq!(stale["evidence"], json!([]));
    assert_eq!(run(&["inspect", &b])["evidence"][0]["id"], y);
    assert_eq!(page(&c)["state"], "stale");
    assert_eq!(page(&c)["content_state"], "stale");
    assert!(page(&a).get("content_state").is_none());
    assert_eq!(
        page(&a)["redirect_targets"],
        json!([{"id":b,"title":null},{"id":c,"title":null}])
    );
    assert_eq!(page(&b)["state"], "partial");
    assert_eq!(page(&b)["content_state"], "partial");
    assert_eq!(page(&b)["markdown"], "独立した解説");
    assert!(page(&b)["title"].is_null());
    assert_eq!(page(&a)["state"], "current");
    for word in ["旧説明甲", "派生した結論", "非表示の問い", "判断", "案内"] {
        assert_eq!(run(&["search", word])["wiki"], json!([]), "{word}");
        assert!(!page(&b).to_string().contains(word));
    }
    let dry = run(&["forget", x.as_str().unwrap(), "--dry-run"]);
    let erased = run(&["forget", x.as_str().unwrap(), "--reason", "試験", "--yes"]);
    assert_eq!(dry["affected_wiki"], erased["affected_wiki"]);
    assert_eq!(page(&b)["markdown"], "独立した解説");
    assert_eq!(page(&a)["redirects"], json!([b]));
    let batch = run(&["inspect-many", &a, x.as_str().unwrap()]);
    assert_eq!(batch["results"][0]["next_key"], b);
    assert_eq!(batch["results"][1]["reference"]["state"], "not_found");
    assert_eq!(batch["results"][2]["evidence_ids"], json!([y]));
    assert!(!batch.to_string().contains("旧説明甲"));
    for id in [&a, &b, &c] {
        let h = run(&["wiki-history", id]).to_string();
        assert!(
            !h.contains("旧説明甲") && !h.contains("派生した結論") && !h.contains("非表示の問い")
        );
    }
    assert_eq!(run(&["check", "--full"])["integrity"], "ok");
    assert_eq!(edit(json!([{"version":0,"title":"再登録","sections":[{"version":0,"markdown":"旧説明甲","sources":[{"id":y,"version":1}]}]}])).unwrap_err(),"forgotten_claim");
}

#[test]
fn wiki_relation_and_mention_versions_guard_independent_sections() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let [a, b] = ["host", "client"]
        .map(|name| send("entity-edit", json!({"op":"create","name":name}))["id"].clone());
    let write = |text: &str| {
        send("record",json!({"request_id":Uuid::new_v4(),"entity_ids":[a,b],"valid_from":"2025-01-01T00:00:00Z",
        "fact":{"text":text,"source":{"kind":"statement","reference":"試験"}}}))["id"].clone()
    };
    let x = write("接続確認");
    let rel = send(
        "relation-edit",
        json!({"op":"create","define_kind":definition(),"relation":{"from":a,"to":b,"kind":"depends_on","basis":"stated","sources":[{"id":x,"version":1}]}}),
    );
    let doc = send(
        "wiki-edit",
        json!({"pages":[{"version":0,"title":"試験機材","sections":[
            {"version":0,"markdown":"依存説明","relations":[rel]},
            {"version":0,"markdown":"同定説明","entities":[a],"sources":[{"id":x,"version":1}]}
        ]}]}),
    );
    let id = doc["pages"][0]["id"].as_str().unwrap();
    let page = || cli(&dir, &["inspect", id], None).unwrap()["wiki"][0].clone();
    let extra = write("追加の記録");
    assert_eq!(page()["unreflected"][0]["id"], extra);
    send(
        "relation-edit",
        json!({"op":"retract","id":rel["id"],"version":1,"reason":"試験"}),
    );
    assert_eq!(page()["markdown"], "同定説明");
    let found = cli(&dir, &["inspect", x.as_str().unwrap()], None).unwrap();
    let m = found["records"][0]["mentions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["entity_id"] == a)
        .unwrap();
    send(
        "entity-edit",
        json!({"op":"unassign","mention_id":m["id"],"version":m["version"]}),
    );
    assert_eq!(page()["state"], "stale");
    assert!(!page().to_string().contains("同定説明"));
}

#[test]
fn legacy_wiki_can_be_promoted_without_changing_its_id_or_reviving_a_stale_claim() {
    let root = tempfile::tempdir().unwrap();
    let mut db = Connection::open(root.path().join("irminsul.sqlite3")).unwrap();
    for sql in [
        include_str!("../src/schema.sql"),
        include_str!("../src/dreaming.sql"),
        include_str!("../src/wiki.sql"),
        include_str!("../src/sources.sql"),
        include_str!("../src/forget.sql"),
        include_str!("../src/entities.sql"),
        include_str!("../src/relations.sql"),
    ] {
        db.execute_batch(sql).unwrap();
    }
    let rec = store::record(&mut db, "test", serde_json::from_value(record()).unwrap()).unwrap();
    let input = json!({"topic":"camera-a","markdown":"# 古い表題\n旧色の説明","sources":[{"id":rec["id"],"version":1}]});
    irminsul::wiki::publish(
        &mut db,
        "test",
        serde_json::from_value(input.clone()).unwrap(),
    )
    .unwrap();
    let change=store::correct(&mut db,"test",serde_json::from_value(json!({"id":rec["id"],"version":1,
        "request_id":Uuid::new_v4(),"reason":"訂正","revision":{"correct":{"replacement":{"text":"銀色","source":{"kind":"statement","reference":"再確認"}}}}})).unwrap()).unwrap();
    drop(db);
    let snap = cli(root.path(), &["backup"], None).unwrap();
    cli(
        root.path(),
        &["restore", snap["backup"].as_str().unwrap(), "copy", "test"],
        None,
    )
    .unwrap();
    let dir = root.path().join("copy");
    let read = |key: &str| cli(&dir, &["inspect", key], None).unwrap()["wiki"][0].clone();
    let migrated = read("camera-a");
    assert_eq!(migrated["state"], "stale");
    assert!(!migrated.to_string().contains("旧色"));
    let id = migrated["id"].as_str().unwrap();
    let mut update = json!({"pages":[{"id":id,"version":1,"title":"改訂版","sections":[{
        "id":migrated["sections"][0]["id"],"version":1,"markdown":"機材の解説",
        "sources":[{"id":change["new"]["id"],"version":1}]}]}]});
    cli(&dir, &["wiki-edit"], Some(&update)).unwrap();
    assert_eq!(read("camera-a")["id"], id);
    assert_eq!(read(id)["sections"][0]["version"], 2);
    assert!(cli(&dir, &["wiki-publish"], Some(&input)).is_err());
    assert_eq!(read(id)["version"], 2);
    update["pages"][0]["version"] = json!(2);
    update["pages"][0]["sections"][0]["version"] = json!(2);
    update["pages"][0]["sections"][0]["markdown"] = json!("再改訂");
    cli(&dir, &["wiki-edit"], Some(&update)).unwrap();
    assert_eq!(read(id)["version"], 3);
    cli(
        &dir,
        &["wiki-edit"],
        Some(&json!({"retire":[{"id":id,"version":3}]})),
    )
    .unwrap();
    assert!(read(id).is_null());
    assert_eq!(
        cli(&dir, &["wiki-history", id], None).unwrap()["editions"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn dreaming_example_tracks_section_revisions_across_pages_and_allows_link_cycles() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let cmd = |args: &[&str]| cli(&dir, args, None).unwrap();
    let skill = include_str!("../assets/irminsul-dreaming/SKILL.md");
    let mut batch: Value = skill
        .split("```json\n")
        .skip(1)
        .filter_map(|block| serde_json::from_str::<Value>(block.split_once("```")?.0).ok())
        .find(|v| v["pages"].is_array())
        .unwrap();
    let record = |text: &str| {
        let input = json!({"request_id":Uuid::new_v4(),"fact":{"text":text,
            "source":{"kind":"statement","reference":"試験用台帳"}}});
        cli(&dir, &["record"], Some(&input)).unwrap()["id"].clone()
    };
    batch["pages"][0]["sections"][0]["sources"][0]["id"] = record("一号機は屋外測定用");
    batch["pages"][0]["sections"][1]["sources"][0]["id"] = record("二号機は屋内専用");
    let receipt = cli(&dir, &["wiki-edit"], Some(&batch)).unwrap();
    assert_eq!(receipt["pages"].as_array().unwrap().len(), 2);
    let a = batch["pages"][0]["id"].as_str().unwrap();
    let b = batch["pages"][1]["id"].as_str().unwrap();
    let read = |id: &str| cmd(&["inspect", id])["wiki"][0].clone();
    for (from, to) in [(a, b), (b, a)] {
        let page = read(from);
        assert_eq!(page["links"], json!([to]));
        assert!(
            page["markdown"]
                .as_str()
                .unwrap()
                .contains(&format!("](/wiki/{to})"))
        );
        assert_eq!(read(to)["backlinks"], json!([from]));
    }
    assert_eq!(read(b)["state"], "current");
    let question = read(b)["questions"][0].as_str().unwrap().to_owned();
    assert_eq!(cmd(&["search", &question])["wiki"][0]["id"], b);
    let latest = |id: &str| {
        cmd(&["wiki-history", id])["editions"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["page"]
            .clone()
    };
    let mut primary = latest(a);
    primary["sections"][0]["markdown"] = json!(format!(
        "一号機は屋外測定用。[雨天時の確認事項](/wiki/{b})を参照。"
    ));
    cli(&dir, &["wiki-edit"], Some(&json!({"pages":[primary]}))).unwrap();
    assert_eq!(read(b)["state"], "stale");
    assert_eq!(read(a)["state"], "current");
    assert_eq!(read(a)["sections"][1]["version"], 1);
    assert_eq!(cmd(&["search", &question])["wiki"], json!([]));
    let mut dependent = latest(b);
    dependent["sections"][0]["requires"][0]["version"] = json!(2);
    cli(&dir, &["wiki-edit"], Some(&json!({"pages":[dependent]}))).unwrap();
    assert_eq!(read(b)["state"], "current");
    assert_eq!(cmd(&["search", "防水等級"])["wiki"][0]["id"], b);

    // 部分的な回答では、残る問いと新たな根拠を一緒に公開する。
    let rating = record("一号機の防水等級は IPX4");
    let mut revised = latest(b);
    let section = &mut revised["sections"][0];
    section["sources"] = json!([{"id":rating,"version":1}]);
    section["markdown"] = json!(format!(
        "[試験機の比較](/wiki/{a})で候補とした一号機の防水等級は IPX4。雨天試験の条件は未確認。"
    ));
    section["questions"] = json!(["雨天試験の条件は何か"]);
    cli(&dir, &["wiki-edit"], Some(&json!({"pages":[revised]}))).unwrap();
    let updated = read(b);
    assert_eq!(updated["questions"], json!(["雨天試験の条件は何か"]));
    assert_eq!(updated["sections"][0]["sources"][0]["id"], rating);
    assert_eq!(cmd(&["search", &question])["wiki"], json!([]));
    assert_eq!(cmd(&["search", "IPX4"])["wiki"][0]["id"], b);
    assert_eq!(cmd(&["check", "--full"])["integrity"], "ok");
}

#[test]
fn identify_groups_creates_and_assigns_atomically() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let run = |args: &[&str]| cli(&dir, args, None).unwrap();
    let edit = |v: &Value| cli(&dir, &["entity-edit"], Some(v));
    let mut groups = vec![];
    for i in 0..4 {
        let mut refs = vec![];
        for j in 0..if i == 3 { 2 } else { 1 } {
            let saved = cli(&dir,&["record"],Some(&json!({"request_id":Uuid::new_v4(),
                "mentions":[format!("試験機{i}")],"fact":{"text":format!("観測{i}-{j}"),"source":{"kind":"statement","reference":"台帳"}}}))).unwrap();
            let r = run(&["inspect", saved["id"].as_str().unwrap()]);
            refs.push(json!({"id":r["records"][0]["mentions"][0]["id"],"version":1}));
        }
        groups.push(
            json!({"name":format!("機器{i}"),"aliases":[format!("別名{i}")],"mentions":refs}),
        );
    }
    let batch = json!({"op":"identify","groups":groups});
    let before = run(&["entity-index"]);
    let mut bad = batch.clone();
    bad["groups"][3]["mentions"][1]["version"] = json!(2);
    assert_eq!(edit(&bad).unwrap_err(), "version_conflict");
    assert_eq!(run(&["entity-index"]), before);
    bad["groups"][3]["mentions"][1] = groups[0]["mentions"][0].clone();
    assert_eq!(edit(&bad).unwrap_err(), "version_conflict");
    assert_eq!(run(&["entity-index"]), before);
    let created = edit(&batch).unwrap();
    assert_eq!(created["entities"].as_array().unwrap().len(), 4);
    assert_eq!(created["entities"][3]["assignments"][1]["version"], 2);
    assert_eq!(
        run(&["inspect", "別名3"])["records"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let after = run(&["entity-index"]);
    assert_eq!(after["pending_memory_ids"], json!([]));
    assert_eq!(edit(&batch).unwrap_err(), "version_conflict");
    assert_eq!(run(&["entity-index"]), after);
}

#[test]
fn independent_reviews_hide_stale_material_and_reject_replayed_work() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let run = |args: &[&str]| cli(&dir, args, None).unwrap();
    let review = |mode: &str| run(&["dream-review", mode]);
    assert!(review("structure")["token"].is_null());
    assert!(cli(&dir, &["dream-review", "unknown"], None).is_err());
    let save = |kind: &str| {
        cli(
            &dir,
            &["record"],
            Some(&json!({"request_id":Uuid::new_v4(),
        "fact":{"text":"屋外用の仮説","source":{"kind":kind,"reference":"架空の候補"}}})),
        )
        .unwrap()["id"]
            .clone()
    };
    let x = save("inference");
    let y = save("observation");
    finish_changes(&dir, &changes(&dir)).unwrap();
    let draft = json!({"pages":[{"title":"野外の比較","version":0,"sections":[{"version":0,
        "markdown":"推論の要約","questions":["雨天も可能か"],"sources":[{"id":x,"version":1}]}]}]});
    cli(&dir, &["wiki-edit"], Some(&draft)).unwrap();
    assert_eq!(
        cli(&dir, &["wiki-edit"], Some(&draft)).unwrap_err(),
        "duplicate_claim"
    );
    for _ in 0..2 {
        cli(
            &dir,
            &["entity-edit"],
            Some(&json!({"op":"create","name":"同名機"})),
        )
        .unwrap();
    }
    let batch = review("structure");
    let items = batch["items"].as_array().unwrap();
    assert_eq!(items.len(), 5);
    assert_eq!(items[0]["same_name"], json!([items[1]["id"]]));
    let orphan = items.iter().find(|r| r["id"] == y).unwrap();
    assert_eq!(orphan["isolated"], true);
    assert_eq!(orphan["same_text"], json!([x]));
    assert_eq!(items[4]["isolated"], true);
    assert_eq!(items[4]["questions"], json!(["雨天も可能か"]));
    assert_eq!(items[4]["summary"], "推論の要約");
    assert_eq!(items[4]["sources"][0]["kind"], "inference");
    let reflect = review("reflection");
    assert!(
        reflect["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["id"] == x && v["fact"]["source"]["kind"] == "inference")
    );
    assert_eq!(run(&["stats"])["pending_changes"], 0);
    let finish = |mode: &str, batch: &Value| {
        cli(
            &dir,
            &["finish-review", mode, batch["token"].as_str().unwrap()],
            None,
        )
    };
    assert_eq!(
        finish("structure", &reflect).unwrap_err(),
        "version_conflict"
    );
    assert_eq!(finish("structure", &batch).unwrap()["complete"], true);
    assert_eq!(finish("structure", &batch).unwrap_err(), "version_conflict");
    assert_eq!(review("reflection"), reflect);
    let next = review("structure");
    cli(&dir,&["correct"],Some(&json!({"request_id":Uuid::new_v4(),"id":x,"version":1,
        "reason":"確認","revision":{"retract":{"source":{"kind":"statement","reference":"試験"}}}}))).unwrap();
    assert_eq!(finish("structure", &next).unwrap_err(), "version_conflict");
    assert_eq!(
        finish("reflection", &reflect).unwrap_err(),
        "version_conflict"
    );
    for mode in ["structure", "reflection"] {
        let after = review(mode);
        for hidden in ["雨天も可能か", "野外の比較", "推論の要約"] {
            assert!(!after.to_string().contains(hidden));
        }
        finish(mode, &after).unwrap();
    }
    assert_eq!(run(&["stats"])["pending_changes"], 1);
    assert_eq!(run(&["stats"])["last_dream"], 2);
}

#[test]
fn review_progress_survives_restore_and_forget_restarts_the_scan() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let run = |args: &[&str]| cli(&dir, args, None).unwrap();
    for i in 0..27 {
        cli(&dir,&["record"],Some(&json!({"request_id":Uuid::new_v4(),
            "fact":{"text":format!("標本{i}"),"source":{"kind":"statement","reference":"架空台帳"}}}))).unwrap();
    }
    let first = run(&["dream-review", "reflection"]);
    assert_eq!(first["items"].as_array().unwrap().len(), 25);
    assert_eq!(first, run(&["dream-review", "reflection"]));
    assert_eq!(
        run(&[
            "finish-review",
            "reflection",
            first["token"].as_str().unwrap()
        ])["complete"],
        false
    );
    let rest = run(&["dream-review", "reflection"]);
    assert_eq!(rest["items"].as_array().unwrap().len(), 2);
    assert_eq!(rest["after"], first["through"]);
    assert_eq!(run(&["dream-review", "structure"])["after"], "");
    let backup = run(&["backup"]);
    cli(
        root.path(),
        &[
            "restore",
            backup["backup"].as_str().unwrap(),
            "copy",
            "reader",
        ],
        None,
    )
    .unwrap();
    let copy = root.path().join("copy");
    assert_eq!(
        cli(&copy, &["dream-review", "reflection"], None).unwrap(),
        rest
    );
    assert_eq!(
        cli(
            &copy,
            &[
                "finish-review",
                "reflection",
                rest["token"].as_str().unwrap()
            ],
            None
        )
        .unwrap()["complete"],
        true
    );
    assert_eq!(
        cli(&copy, &["dream-review", "reflection"], None).unwrap()["after"],
        ""
    );
    let id = first["items"][24]["id"].as_str().unwrap();
    run(&["forget", id, "--dry-run"]);
    assert_eq!(rest, run(&["dream-review", "reflection"]));
    run(&["forget", id, "--reason", "試験", "--yes"]);
    let reset = run(&["dream-review", "reflection"]);
    assert_eq!(reset["after"], "");
    assert!(!reset.to_string().contains(id));
    assert!(
        cli(
            &dir,
            &[
                "finish-review",
                "reflection",
                rest["token"].as_str().unwrap()
            ],
            None
        )
        .is_err()
    );
}

#[test]
fn restoring_schema_eight_adds_empty_reviews_and_preserves_daily_progress() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "old", "editor"], None).unwrap();
    let old = root.path().join("old");
    let record = cli(
        &old,
        &["record"],
        Some(&json!({"request_id":Uuid::new_v4(),"fact":{
        "text":"移行試験","source":{"kind":"observation","reference":"架空の資料"}}})),
    )
    .unwrap();
    finish_changes(&old, &changes(&old)).unwrap();
    rusqlite::Connection::open(old.join("irminsul.sqlite3"))
        .unwrap()
        .execute_batch(&format!(
            "{} DROP TABLE review_progress; DROP INDEX memory_duplicates; PRAGMA user_version=8;",
            DROP_VOCABULARY
        ))
        .unwrap();
    assert!(
        cli(&old, &["dream-review", "structure"], None)
            .unwrap_err()
            .contains("backup and restore")
    );
    let backup = cli(&old, &["backup"], None).unwrap();
    cli(
        root.path(),
        &[
            "restore",
            backup["backup"].as_str().unwrap(),
            "copy",
            "reader",
        ],
        None,
    )
    .unwrap();
    let copy = root.path().join("copy");
    assert_eq!(cli(&old, &["check"], None).unwrap()["schema"], 8);
    assert_eq!(
        cli(&copy, &["check", "--full"], None).unwrap()["schema"],
        store::SCHEMA
    );
    assert_eq!(cli(&copy, &["stats"], None).unwrap()["last_dream"], 1);
    for mode in ["structure", "reflection"] {
        let review = cli(&copy, &["dream-review", mode], None).unwrap();
        assert_eq!(review["after"], "");
        assert_eq!(review["items"][0]["id"], record["id"]);
    }
}

#[tokio::test]
async fn viewer_checks_identity_and_follows_publication_changes() {
    use std::io::{BufRead, BufReader};
    struct Viewer(std::process::Child);
    impl Drop for Viewer {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "local"], None).unwrap();
    let dir = root.path().join("tree");
    let entity = cli(
        &dir,
        &["entity-edit"],
        Some(&json!({"op":"create","name":"北館"})),
    )
    .unwrap()["id"]
        .clone();
    let mut input = record();
    input["entity_ids"] = json!([entity]);
    let memory = cli(&dir, &["record"], Some(&input)).unwrap()["id"].clone();
    let page = Uuid::new_v4();
    let section = Uuid::new_v4();
    let edit = json!({"pages":[{"id":page,"version":0,"title":"機材一覧","sections":[
        {"id":section,"version":0,"markdown":"**展示機材**\n\n<script>alert(1)</script>\n\n![外部](https://example.test/image) [危険](javascript:alert)",
        "sources":[{"id":memory,"version":1}],"entities":[entity]}]}]});
    cli(&dir, &["wiki-edit"], Some(&edit)).unwrap();
    assert!(cli(&dir, &["wiki-serve"], None).is_err());
    assert!(
        cli(
            &dir,
            &["wiki-serve", "--login", "test", "--listen", "0.0.0.0:0"],
            None
        )
        .is_err()
    );
    let mut server = Viewer(
        Command::new(env!("CARGO_BIN_EXE_irminsul"))
            .current_dir(&dir)
            .args([
                "wiki-serve",
                "--listen",
                "127.0.0.1:0",
                "--login",
                "reader",
                "--home",
                &page.to_string(),
            ])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let line = BufReader::new(server.0.stderr.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    let base = line
        .split_whitespace()
        .find(|s| s.starts_with("http://"))
        .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let get = |path: &str| client.get(format!("{base}{path}"));
    let header = "Tailscale-User-Login";
    for path in ["/", "/wiki", "/stars.js", "/wiki/search"] {
        assert_eq!(get(path).send().await.unwrap().status(), 403);
        assert_eq!(
            get(path)
                .header(header, "other")
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
        assert_eq!(
            get(path)
                .header(header, "reader")
                .header(header, "other")
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
    }
    let read = async |path: &str| {
        let reply = get(path).header(header, "reader").send().await.unwrap();
        assert_eq!(reply.status(), 200, "{path}");
        assert_eq!(reply.headers()["cache-control"], "no-store");
        reply.text().await.unwrap()
    };
    let map = read("/").await;
    assert!(map.contains("北館") && map.contains("機材一覧") && map.contains("根拠で言及"));
    assert!(!map.contains("白いカメラ") && !map.contains("展示機材"));
    let article = read("/wiki").await;
    assert!(article.contains("<strong>展示機材</strong>") && article.contains("白いカメラ"));
    let mut price = record();
    price["entity_ids"] = json!([entity]);
    price["fact"]["text"] = json!("購入価格は300円");
    cli(&dir, &["record"], Some(&price)).unwrap();
    let pending = read("/wiki").await;
    assert!(pending.contains("根拠は有効") && pending.contains("未確認 1件"));
    let snapshot = cli(&dir, &["wiki-review", &page.to_string()], None).unwrap();
    let mut item = snapshot["review"]["items"][0].clone();
    item["decision"] = json!("excluded");
    item["reason"] = json!("other_question");
    cli(
        &dir,
        &["wiki-review"],
        Some(&json!({"id":page,"version":1,"items":[item],
        "editorial":{"result":"checked","token":snapshot["token"]}})),
    )
    .unwrap();
    let checked = read("/wiki").await;
    assert!(checked.contains("見送り · 別の問い") && checked.contains("購入価格は300円"));
    assert!(checked.contains("第1版を点検") && !checked.contains("未確認 1件"));
    let snapshot = cli(&dir, &["wiki-review", &page.to_string()], None).unwrap();
    let update = candidate(&snapshot["review"]["items"][0], "needs_update", "answer");
    cli(
        &dir,
        &["wiki-review"],
        Some(&json!({"id":page,"version":1,"items":[update]})),
    )
    .unwrap();
    let mut revised = edit.clone();
    revised["pages"][0]["version"] = json!(1);
    revised["pages"][0]["sections"][0]["version"] = json!(1);
    revised["pages"][0]["title"] = json!("機材一覧 改訂版");
    cli(&dir, &["wiki-edit"], Some(&revised)).unwrap();
    for path in ["/wiki/pages", "/wiki"] {
        let body = read(path).await;
        assert!(body.contains("未確認のうち 前回要更新 1件"), "{path}");
        assert!(!body.contains("未確認のうち 前回保留"));
    }
    assert!(
        !article.contains("<script>alert")
            && !article.contains("javascript:")
            && !article.contains("<img")
    );
    let detail = format!("/graph/page/{page}");
    let target = format!("/graph/entity/{}", entity.as_str().unwrap());
    for path in [
        &detail,
        &target,
        &format!("/graph/section/{section}"),
        &format!("/sections/{section}"),
    ] {
        assert!(read(path).await.contains("白いカメラ"));
    }
    // 見出しのない旧形式の記事も、未引用の価格だけではトピック名を伏せない。
    let legacy = json!({"topic":"camera-a","markdown":"機器の説明",
        "sources":[{"id":memory,"version":1}]});
    cli(&dir, &["wiki-publish"], Some(&legacy)).unwrap();
    let lookup = cli(&dir, &["inspect", "camera-a"], None).unwrap();
    let old_page = lookup["wiki"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["topic"] == "camera-a")
        .unwrap();
    assert_eq!(old_page["state"], "partial");
    assert_eq!(old_page["content_state"], "current");
    let legacy_path = format!("/wiki/{}", old_page["id"].as_str().unwrap());
    assert!(read(&legacy_path).await.contains("<h1>camera-a</h1>"));
    assert!(read("/wiki/pages").await.contains("camera-a"));
    let retract = json!({"id":memory,"request_id":Uuid::new_v4(),"version":1,"reason":"取り違え",
        "revision":{"retract":{"source":{"kind":"statement","reference":"照合"}}}});
    cli(&dir, &["correct"], Some(&retract)).unwrap();
    assert!(!read(&legacy_path).await.contains("camera-a"));
    assert!(!read("/wiki/pages").await.contains("camera-a"));
    for path in [
        "/",
        "/wiki",
        "/wiki/pages",
        &detail,
        &target,
        &format!("/wiki/{page}"),
    ] {
        let body = read(path).await;
        for old in ["白いカメラ", "展示機材", "機材一覧", "根拠で言及"] {
            assert!(!body.contains(old), "{path} leaked {old}");
        }
    }
    assert!(read("/wiki").await.contains("<h1>全ページ一覧</h1>"));
}

fn candidate(item: &Value, decision: &str, reason: &str) -> Value {
    json!({"id":item["id"],"version":item["version"],"token":item["token"],
        "decision":decision,"reason":reason})
}

#[test]
fn wiki_reviews_are_page_local_and_conflicts_roll_back_the_batch() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let read = |args: &[&str]| cli(&dir, args, None).unwrap();
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let apply = |v: Value| cli(&dir, &["wiki-review"], Some(&v));
    let entity = send("entity-edit", json!({"op":"create","name":"機器A"}))["id"].clone();
    let add = |description: &str| {
        let mut input = record();
        input["fact"]["text"] = json!(description);
        input["entity_ids"] = json!([entity]);
        send("record", input)["id"].clone()
    };
    let host = add("画像を配信");
    let price = add("価格は300円");
    let [a, b, s] = std::array::from_fn(|_| Uuid::new_v4().to_string());
    let mut article = json!({"id":a,"version":0,"title":"写真配信","sections":[{"id":s,
        "version":0,"markdown":"機器Aから配信","entities":[entity],"sources":[{"id":host,"version":1}]}]});
    send(
        "wiki-edit",
        json!({"pages":[article,{"id":b,"version":0,"title":"資産","sections":[
        {"version":0,"markdown":"機器Aの価格","sources":[{"id":price,"version":1}]}]}]}),
    );
    let review = || read(&["wiki-review", &a]);
    let first = review();
    let exclude = candidate(&first["review"]["items"][0], "excluded", "other_question");
    let check = |snapshot: &Value| json!({"result":"checked","token":snapshot["token"]});
    let new_id = add("配信先を変更");
    let before = changes(&dir);
    let structure = read(&["dream-review", "structure"]);
    // ページ全体の点検と違い、一件の判断は無関係な新着と両立する。
    assert_eq!(
        apply(json!({"id":a,"version":1,"items":[exclude],"editorial":check(&first)})).unwrap_err(),
        "version_conflict"
    );
    assert_eq!(review()["review"]["counts"]["unreviewed"], 2);
    let batch = json!({"id":a,"version":1,"items":[exclude]});
    assert_eq!(apply(batch.clone()).unwrap()["changed"], 1);
    assert_eq!(apply(batch).unwrap_err(), "version_conflict");
    let current = review();
    assert_eq!(current["content_state"], "current");
    let same = candidate(&current["review"]["items"][0], "excluded", "other_question");
    assert_eq!(
        apply(json!({"id":a,"version":1,"items":[same]})).unwrap()["changed"],
        0
    );
    assert_eq!(review(), current);
    let update = candidate(&current["review"]["items"][1], "needs_update", "answer");
    assert_eq!(update["id"], new_id);
    assert_eq!(
        apply(json!({"id":a,"version":1,"items":[update],"editorial":check(&current)}))
            .unwrap_err(),
        "invalid_input"
    );
    assert_eq!(review(), current);
    let mut invalid = update.clone();
    invalid["reason"] = json!("other_question");
    assert_eq!(
        apply(json!({"id":a,"version":1,"items":[invalid]})).unwrap_err(),
        "invalid_input"
    );
    apply(json!({"id":a,"version":1,"items":[update]})).unwrap();
    let second = read(&["wiki-review", &b]);
    apply(json!({"id":b,"version":1,"editorial":{"result":"revise","token":second["token"]}}))
        .unwrap();
    let many = read(&["inspect-many", &a, &b]);
    assert_eq!(many["wiki"][&a]["state"], "partial");
    assert_eq!(many["wiki"][&a]["content_state"], "current");
    assert_eq!(many["wiki"][&a]["unreflected_ids"], json!([price, new_id]));
    assert_eq!(
        many["wiki"][&a]["review"]["counts"],
        json!({"excluded":1,"needs_update":1,"unreviewed":0,"deferred":0})
    );
    assert_eq!(many["wiki"][&b]["editorial"]["result"], "revise");
    assert_eq!(many["wiki"][&b]["sources"][0]["id"], price);
    assert!(
        many["records"][price.as_str().unwrap()]
            .get("decision")
            .is_none()
    );
    assert!(!many.to_string().contains("\"token\""));
    assert_eq!(changes(&dir), before);
    assert_eq!(
        read(&["wiki-history", &a])["editions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        cli(
            &dir,
            &[
                "finish-review",
                "structure",
                structure["token"].as_str().unwrap()
            ],
            None
        )
        .unwrap_err(),
        "version_conflict"
    );
    let prev = review();
    apply(json!({"id":a,"version":1,"editorial":{"result":"revise","token":prev["token"]}}))
        .unwrap();
    article["version"] = json!(1);
    article["sections"][0]["version"] = json!(1);
    article["sections"][0]["markdown"] = json!("機器Aで写真配信");
    send("wiki-edit", json!({"pages":[article]}));
    let revised = review();
    assert!(revised["editorial"].is_null());
    assert_eq!(revised["review"]["counts"]["unreviewed"], 2);
    assert_eq!(revised["review"]["items"][1]["previous"], "needs_update");
    assert_eq!(
        apply(json!({"id":a,"version":2,"editorial":check(&revised)})).unwrap_err(),
        "invalid_input"
    );
    let hold = candidate(
        &revised["review"]["items"][1],
        "deferred",
        "insufficient_evidence",
    );
    apply(json!({"id":a,"version":2,"items":[hold]})).unwrap();
    let mut cancel = candidate(&review()["review"]["items"][1], "unreviewed", "");
    cancel.as_object_mut().unwrap().remove("reason");
    apply(json!({"id":a,"version":2,"items":[cancel]})).unwrap();
    assert_eq!(review()["review"]["counts"]["unreviewed"], 2);
}

#[test]
fn wiki_review_migration_restore_and_forget_keep_evidence_separate() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "old", "editor"], None).unwrap();
    let old = root.path().join("old");
    let source = cli(&old, &["record"], Some(&record())).unwrap();
    let mut extra = record();
    extra["fact"]["text"] = json!("旧い価格");
    let price = cli(&old, &["record"], Some(&extra)).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    cli(&old,&["wiki-publish"],Some(&json!({"topic":"camera-a","markdown":"# カメラ","sources":[{"id":source["id"],"version":1}]}))).unwrap();
    let id = cli(&old, &["inspect", "camera-a"], None).unwrap()["wiki"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    Connection::open(old.join("irminsul.sqlite3")).unwrap().execute_batch(
        "DROP TRIGGER clear_article_check; DROP TABLE article_checks; DROP TABLE article_decisions; PRAGMA user_version=11;").unwrap();
    let restore = |dir: &Path, name: &str| {
        let file = cli(dir, &["backup"], None).unwrap();
        cli(
            root.path(),
            &["restore", file["backup"].as_str().unwrap(), name, "editor"],
            None,
        )
        .unwrap();
        root.path().join(name)
    };
    let dir = restore(&old, "tree");
    assert_eq!(cli(&old, &["check"], None).unwrap()["schema"], 11);
    let read = |args: &[&str]| cli(&dir, args, None).unwrap();
    let review = || read(&["wiki-review", &id]);
    let snapshot = review();
    assert_eq!(snapshot["review"]["counts"]["unreviewed"], 1);
    assert!(snapshot["editorial"].is_null());
    let choice = candidate(&snapshot["review"]["items"][0], "excluded", "no_impact");
    let saved = cli(
        &dir,
        &["wiki-review"],
        Some(&json!({"id":id,"version":1,
        "editorial":{"token":snapshot["token"],"result":"checked"},"items":[choice]})),
    )
    .unwrap();
    assert_eq!(saved["changed"], 2);
    let copy = restore(&dir, "copy");
    assert_eq!(cli(&copy, &["wiki-review", &id], None).unwrap(), review());
    let preview = read(&["forget", &price, "--dry-run"]);
    assert_eq!(preview["affected_wiki"][0]["removed_decision"], price);
    assert_eq!(review()["review"]["counts"]["excluded"], 1);
    let receipt = read(&["forget", &price, "--yes", "--reason", "試験"]);
    assert_eq!(preview["affected_wiki"], receipt["affected_wiki"]);
    assert_eq!(review()["review"]["items"], json!([]));
    assert_eq!(review()["editorial"]["result"], "checked");
    assert_eq!(read(&["check", "--full"])["schema"], 12);
    let db = Connection::open(dir.join("irminsul.sqlite3")).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM article_decisions", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn wiki_review_rechecks_only_changed_candidates_and_preserves_source_warnings() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let read = |args: &[&str]| cli(&dir, args, None).unwrap();
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let a = send("entity-edit", json!({"op":"create","name":"機器A"}))["id"].clone();
    let file = dir.join("sources/gear.md");
    std::fs::write(&file, "価格台帳").unwrap();
    let doc = read(&["source-register", "gear.md"]);
    let doc_id = doc["id"].as_str().unwrap();
    let source = send("record", record());
    let mut price = record();
    price["fact"]["text"] = json!("価格は100円");
    price["fact"]["source"]["document"] = json!({"id":doc_id,"version":1});
    let price_id = send("record", price)["id"].clone();
    let mut label = record();
    label["fact"]["text"] = json!("備品の別名");
    label["mentions"] = json!(["試作機"]);
    send("record", label);
    send(
        "wiki-publish",
        json!({"topic":"camera-a","markdown":"# 機材","sources":[{"id":source["id"],"version":1}]}),
    );
    let original = read(&["inspect", "camera-a"]);
    let page = original["wiki"][0]["id"].as_str().unwrap();
    let mention = &original["wiki"][0]["unreflected"][1]["mentions"][0];
    let review = || read(&["wiki-review", page]);
    let initial = review();
    let exclude =
        |i: usize| candidate(&initial["review"]["items"][i], "excluded", "other_question");
    send(
        "wiki-review",
        json!({"id":page,"version":1,"items":[exclude(0),exclude(1)]}),
    );
    assert_eq!(review()["review"]["counts"]["excluded"], 2);
    send(
        "entity-edit",
        json!({"op":"assign","mention_id":mention["id"],"version":1,"entity_id":a}),
    );
    let reassigned = review();
    assert_eq!(reassigned["review"]["items"][0]["decision"], "excluded");
    assert_eq!(reassigned["review"]["items"][1]["decision"], "unreviewed");
    std::fs::write(&file, "台帳の新版").unwrap();
    read(&["source-register", "gear.md"]);
    assert_eq!(review()["review"]["counts"]["unreviewed"], 2);
    assert_eq!(review()["content_state"], "current");
    let pending = candidate(
        &review()["review"]["items"][0],
        "deferred",
        "insufficient_evidence",
    );
    send(
        "wiki-review",
        json!({"id":page,"version":1,"items":[pending]}),
    );
    read(&["source-finish", doc_id, "2"]);
    let reset = review();
    assert_eq!(reset["review"]["items"][0]["previous"], "deferred");
    assert_eq!(reset["review"]["counts"]["unreviewed"], 2);

    let id = Uuid::new_v4().to_string();
    send(
        "wiki-edit",
        json!({"pages":[{"id":id,"version":0,"title":"台帳の説明","sections":[
        {"version":0,"markdown":"価格の説明","sources":[{"id":price_id,"version":1}]},
        {"version":0,"markdown":"機種の説明","sources":[{"id":source["id"],"version":1}]}]}]}),
    );
    std::fs::write(&file, "台帳の第3版").unwrap();
    read(&["source-register", "gear.md"]);
    assert_eq!(
        read(&["wiki-review", &id])["content_state"],
        "pending_review"
    );
    send(
        "correct",
        json!({"request_id":Uuid::new_v4(),"id":source["id"],"version":1,"reason":"試験",
        "revision":{"retract":{"source":{"kind":"statement","reference":"確認"}}}}),
    );
    let partial = read(&["inspect", &id])["wiki"][0].clone();
    assert_eq!(partial["content_state"], "partial");
    assert_eq!(partial["pending_sources"][0]["latest_version"], 3);
    assert_eq!(partial["markdown"], "価格の説明");
    let token = read(&["wiki-review", &id])["token"].clone();
    assert_eq!(
        cli(
            &dir,
            &["wiki-review"],
            Some(&json!({"id":id,"version":1,
        "editorial":{"result":"checked","token":token}}))
        )
        .unwrap_err(),
        "invalid_input"
    );
}

fn review_fixture(dir: &Path) -> (String, Value, Value) {
    let send = |cmd: &str, input: Value| cli(dir, &[cmd], Some(&input)).unwrap();
    let source = send("record", record());
    let mut second = record();
    second["fact"]["text"] = json!("予備電池も付属");
    let extra = send("record", second);
    let cite = |r: Value| json!({"id":r["id"],"version":1});
    let a = cite(source);
    send(
        "wiki-publish",
        json!({"topic":"camera-a","markdown":"白いカメラ","sources":[a]}),
    );
    let page = cli(dir, &["inspect", "camera-a"], None).unwrap()["wiki"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    (page, a, cite(extra))
}

#[test]
fn review_regression_cancellation_does_not_revive_old_tokens() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let (id, _, _) = review_fixture(&dir);
    let read = || cli(&dir, &["wiki-review", &id], None).unwrap();
    let apply = |v: Value| cli(&dir, &["wiki-review"], Some(&v));
    let first = read();
    let old_item = candidate(&first["review"]["items"][0], "excluded", "no_impact");
    let old_check = json!({"result":"checked","token":first["token"]});
    let cancel = |snapshot: &Value| {
        let item = &snapshot["review"]["items"][0];
        json!({"id":id,"version":1,
            "items":[{"id":item["id"],"version":1,"token":item["token"],"decision":"unreviewed"}],
            "editorial":{"result":"unreviewed","token":snapshot["token"]}})
    };
    assert_eq!(apply(cancel(&first)).unwrap()["changed"], 0);
    assert_eq!(
        apply(json!({"id":id,"version":1,"items":[old_item],"editorial":old_check})).unwrap()["changed"],
        2
    );
    assert_eq!(apply(cancel(&read())).unwrap()["changed"], 2);
    let cleared = read();
    assert!(cleared["editorial"].is_null());
    assert_eq!(cleared["review"]["counts"]["unreviewed"], 1);
    assert_eq!(apply(cancel(&cleared)).unwrap()["changed"], 0);
    assert_eq!(
        apply(json!({"id":id,"version":1,"items":[old_item]})).unwrap_err(),
        "version_conflict"
    );
    assert_eq!(
        apply(json!({"id":id,"version":1,"editorial":old_check})).unwrap_err(),
        "version_conflict"
    );
    assert_eq!(read(), cleared);
    // 候補を変更しない点検だけの往復でも、ページの照合値は戻らない。
    let check =
        json!({"id":id,"version":1,"editorial":{"result":"checked","token":cleared["token"]}});
    apply(check.clone()).unwrap();
    assert_eq!(apply(cancel(&read())).unwrap()["changed"], 1);
    assert_eq!(apply(check).unwrap_err(), "version_conflict");
    assert_eq!(read()["review"], cleared["review"]);
}

#[test]
fn review_regression_citation_resolves_previous_decisions() {
    for legacy in [true, false] {
        let root = tempfile::tempdir().unwrap();
        cli(root.path(), &["init", "tree", "editor"], None).unwrap();
        let dir = root.path().join("tree");
        let (id, a, b) = review_fixture(&dir);
        let read = || cli(&dir, &["wiki-review", &id], None).unwrap();
        let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
        let publish = |version: i64, sources: Value| {
            if legacy {
                send(
                    "wiki-publish",
                    json!({"topic":"camera-a","markdown":"カメラの構成","sources":sources}),
                );
            } else {
                send(
                    "wiki-edit",
                    json!({"pages":[{"id":id,"version":version,"title":"カメラ",
                    "sections":[{"version":0,"markdown":"カメラの構成","sources":sources}]}]}),
                );
            }
        };
        let item = candidate(&read()["review"]["items"][0], "needs_update", "answer");
        send("wiki-review", json!({"id":id,"version":1,"items":[item]}));
        publish(1, json!([a, b]));
        assert_eq!(read()["review"]["items"], json!([]));
        publish(2, json!([a]));
        let again = read();
        let item = &again["review"]["items"][0];
        assert_eq!(item["id"], b["id"]);
        assert_eq!(item["decision"], "unreviewed");
        assert!(item.get("previous").is_none(), "{again}");
        send(
            "wiki-review",
            json!({"id":id,"version":3,"editorial":{"result":"checked","token":again["token"]}}),
        );
    }
}

#[test]
fn review_regression_indirect_citation_resolves_a_deferral_only_on_its_own_page() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let (id, a, b) = review_fixture(&dir);
    let read = || cli(&dir, &["wiki-review", &id], None).unwrap();
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let item = candidate(
        &read()["review"]["items"][0],
        "deferred",
        "insufficient_evidence",
    );
    send("wiki-review", json!({"id":id,"version":1,"items":[item]}));
    let section = Uuid::new_v4();
    send(
        "wiki-edit",
        json!({"pages":[{"version":0,"title":"付属品","sections":[
        {"id":section,"version":0,"markdown":"予備電池","sources":[b]}]}]}),
    );
    assert_eq!(read()["review"]["counts"]["deferred"], 1);
    send(
        "wiki-edit",
        json!({"pages":[{"id":id,"version":1,"title":"カメラ","sections":[
        {"version":0,"markdown":"予備電池つき","sources":[a],"requires":[{"id":section,"version":1}]}]}]}),
    );
    assert_eq!(read()["review"]["items"], json!([]));
    send(
        "wiki-edit",
        json!({"pages":[{"id":id,"version":2,"title":"カメラ","sections":[
        {"version":0,"markdown":"白いカメラ","sources":[a]}]}]}),
    );
    let again = read();
    assert_eq!(again["review"]["items"][0]["id"], b["id"]);
    assert!(again["review"]["items"][0].get("previous").is_none());
}

#[test]
fn review_regression_link_target_change_invalidates_page_check_only() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let (id, a, _) = review_fixture(&dir);
    let [target, section] = std::array::from_fn(|_| Uuid::new_v4().to_string());
    let edit = |pages: Value| cli(&dir, &["wiki-edit"], Some(&json!({"pages":pages}))).unwrap();
    edit(
        json!([{"id":id,"version":1,"title":"カメラ","links":[target],"sections":[{
        "version":0,"markdown":format!("[手順](/wiki/{target}#section-{section})"),"sources":[a]}]},
        {"id":target,"version":0,"title":"手順","sections":[{"id":section,"version":0,"markdown":"手順A","sources":[a]}]}]),
    );
    let read = || cli(&dir, &["wiki-review", &id], None).unwrap();
    let first = read();
    edit(
        json!([{"id":target,"version":1,"title":"手順","sections":[{"version":0,"markdown":"手順B","sources":[a]}]}]),
    );
    let item = candidate(&first["review"]["items"][0], "needs_update", "link");
    let apply = |v: Value| cli(&dir, &["wiki-review"], Some(&v));
    assert_eq!(
        apply(json!({"id":id,"version":2,"editorial":{"result":"checked","token":first["token"]}}))
            .unwrap_err(),
        "version_conflict"
    );
    assert_eq!(read()["review"], first["review"]);
    assert_eq!(
        apply(json!({"id":id,"version":2,"items":[item]})).unwrap()["changed"],
        1
    );
}

#[test]
fn review_regression_entity_change_only_invalidates_its_own_candidates() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let [x, y] = ["機器X", "機器Y"]
        .map(|name| send("entity-edit", json!({"op":"create","name":name}))["id"].clone());
    let add = |text: &str, ids: Value| {
        let mut input = record();
        input["fact"]["text"] = json!(text);
        input["entity_ids"] = ids;
        send("record", input)["id"].clone()
    };
    let source = add("併用する", json!([x, y]));
    let first_id = add("価格X", json!([x]));
    let second_id = add("価格Y", json!([y]));
    let id = Uuid::new_v4().to_string();
    send(
        "wiki-edit",
        json!({"pages":[{"id":id,"version":0,"title":"機材構成","sections":[
        {"version":0,"markdown":"併用する","entities":[x,y],"sources":[{"id":source,"version":1}]}]}]}),
    );
    let read = || cli(&dir, &["wiki-review", &id], None).unwrap();
    let items: Vec<_> = read()["review"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| candidate(r, "excluded", "other_question"))
        .collect();
    send("wiki-review", json!({"id":id,"version":1,"items":items}));
    let before = read();
    send(
        "entity-edit",
        json!({"op":"alias_add","id":x,"version":1,"alias":"予備機"}),
    );
    let after = read();
    let items = &after["review"]["items"];
    assert_eq!(items[0]["id"], first_id);
    assert_eq!(items[0]["decision"], "unreviewed");
    assert_eq!(items[1]["id"], second_id);
    assert_eq!(items[1]["decision"], "excluded");
    assert_eq!(items[1], before["review"]["items"][1]);
    assert_ne!(after["token"], before["token"]);
    // X と Y が同一になれば、Y 自身の版が変わらなくても照合し直す。
    send(
        "entity-edit",
        json!({"op":"merge","id":x,"version":2,"into":y,"reason":"同一の機器"}),
    );
    assert_eq!(read()["review"]["counts"]["unreviewed"], 2);
}

#[test]
fn rereview_daily_finish_rechecks_decisions_after_source_finish() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let read = |args: &[&str]| cli(&dir, args, None).unwrap();
    let send = |cmd: &str, input: Value| cli(&dir, &[cmd], Some(&input)).unwrap();
    let file = dir.join("sources/camera.md");
    std::fs::write(&file, "台帳").unwrap();
    let doc = read(&["source-register", "camera.md"]);
    let mut source = record();
    source["fact"]["source"]["document"] = json!({"id":doc["id"],"version":1});
    let a = send("record", source);
    let mut extra = record();
    extra["fact"]["text"] = json!("購入価格");
    let b = send("record", extra);
    send(
        "wiki-publish",
        json!({"topic":"camera-a","markdown":"機材","sources":[{"id":a["id"],"version":1}]}),
    );
    let id = read(&["inspect", "camera-a"])["wiki"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    std::fs::write(&file, "台帳 改訂版").unwrap();
    read(&["source-register", "camera.md"]);
    let batch = changes(&dir);
    let decide = |decision, reason| {
        let item = candidate(
            &read(&["wiki-review", &id])["review"]["items"][0],
            decision,
            reason,
        );
        assert_eq!(item["id"], b["id"]);
        send("wiki-review", json!({"id":id,"version":1,"items":[item]}));
    };
    decide("excluded", "no_impact");
    read(&["source-finish", doc["id"].as_str().unwrap(), "2"]);
    assert_eq!(
        read(&["wiki-review", &id])["review"]["counts"]["unreviewed"],
        1
    );
    let blocked = format!("wiki_review_required: {id} {}", b["id"].as_str().unwrap());
    assert_eq!(finish_changes(&dir, &batch).unwrap_err(), blocked);
    assert_eq!(changes(&dir), batch);
    decide("needs_update", "answer");
    assert_eq!(finish_changes(&dir, &batch).unwrap_err(), blocked);
    decide("deferred", "insufficient_evidence");
    // 取得後の新着は次回の範囲。再照合済みの保留も完了を妨げない。
    let mut next = record();
    next["fact"]["text"] = json!("新着");
    let pending = send("record", next);
    assert_eq!(
        finish_changes(&dir, &batch).unwrap()["last_dream"],
        batch["through"]
    );
    assert_eq!(changes(&dir)["changes"][0]["id"], pending["id"]);
    // 同じ ID でも、差分取得後に復帰した新版の判断は次の範囲に属する。
    let before_restore = changes(&dir);
    for (version, op) in [(1, "retract"), (2, "restore")] {
        send(
            "correct",
            json!({"request_id":Uuid::new_v4(),"id":pending["id"],"version":version,
            "reason":"確認","revision":{(op):{"source":{"kind":"statement","reference":"確認"}}}}),
        );
    }
    finish_changes(&dir, &before_restore).unwrap();
    let restored = changes(&dir);
    assert_eq!(restored["changes"][1]["version"], 3);
    assert_eq!(
        finish_changes(&dir, &restored).unwrap_err(),
        format!(
            "wiki_review_required: {id} {}",
            pending["id"].as_str().unwrap()
        )
    );
}

#[test]
fn rereview_scope_gap_clears_previous_but_keeps_continuous_candidates() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let [x, y] = ["機材X", "機材Y"]
        .map(|name| send("entity-edit", json!({"op":"create","name":name}))["id"].clone());
    let add = |text: &str, entities: Value| {
        let mut input = record();
        input["fact"]["text"] = json!(text);
        input["entity_ids"] = entities;
        send("record", input)["id"].clone()
    };
    let a = add("併用", json!([x, y]));
    let b = add("Xの設定", json!([x]));
    let c = add("共通の設定", json!([x, y]));
    let id = Uuid::new_v4().to_string();
    let publish = |version: i64, subject: &Value| {
        send(
            "wiki-edit",
            json!({"pages":[{"id":id,"version":version,"title":"構成",
         "sections":[{"version":0,"entities":[subject],"markdown":"設定","sources":[{"id":a,"version":1}]}]}]}),
        );
    };
    let read = || cli(&dir, &["wiki-review", &id], None).unwrap();
    publish(0, &x);
    let first = read();
    let items = &first["review"]["items"];
    send(
        "wiki-review",
        json!({"id":id,"version":1,"items":[
        candidate(&items[0],"needs_update","scope"),candidate(&items[1],"deferred","identity")]}),
    );
    publish(1, &y);
    let second = read();
    assert_eq!(second["review"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(second["review"]["items"][0]["id"], c);
    send(
        "wiki-review",
        json!({"id":id,"version":2,"editorial":{"result":"checked","token":second["token"]}}),
    );
    publish(2, &x);
    let third = read();
    let items = &third["review"]["items"];
    assert_eq!(items[0]["id"], b);
    assert_eq!(items[0]["decision"], "unreviewed");
    assert!(items[0].get("previous").is_none());
    assert_eq!(items[1]["previous"], "deferred");
    send(
        "wiki-review",
        json!({"id":id,"version":3,"editorial":{"result":"checked","token":third["token"]}}),
    );
}

#[test]
fn rereview_index_breaks_down_unreviewed_without_double_counting() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let (id, a, _) = review_fixture(&dir);
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    for text in ["設定", "購入日"] {
        let mut input = record();
        input["fact"]["text"] = json!(text);
        send("record", input);
    }
    let read = || cli(&dir, &["wiki-review", &id], None).unwrap();
    let first = read();
    let items = &first["review"]["items"];
    send(
        "wiki-review",
        json!({"id":id,"version":1,"items":[
        candidate(&items[0],"needs_update","scope"),candidate(&items[1],"deferred","identity")]}),
    );
    send(
        "wiki-publish",
        json!({"topic":"camera-a","markdown":"機材","sources":[a]}),
    );
    let index = || cli(&dir, &["wiki-index"], None).unwrap()["pages"][0]["review"].clone();
    let summary = index();
    assert!(summary.get("items").is_none());
    assert_eq!(
        summary["counts"],
        json!({"unreviewed":3,"deferred":0,"needs_update":0,"excluded":0})
    );
    assert_eq!(
        summary["previous_counts"],
        json!({"needs_update":1,"deferred":1})
    );
    let again = read();
    assert_eq!(
        again["review"]["previous_counts"],
        summary["previous_counts"]
    );
    let item = candidate(&again["review"]["items"][0], "excluded", "no_impact");
    send("wiki-review", json!({"id":id,"version":2,"items":[item]}));
    assert_eq!(
        index()["previous_counts"],
        json!({"needs_update":0,"deferred":1})
    );
}

#[test]
fn rereview_forget_previews_scope_loss_when_only_one_section_is_removed() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let send = |cmd: &str, input: Value| cli(&dir, &[cmd], Some(&input)).unwrap();
    let entity = send("entity-edit", json!({"op":"create","name":"機材X"}))["id"].clone();
    let add = |text: &str, entities: Value| {
        let mut input = record();
        input["fact"]["text"] = json!(text);
        input["entity_ids"] = entities;
        send("record", input)["id"].clone()
    };
    let x = add("設定根拠", json!([entity]));
    let y = add("機材価格", json!([entity]));
    let z = add("共通の注意事項", json!([]));
    let id = Uuid::new_v4().to_string();
    send(
        "wiki-edit",
        json!({"pages":[{"id":id,"version":0,"title":"機材",
        "sections":[{"version":0,"markdown":"設定","entities":[entity],"sources":[{"id":x,"version":1}]},
            {"version":0,"markdown":"注意","sources":[{"id":z,"version":1}]}]}]}),
    );
    let review = || cli(&dir, &["wiki-review", &id], None).unwrap();
    let item = candidate(&review()["review"]["items"][0], "needs_update", "scope");
    send("wiki-review", json!({"id":id,"version":1,"items":[item]}));
    let source = x.as_str().unwrap();
    let preview = cli(&dir, &["forget", source, "--dry-run"], None).unwrap();
    assert!(
        preview["affected_wiki"]
            .as_array()
            .unwrap()
            .contains(&json!({"id":id,"removed_decision":y}))
    );
    assert_eq!(review()["review"]["counts"]["needs_update"], 1);
    let receipt = cli(&dir, &["forget", source, "--reason", "試験", "--yes"], None).unwrap();
    assert_eq!(receipt["affected_wiki"], preview["affected_wiki"]);
    assert_eq!(review()["review"]["items"], json!([]));
    let db = Connection::open(dir.join("irminsul.sqlite3")).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM article_decisions", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn editorial_restored_record_starts_without_the_retracted_decision() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let (id, _, extra) = review_fixture(&dir);
    let read = || cli(&dir, &["wiki-review", &id], None).unwrap();
    let save = |v: Value| cli(&dir, &["wiki-review"], Some(&v)).unwrap();
    let item = candidate(&read()["review"]["items"][0], "needs_update", "answer");
    let initial_token = item["token"].clone();
    save(json!({"id":id,"version":1,"items":[item]}));
    let correct = |version: i64, op: &str| {
        let input = json!({
            "request_id":Uuid::new_v4(),"id":extra["id"],"version":version,"reason":"再確認",
            "revision":{(op):{"source":{"kind":"statement","reference":"確認"}}}
        });
        cli(&dir, &["correct"], Some(&input)).unwrap()
    };
    correct(1, "retract");
    assert_eq!(read()["review"]["items"], json!([]));
    correct(2, "restore");
    let restored = read();
    let item = &restored["review"]["items"][0];
    assert_eq!(item["id"], extra["id"]);
    assert_eq!(item["version"], 3);
    assert_eq!(item["decision"], "unreviewed");
    assert!(item.get("previous").is_none());
    assert_eq!(restored["review"]["previous_counts"]["needs_update"], 0);
    let mut stale = candidate(item, "needs_update", "answer");
    stale["token"] = initial_token;
    assert_eq!(
        cli(
            &dir,
            &["wiki-review"],
            Some(&json!({"id":id,"version":1,"items":[stale]}))
        )
        .unwrap_err(),
        "version_conflict"
    );
    save(json!({"id":id,"version":1,"editorial":{"result":"checked","token":restored["token"]}}));
}

#[test]
fn editorial_retime_preserves_only_continuous_candidates_on_both_sides() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let (id, _, extra) = review_fixture(&dir);
    let read = || cli(&dir, &["wiki-review", &id], None).unwrap();
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let decide = |decision: &str, reason: &str| {
        let item = candidate(&read()["review"]["items"][0], decision, reason);
        send("wiki-review", json!({"id":id,"version":1,"items":[item]}));
    };
    let source = json!({"kind":"statement","reference":"確認"});
    decide("needs_update", "answer");
    let change = send(
        "correct",
        json!({
            "request_id":Uuid::new_v4(),"id":extra["id"],"version":1,"reason":"交換",
            "revision":{"change":{"at":"2025-02-01T00:00:00Z",
                "replacement":{"text":"電池を交換","source":source}}}
        }),
    );
    let next = &change["new"]["id"];
    let retime = |version: i64, at: &str| {
        send(
            "correct",
            json!({
                "request_id":Uuid::new_v4(),"id":next,"version":version,"reason":"交換日を訂正",
                "revision":{"retime":{"at":at,"previous_id":extra["id"],
                    "previous_version":version+1,"source":source}}
            }),
        );
        read()["review"]["items"].clone()
    };
    assert_eq!(read()["review"]["items"][0]["id"], *next);
    decide("deferred", "identity");
    let past = retime(1, "2025-03-01T00:00:00Z");
    assert_eq!(past[0]["previous"], "deferred");
    let future = retime(2, "2099-01-01T00:00:00Z");
    assert_eq!(future[0]["id"], extra["id"]);
    assert_eq!(future[0]["decision"], "unreviewed");
    assert!(future[0].get("previous").is_none());
    decide("needs_update", "answer");
    let later = retime(3, "2099-02-01T00:00:00Z");
    assert_eq!(later[0]["previous"], "needs_update");
    let past = retime(4, "2025-04-01T00:00:00Z");
    assert_eq!(past[0]["id"], *next);
    assert!(past[0].get("previous").is_none());
    let future = retime(5, "2099-03-01T00:00:00Z");
    assert_eq!(future[0]["id"], extra["id"]);
    assert!(future[0].get("previous").is_none());
    send(
        "wiki-review",
        json!({"id":id,"version":1,"editorial":{"result":"checked","token":read()["token"]}}),
    );
}

#[test]
fn editorial_reassignment_clears_only_decisions_that_left_the_page() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let [x, y, z] = ["機材X", "機材Y", "機材Z"]
        .map(|name| send("entity-edit", json!({"op":"create","name":name}))["id"].clone());
    let add = |text: &str, ids: Value| {
        let mut input = record();
        input["entity_ids"] = ids;
        input["fact"]["text"] = json!(text);
        send("record", input)["id"].clone()
    };
    let a = add("構成", json!([x, z]));
    let b = add("設定", json!([x, z]));
    let mention =
        cli(&dir, &["inspect", b.as_str().unwrap()], None).unwrap()["records"][0]["mentions"][0]
            .clone();
    assert_eq!(mention["entity_id"], x);
    let [single, shared] = std::array::from_fn(|_| Uuid::new_v4().to_string());
    let article = |id: &str, entities: Value| {
        json!({"id":id,"title":id,"version":0,"sections":[
        {"version":0,"markdown":"構成","sources":[{"id":a,"version":1}],"entities":entities}]})
    };
    send(
        "wiki-edit",
        json!({"pages":[article(&single,json!([x])),article(&shared,json!([x,z]))]}),
    );
    let read = |id: &str| cli(&dir, &["wiki-review", id], None).unwrap();
    for id in [&single, &shared] {
        let item = candidate(&read(id)["review"]["items"][0], "needs_update", "answer");
        send("wiki-review", json!({"id":id,"version":1,"items":[item]}));
    }
    let assign = |v: i64, entity: &Value| {
        send(
            "entity-edit",
            json!({"op":"assign","mention_id":mention["id"],"version":v,"entity_id":entity}),
        )
    };
    assign(1, &y);
    let empty = read(&single);
    assert_eq!(empty["review"]["items"], json!([]));
    assert_eq!(
        read(&shared)["review"]["items"][0]["previous"],
        "needs_update"
    );
    send(
        "wiki-review",
        json!({"id":single,"version":1,"editorial":{"result":"checked","token":empty["token"]}}),
    );
    assign(2, &x);
    let again = read(&single);
    assert_eq!(again["review"]["items"][0]["decision"], "unreviewed");
    assert!(again["review"]["items"][0].get("previous").is_none());
    assert_eq!(again["review"]["previous_counts"]["needs_update"], 0);
    assert_eq!(
        read(&shared)["review"]["items"][0]["previous"],
        "needs_update"
    );
    send(
        "wiki-review",
        json!({"id":single,"version":1,"editorial":{"result":"checked","token":again["token"]}}),
    );
}

#[test]
fn editorial_unmerge_and_unassign_end_a_deferral_when_the_last_match_is_lost() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let edit = |v: Value| send("entity-edit", v);
    let [x, y] =
        ["機材X", "機材Y"].map(|name| edit(json!({"op":"create","name":name}))["id"].clone());
    let mut a = record();
    a["entity_ids"] = json!([x]);
    let a = send("record", a);
    let mut b = record();
    b["fact"]["text"] = json!("確認中の仕様");
    b["entity_ids"] = json!([y]);
    let b = send("record", b);
    let mention =
        cli(&dir, &["inspect", b["id"].as_str().unwrap()], None).unwrap()["records"][0]["mentions"]
            [0]["id"]
            .clone();
    let id = Uuid::new_v4().to_string();
    send(
        "wiki-edit",
        json!({"pages":[{"id":id,"title":"機材","version":0,"sections":[
        {"version":0,"markdown":"構成","sources":[{"id":a["id"],"version":1}],"entities":[x]}]}]}),
    );
    let read = || cli(&dir, &["wiki-review", &id], None).unwrap()["review"]["items"].clone();
    let defer = || {
        let item = candidate(&read()[0], "deferred", "identity");
        send("wiki-review", json!({"id":id,"version":1,"items":[item]}));
    };
    let merge =
        |v: i64| edit(json!({"op":"merge","id":y,"into":x,"version":v,"reason":"同一と判断"}));
    merge(1);
    defer();
    edit(json!({"op":"unmerge","id":y,"version":2,"reason":"同定を解除"}));
    assert_eq!(read(), json!([]));
    merge(3);
    assert_eq!(read()[0]["id"], b["id"]);
    assert!(read()[0].get("previous").is_none());
    defer();
    edit(json!({"op":"unassign","mention_id":mention,"version":1}));
    assert_eq!(read(), json!([]));
    edit(json!({"op":"assign","mention_id":mention,"version":2,"entity_id":x}));
    assert_eq!(read()[0]["id"], b["id"]);
    assert!(read()[0].get("previous").is_none());
}

#[test]
fn editorial_only_documents_of_visible_sections_invalidate_page_decisions() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let read = |args: &[&str]| cli(&dir, args, None).unwrap();
    let file = dir.join("sources/old.md");
    std::fs::write(&file, "台帳").unwrap();
    let doc = read(&["source-register", "old.md"]);
    let entity = send("entity-edit", json!({"op":"create","name":"機材"}))["id"].clone();
    let add = |text: &str, has_doc: bool, has_entity: bool| {
        let mut input = record();
        input["fact"]["text"] = json!(text);
        if has_doc {
            input["fact"]["source"]["document"] = json!({"id":doc["id"],"version":1});
        }
        if has_entity {
            input["entity_ids"] = json!([entity]);
        }
        send("record", input)["id"].clone()
    };
    let a = add("構成", false, true);
    let old = add("撤回予定", true, false);
    let current = add("有効な台帳記載", true, false);
    let extra = add("付属品価格", false, true);
    let [partial, shared] = std::array::from_fn(|_| Uuid::new_v4().to_string());
    let section = |source: &Value| json!({"version":0,"markdown":"台帳の説明","sources":[{"id":source,"version":1}]});
    let main = json!({"version":0,"markdown":"機材の構成","entities":[entity],"sources":[{"id":a,"version":1}]});
    send(
        "wiki-edit",
        json!({"pages":[
        {"id":partial,"version":0,"title":"構成","sections":[main,section(&old)]},
        {"id":shared,"version":0,"title":"構成と台帳","sections":[main,section(&old),section(&current)]}]}),
    );
    let review = |id: &str| read(&["wiki-review", id]);
    let exclude = |id: &str| {
        let item = candidate(&review(id)["review"]["items"][0], "excluded", "no_impact");
        assert_eq!(item["id"], extra);
        send("wiki-review", json!({"id":id,"version":1,"items":[item]}));
    };
    exclude(&partial);
    send(
        "correct",
        json!({"request_id":Uuid::new_v4(),"id":old,"version":1,"reason":"誤記",
        "revision":{"retract":{"source":{"kind":"statement","reference":"確認"}}}}),
    );
    assert_eq!(review(&partial)["review"]["counts"]["unreviewed"], 1);
    exclude(&partial);
    exclude(&shared);
    let before = review(&partial);
    assert_eq!(before["content_state"], "partial");
    let batch = changes(&dir);
    std::fs::write(&file, "新版").unwrap();
    read(&["source-register", "old.md"]);
    assert_eq!(review(&partial), before);
    assert_eq!(review(&shared)["review"]["counts"]["unreviewed"], 1);
    exclude(&shared);
    read(&["source-finish", doc["id"].as_str().unwrap(), "2"]);
    assert_eq!(review(&partial), before);
    assert_eq!(review(&shared)["review"]["counts"]["unreviewed"], 1);
    exclude(&shared);
    assert_eq!(
        finish_changes(&dir, &batch).unwrap()["last_dream"],
        batch["through"]
    );
}

#[test]
fn article_headings_are_checked_without_rewriting_legacy_content() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let rec = cli(&dir, &["record"], Some(&record())).unwrap();
    let sources = json!([{"id":rec["id"],"version":1}]);
    let legacy = json!({"topic":"camera-a","markdown":"# 撮影機材\n\n一覧。","sources":sources});
    cli(&dir, &["wiki-publish"], Some(&legacy)).unwrap();
    let inspect = || cli(&dir, &["inspect", "camera-a"], None).unwrap()["wiki"][0].clone();
    let old = inspect();
    let publish = |body: &str| {
        cli(
            &dir,
            &["wiki-edit"],
            Some(&json!({"pages":[{
        "id":old["id"],"version":old["version"],"title":"機材の使い分け","sections":[{
            "id":old["sections"][0]["id"],"version":old["sections"][0]["version"],
            "markdown":body,"sources":sources}]}]})),
        )
    };
    for bad in ["## **機材の使い分け**", "概要\n\n# 別題", "題名\n===="] {
        let err = publish(bad).unwrap_err();
        assert!(
            err.contains("invalid_wiki_heading")
                && err.contains(old["sections"][0]["id"].as_str().unwrap()),
            "{err}"
        );
        assert_eq!(inspect(), old);
    }
    publish("屋外では白いカメラを使う。\n\n## 撮影例\n\n```\n# 機材の使い分け\n```").unwrap();
    let current = inspect();
    assert_eq!(current["id"], old["id"]);
    assert_eq!(current["sections"][0]["id"], old["sections"][0]["id"]);
    assert_eq!(current["version"], 2);
}

#[test]
fn round_discovery_freezes_membership_retries_and_does_not_advance_daily_work() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let read = |args: &[&str]| cli(&dir, args, None).unwrap();
    let add = |n| {
        let mut r = record();
        r["fact"]["text"] = json!(format!("観測 {n}"));
        cli(&dir, &["record"], Some(&r)).unwrap()["id"].clone()
    };
    let ids: Vec<_> = (0..13).map(add).collect();
    assert_eq!(read(&["dream-round", "discover"])["items"], json!([]));
    finish_changes(&dir, &changes(&dir)).unwrap();
    let preview = read(&["dream-round", "discover"]);
    let path = dir.join("dreaming/reports/round-discover.json");
    assert!(!path.exists());
    assert_eq!(preview["items"].as_array().unwrap().len(), 10);
    assert!(cli(&dir, &["dream-round", "discover", "--start", "wrong"], None).is_err());
    let lock = read(&["dream-lock"]);
    let key = lock["token"].as_str().unwrap();
    let start = || read(&["dream-round", "discover", "--start", key]);
    let round = start();
    assert_eq!(round["remaining"], 3);
    assert_eq!(round["items"][0]["id"], ids[0]);
    let state = std::fs::read_to_string(&path).unwrap();
    assert!(!state.contains("観測"));
    assert!(!state.contains(key));
    let late = add(99);
    assert_eq!(start()["token"], round["token"]);
    let finish = |token: &Value, retry: Value| {
        cli(
            &dir,
            &["finish-round", "discover", key],
            Some(&json!({"token":token,"retry":retry})),
        )
    };
    assert!(finish(&round["token"], json!([0])).is_err());
    assert_eq!(finish(&round["token"], json!([2])).unwrap()["confirmed"], 9);
    assert!(finish(&round["token"], json!([])).is_err());
    assert_eq!(changes(&dir)["changes"][0]["id"], late);
    finish_changes(&dir, &changes(&dir)).unwrap();
    let second = start();
    assert_eq!(second["items"].as_array().unwrap().len(), 4);
    assert_eq!(second["items"][0]["id"], ids[1]);
    assert!(
        second["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["id"] != late)
    );
    assert_eq!(finish(&second["token"], json!([])).unwrap()["retry"], 0);
    std::fs::write(&path, "{").unwrap();
    assert_eq!(start()["rebuilt"], true);
    read(&["dream-unlock", key]);
    assert!(cli(&dir, &["dream-round", "discover", "--start", key], None).is_err());
}

#[test]
fn page_round_checks_articles_before_records_and_retries_unchecked_editions() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let read = |args: &[&str]| cli(&dir, args, None).unwrap();
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let rec = send("record", record());
    let pages:Vec<_>=(0..8).map(|n|json!({"id":Uuid::new_v4(),"version":0,"title":format!("説明{n}"),
        "sections":[{"version":0,"markdown":format!("用途{n}"),"sources":[{"id":rec["id"],"version":1}]}]})).collect();
    send("wiki-edit", json!({"pages":pages}));
    let structure = read(&["dream-review", "structure"]);
    let lock = read(&["dream-lock"]);
    let key = lock["token"].as_str().unwrap();
    let start = || read(&["dream-round", "pages", "--start", key]);
    let finish = |v: &Value| {
        cli(
            &dir,
            &["finish-round", "pages", key],
            Some(&json!({"token":v["token"],"retry":[]})),
        )
    };
    let first = start();
    assert_eq!(first["remaining"], 6);
    let check = |item: &Value| {
        let r = read(&["wiki-review", item["id"].as_str().unwrap()]);
        send(
            "wiki-review",
            json!({"id":r["id"],"version":r["version"],"editorial":{"result":"checked","token":r["token"]}}),
        );
    };
    check(&first["items"][1]);
    assert_eq!(finish(&first).unwrap_err(), "version_conflict");
    assert_eq!(finish(&start()).unwrap()["retry"], 1);
    let mut seen = std::collections::BTreeSet::new();
    for (n, expect) in [3, 2, 2].into_iter().enumerate() {
        let batch = start();
        assert_eq!(batch["items"].as_array().unwrap().len(), expect);
        if n == 0 {
            assert_eq!(batch["items"][0]["id"], first["items"][0]["id"]);
        }
        for item in batch["items"].as_array().unwrap() {
            assert!(seen.insert(item["id"].clone().to_string()));
            check(item);
        }
        assert_eq!(finish(&start()).unwrap()["retry"], 0);
    }
    assert_eq!(seen.len(), 7);
    assert_eq!(
        read(&["dream-review", "structure"])["after"],
        structure["after"]
    );
    assert_eq!(read(&["stats"])["last_dream"], 0);
}

#[test]
fn decisions_round_alternates_pages_and_never_acknowledges_unreviewed_pairs() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let read = |args: &[&str]| cli(&dir, args, None).unwrap();
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let entity = send("entity-edit", json!({"op":"create","name":"観測所"}))["id"].clone();
    let records: Vec<_> = (0..7)
        .map(|i| {
            let mut r = record();
            r["entity_ids"] = json!([entity]);
            r["fact"]["text"] = json!(format!("観測所の測定機器 {i}"));
            send("record", r)["id"].clone()
        })
        .collect();
    finish_changes(&dir, &changes(&dir)).unwrap();
    let pages:Vec<_>=["用途","設備"].into_iter().map(|name|
        json!({"id":Uuid::new_v4(),"version":0,"title":name,"sections":[{"version":0,"markdown":name,
            "entities":[entity],"sources":[{"id":records[0],"version":1}]}]})).collect();
    send("wiki-edit", json!({"pages":pages}));
    let lock = read(&["dream-lock"]);
    let key = lock["token"].as_str().unwrap();
    let start = || read(&["dream-round", "decisions", "--start", key]);
    let first = start();
    let pairs = first["items"].as_array().unwrap();
    assert_eq!(pairs.len(), 10);
    for chunk in pairs.chunks_exact(2) {
        assert_ne!(chunk[0]["id"], chunk[1]["id"]);
        assert_eq!(chunk[0]["memory"], chunk[1]["memory"]);
    }
    let finish = |v: &Value| {
        cli(
            &dir,
            &["finish-round", "decisions", key],
            Some(&json!({"token":v["token"],"retry":[]})),
        )
    };
    let exclude = |pair: &Value| {
        let r = read(&["wiki-review", pair["id"].as_str().unwrap()]);
        let item = r["review"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == pair["memory"])
            .unwrap();
        send(
            "wiki-review",
            json!({"id":r["id"],"version":r["version"],"items":[candidate(item,"excluded","other_question")]}),
        );
    };
    for pair in pairs {
        exclude(pair);
    }
    assert_eq!(finish(&first).unwrap_err(), "version_conflict");
    let empty = start();
    assert_eq!(empty["items"], json!([]));
    assert_eq!(empty["removed"], 10);
    assert_eq!(empty["remaining"], 2);
    assert!(empty["token"].is_null());
    let next = start();
    assert_eq!(finish(&next).unwrap()["retried"], 2);
    assert_eq!(start()["items"].as_array().unwrap().len(), 2);
    assert_eq!(read(&["stats"])["pending_changes"], 0);
}

#[test]
fn discovery_rechecks_assignments_and_entity_roots_before_confirming() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let read = |args: &[&str]| cli(&dir, args, None).unwrap();
    let edit = |v: Value| cli(&dir, &["entity-edit"], Some(&v)).unwrap();
    let id = cli(&dir, &["record"], Some(&record())).unwrap()["id"].clone();
    finish_changes(&dir, &changes(&dir)).unwrap();
    let [a, b, c] = ["試験機", "試験機の正式名", "別の機器"]
        .map(|name| edit(json!({"op":"create","name":name}))["id"].clone());
    let lock = read(&["dream-lock"]);
    let key = lock["token"].as_str().unwrap();
    let start = || read(&["dream-round", "discover", "--start", key]);
    let finish = |v: &Value| {
        cli(
            &dir,
            &["finish-round", "discover", key],
            Some(&json!({"token":v["token"],"retry":[]})),
        )
    };
    let mut batch = start();
    let mention =
        edit(json!({"op":"link","memory_id":id,"version":1,"entity_id":a}))["mention_id"].clone();
    assert_eq!(finish(&batch).unwrap_err(), "version_conflict");
    for op in [
        json!({"op":"alias_add","id":a,"version":1,"alias":"試作機"}),
        json!({"op":"merge","id":a,"version":2,"into":b,"reason":"同じ機器"}),
        json!({"op":"rename","id":b,"version":1,"name":"観測機器"}),
        json!({"op":"assign","mention_id":mention,"version":1,"entity_id":b}),
    ] {
        batch = start();
        assert_eq!(batch["items"][0]["id"], id);
        edit(op);
        assert_eq!(finish(&batch).unwrap_err(), "version_conflict");
    }
    let refreshed = start();
    edit(json!({"op":"rename","id":c,"version":1,"name":"無関係の端末"}));
    assert_eq!(finish(&refreshed).unwrap()["confirmed"], 1);
}

#[test]
fn page_round_revisits_newly_urgent_pages_without_displacing_the_rotation() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let read = |args: &[&str]| cli(&dir, args, None).unwrap();
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let r = send("record", record());
    let pages:Vec<_>=(0..8).map(|i|json!({"id":Uuid::from_u128(100+i),"version":0,
        "title":format!("手順{i}"),"sections":[{"version":0,"markdown":format!("屋外で使う手順{i}"),"sources":[{"id":r["id"],"version":1}]}]})).collect();
    send("wiki-edit", json!({"pages":pages}));
    let lock = read(&["dream-lock"]);
    let key = lock["token"].as_str().unwrap();
    let start = || read(&["dream-round", "pages", "--start", key]);
    let finish = |retry: Value| {
        cli(
            &dir,
            &["finish-round", "pages", key],
            Some(&json!({"token":start()["token"],"retry":retry})),
        )
        .unwrap()
    };
    let mark = |n: usize, result: &str| {
        let rev = read(&["wiki-review", pages[n]["id"].as_str().unwrap()]);
        send(
            "wiki-review",
            json!({"id":rev["id"],"version":rev["version"],"editorial":{"result":result,"token":rev["token"]}}),
        );
    };
    let ids = || {
        start()["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].clone())
            .collect::<Vec<_>>()
    };
    let expected = |ns: &[usize]| {
        ns.iter()
            .map(|&n| pages[n]["id"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(), expected(&[0, 1]));
    mark(0, "checked");
    mark(1, "checked");
    finish(json!([]));
    mark(0, "revise");
    assert_eq!(ids(), expected(&[2, 3, 0]));
    mark(2, "checked");
    mark(3, "checked");
    finish(json!([1]));
    assert_eq!(ids(), expected(&[2, 4, 5]));
    mark(4, "checked");
    mark(5, "checked");
    finish(json!([]));
    mark(0, "checked");
    mark(6, "revise");
    assert_eq!(ids(), expected(&[6, 7]));
}

#[test]
fn discovery_rechecks_document_versions_and_review_status() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let read = |args: &[&str]| cli(&dir, args, None).unwrap();
    let register = |name: &str, contents: &str| {
        std::fs::write(dir.join("sources").join(name), contents).unwrap();
        read(&["source-register", name])
    };
    let doc = register("gear.md", "撮影機材");
    let id = doc["id"].as_str().unwrap();
    let mut input = record();
    input["fact"]["source"]["document"] = json!({"id":id,"version":1});
    cli(&dir, &["record"], Some(&input)).unwrap();
    read(&["source-finish", id, "1"]);
    finish_changes(&dir, &changes(&dir)).unwrap();
    let lock = read(&["dream-lock"]);
    let key = lock["token"].as_str().unwrap();
    let start = || read(&["dream-round", "discover", "--start", key]);
    let finish = |v: &Value| {
        cli(
            &dir,
            &["finish-round", "discover", key],
            Some(&json!({"token":v["token"],"retry":[]})),
        )
    };
    let first = start();
    register("gear.md", "撮影機材と用途");
    assert_eq!(finish(&first).unwrap_err(), "version_conflict");
    let pending = start();
    read(&["source-finish", id, "2"]);
    assert_eq!(finish(&pending).unwrap_err(), "version_conflict");
    // 新版の確認後は警告が消えるが、初版の予約は再び有効にはならない。
    assert_eq!(finish(&first).unwrap_err(), "version_conflict");
    let reviewed = start();
    register("other.md", "別資料");
    assert_eq!(finish(&reviewed).unwrap()["confirmed"], 1);
}

#[test]
fn page_round_keeps_previous_deferrals_in_the_extra_slot() {
    let root = tempfile::tempdir().unwrap();
    cli(root.path(), &["init", "tree", "editor"], None).unwrap();
    let dir = root.path().join("tree");
    let read = |args: &[&str]| cli(&dir, args, None).unwrap();
    let send = |cmd: &str, v: Value| cli(&dir, &[cmd], Some(&v)).unwrap();
    let entity = send("entity-edit", json!({"op":"create","name":"観測所"}))["id"].clone();
    let mut input = record();
    input["entity_ids"] = json!([entity]);
    let source = send("record", input.clone())["id"].clone();
    input["request_id"] = json!(Uuid::new_v4());
    input["fact"]["text"] = json!("追加の機材");
    send("record", input);
    finish_changes(&dir, &changes(&dir)).unwrap();
    let mut pages: Vec<_> = (0..3).map(|n| json!({
        "id":Uuid::from_u128(100+n),"title":format!("用途{n}"),"version":0,
        "sections":[{"id":Uuid::from_u128(200+n),"version":0,"markdown":format!("用途の説明{n}"),
            "sources":[{"id":source,"version":1}]}]
    })).collect();
    pages[2]["sections"][0]["entities"] = json!([entity]);
    send("wiki-edit", json!({"pages":pages}));
    let id = pages[2]["id"].as_str().unwrap().to_owned();
    let review = || read(&["wiki-review", &id]);
    let ids = || {
        read(&["dream-round", "pages"])["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].clone())
            .collect::<Vec<_>>()
    };
    let expected: Vec<_> = pages.iter().map(|p| p["id"].clone()).collect();
    assert_eq!(ids(), expected[..2]);
    send(
        "wiki-review",
        json!({"id":id,"version":1,
        "items":[candidate(&review()["review"]["items"][0],"deferred","identity")]}),
    );
    assert_eq!(ids(), expected);
    pages[2]["title"] = json!("観測所での使い分け");
    pages[2]["version"] = json!(1);
    pages[2]["sections"][0]["version"] = json!(1);
    send("wiki-edit", json!({"pages":[pages[2]]}));
    let updated = review();
    assert_eq!(updated["review"]["counts"]["deferred"], 0);
    assert_eq!(updated["review"]["previous_counts"]["deferred"], 1);
    assert_eq!(ids(), expected);
}

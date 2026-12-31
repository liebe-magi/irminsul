use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
};

use serde_json::{Value, json};

struct Client {
    process: Child,
    output: BufReader<ChildStdout>,
}

impl Client {
    fn start(dir: &Path) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_irminsul"))
            .arg("--stdio")
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(process.stdout.take().unwrap());
        let mut client = Self { process, output };
        let init = client.request(
            1,
            "initialize",
            json!({
                "protocolVersion":"2025-06-18","capabilities":{},
                "clientInfo":{"name":"test","version":"1"}
            }),
        );
        assert!(init["capabilities"]["tools"].is_object());
        assert_eq!(init["serverInfo"]["name"], "irminsul");
        assert_eq!(init["serverInfo"]["version"], env!("CARGO_PKG_VERSION"));
        let instructions = init["instructions"].as_str().unwrap_or("");
        assert!(
            instructions.contains("自律的に記録") && instructions.contains("短く報告"),
            "MCP instructions must guide proactive accumulation and short reporting: {instructions}"
        );
        assert!(
            instructions.contains("他者の情報") && instructions.contains("情報の扱い"),
            "MCP instructions must point to the user's policy on other people: {instructions}"
        );
        client.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        client
    }

    fn send(&mut self, message: Value) {
        writeln!(self.process.stdin.as_mut().unwrap(), "{message}").unwrap();
    }

    fn request(&mut self, id: u32, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], id);
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"].clone()
    }

    fn close(mut self) {
        drop(self.process.stdin.take());
        assert!(self.process.wait().unwrap().success());
    }
}

fn write_private(path: &Path, content: &str) {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    file.write_all(content.as_bytes()).unwrap();
}

// tools/list の実際の出力を辿り、共通の定義や操作ごとの入力も検査する。
fn check_descriptions(schema: &Value, path: &str) {
    match schema {
        Value::Object(fields) => {
            if let Some(properties) = schema["properties"].as_object() {
                for (key, field) in properties {
                    assert!(
                        field["description"]
                            .as_str()
                            .is_some_and(|s| !s.trim().is_empty()),
                        "missing description: {path}/properties/{key}"
                    );
                }
            }
            for (key, child) in fields {
                check_descriptions(child, &format!("{path}/{key}"));
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                check_descriptions(child, &format!("{path}/{index}"));
            }
        }
        _ => {}
    }
}

#[test]
fn two_stdio_processes_require_config_and_share_committed_records() {
    let dir = tempfile::tempdir().unwrap();
    let missing = Command::new(env!("CARGO_BIN_EXE_irminsul"))
        .arg("--stdio")
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(!dir.path().join("irminsul.sqlite3").exists());
    write_private(&dir.path().join("stdio.json"), r#"{"name":"local"}"#);
    let mut a = Client::start(dir.path());
    let mut b = Client::start(dir.path());
    let tools = a.request(2, "tools/list", json!({}))["tools"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(tools.len(), 5);
    assert!(
        !tools
            .iter()
            .any(|t| t["name"].as_str().unwrap_or("").contains("forget")),
        "MCP tools must never expose forget"
    );
    for tool in &tools {
        let name = tool["name"].as_str().unwrap();
        check_descriptions(&tool["inputSchema"], name);
        let ann = &tool["annotations"];
        let expected_read_only = matches!(name, "memory_get" | "memory_get_many" | "memory_search");
        assert_eq!(
            ann["readOnlyHint"], expected_read_only,
            "{name} readOnlyHint mismatch: {ann}"
        );
        assert_eq!(ann["destructiveHint"], false, "{name}: {ann}");
        assert_eq!(ann["idempotentHint"], true, "{name}: {ann}");
        assert_eq!(ann["openWorldHint"], false, "{name}: {ann}");
    }
    let schema = &tools
        .iter()
        .find(|tool| tool["name"] == "memory_get")
        .unwrap()["inputSchema"]["properties"]["depth"];
    let numeric = if schema.get("minimum").is_some() {
        schema
    } else {
        &schema["anyOf"][0]
    };
    assert_eq!(numeric["minimum"].as_f64(), Some(1.0));
    assert_eq!(numeric["maximum"].as_f64(), Some(3.0));
    let search_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "memory_search")
        .unwrap()["inputSchema"];
    assert_eq!(
        search_schema["properties"]["query"]["minLength"].as_u64(),
        Some(1)
    );
    let record_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "memory_record")
        .unwrap()["inputSchema"];
    let aliases = record_schema["properties"]["aliases"]["description"]
        .as_str()
        .unwrap();
    assert!(aliases.contains("トピックの別名") && aliases.contains("entity-edit"));
    assert_eq!(
        record_schema["$defs"]["Fact"]["properties"]["text"]["minLength"].as_u64(),
        Some(1)
    );
    let correct_schema = &tools
        .iter()
        .find(|tool| tool["name"] == "memory_correct")
        .unwrap()["inputSchema"];
    assert_eq!(
        correct_schema["properties"]["reason"]["minLength"].as_u64(),
        Some(1)
    );
    let entity = uuid::Uuid::new_v4();
    let rejected = a.request(
        20,
        "tools/call",
        json!({"name":"memory_record","arguments":{
            "request_id":uuid::Uuid::new_v4(),"entity_ids":[entity],
            "fact":{"text":"架空の端末","source":{"kind":"statement","reference":"試験"}}
        }}),
    );
    assert_eq!(rejected["isError"], true);
    assert_eq!(
        rejected["structuredContent"],
        json!({"error":"unknown_entity_id","entity_id":entity})
    );
    let created = a.request(
        3,
        "tools/call",
        json!({"name":"memory_record","arguments":{
            "request_id":uuid::Uuid::new_v4(), "topic":"camera",
            "fact":{"text":"銀色","source":{"kind":"statement","reference":"試験1"}}
        }}),
    );
    let found = b.request(
        2,
        "tools/call",
        json!({"name":"memory_search","arguments":{"query":"銀色"}}),
    );
    let record = &found["structuredContent"]["records"][0];
    assert_eq!(record["recorded_by"], "local");
    assert_eq!(record["id"], created["structuredContent"]["id"]);
    let history = b.request(
        3,
        "tools/call",
        json!({"name":"memory_get","arguments":{"key":"camera","history":true}}),
    );
    let entry = &history["structuredContent"]["records"][0];
    assert_eq!(entry["id"], record["id"]);
    assert_eq!(entry["revisions"], json!([]));
    a.close();
    b.close();
}

#[test]
fn stdio_serves_the_local_skill_and_only_its_public_resource() {
    let dir = tempfile::tempdir().unwrap();
    write_private(&dir.path().join("stdio.json"), r#"{"name":"local"}"#);
    let mut client = Client::start(dir.path());
    let uri = "skill://irminsul/SKILL.md";
    let local = include_str!("../.agents/skills/irminsul/SKILL.md");
    let list = client.request(2, "skills/list", json!({}));
    let skill = client.request(3, "skills/get", json!({"uri":uri}))["skill"].take();
    assert_eq!(list["skills"], json!([skill]));
    assert_eq!(skill["uri"], uri);
    assert_eq!(skill["frontmatter"]["name"], "irminsul");
    let description = skill["frontmatter"]["description"].as_str().unwrap();
    assert!(local.replace("\r\n", "\n").starts_with(&format!(
        "---\nname: irminsul\ndescription: {description}\n---\n"
    )));
    let resources = client.request(4, "resources/list", json!({}));
    assert_eq!(resources["resources"].as_array().unwrap().len(), 1);
    assert_eq!(resources["resources"][0]["uri"], uri);
    let read = client.request(5, "resources/read", json!({"uri":uri}));
    assert_eq!(read["contents"][0]["text"], local);
    assert_eq!(read["contents"][0]["mimeType"], "text/markdown");
    assert!(
        local.contains("自律的に") && local.contains("事後報告"),
        "bundled irminsul SKILL.md must document proactive recording and post-record reporting"
    );
    client.close();
}

#[test]
fn served_skill_interval_example_applies_from_the_stated_instant() {
    let dir = tempfile::tempdir().unwrap();
    write_private(&dir.path().join("stdio.json"), r#"{"name":"local"}"#);
    let mut client = Client::start(dir.path());
    let read = client.request(
        2,
        "resources/read",
        json!({"uri":"skill://irminsul/SKILL.md"}),
    );
    let example = read["contents"][0]["text"]
        .as_str()
        .unwrap()
        .split("```json")
        .skip(1)
        .map(|block| serde_json::from_str::<Value>(block.split_once("```").unwrap().0).unwrap())
        .find(|args| args["fact"].is_object() && args["valid_from"].is_string())
        .expect("missing memory_record example with top-level valid_from");
    let start = example["valid_from"]
        .as_str()
        .unwrap()
        .parse::<chrono::DateTime<chrono::Utc>>()
        .unwrap();
    let saved = client.request(
        3,
        "tools/call",
        json!({"name":"memory_record","arguments":example}),
    );
    assert_eq!(saved["isError"], false, "{saved}");
    assert_eq!(saved["structuredContent"]["temporal_kind"], "interval");
    let id = &saved["structuredContent"]["id"];
    let mut at = |seq, time: chrono::DateTime<chrono::Utc>| {
        client.request(
            seq,
            "tools/call",
            json!({"name":"memory_get","arguments":{"key":id,"at":time}}),
        )["structuredContent"]["records"]
            .take()
    };
    assert_eq!(at(4, start - chrono::Duration::seconds(1)), json!([]));
    let records = at(5, start);
    assert_eq!(records[0]["time_match"], "interval");
    assert_eq!(records[0]["fact"]["text"], example["fact"]["text"]);
    client.close();
}

#[test]
fn served_skill_revision_examples_work_as_memory_correct_arguments() {
    let dir = tempfile::tempdir().unwrap();
    write_private(&dir.path().join("stdio.json"), r#"{"name":"local"}"#);
    let mut client = Client::start(dir.path());
    let read = client.request(
        2,
        "resources/read",
        json!({"uri":"skill://irminsul/SKILL.md"}),
    );
    let skill = read["contents"][0]["text"].as_str().unwrap();
    let mut kinds = Vec::new();
    let mut seq = 3;
    for block in skill.split("```json").skip(1) {
        let mut args: Value = serde_json::from_str(block.split_once("```").unwrap().0).unwrap();
        let Some(revision) = args.get("revision") else {
            continue;
        };
        let kind = revision.as_object().unwrap().keys().next().unwrap().clone();
        let (original, status) = match kind.as_str() {
            "change" => ("カメラを所有している", "ended"),
            "correct" => ("カメラの色は白", "withdrawn"),
            "retime" => ("カメラを所有している", "current"),
            "retract" => ("カメラの購入日は2025年4月1日", "withdrawn"),
            "restore" => ("カメラの購入日は2025年4月1日", "current"),
            _ => panic!("unexpected revision: {revision}"),
        };
        let created = client.request(
            seq,
            "tools/call",
            json!({"name":"memory_record","arguments":{
                "request_id":uuid::Uuid::new_v4(),"topic":"camera",
                "valid_from":"2025-04-01T10:00:00+09:00",
                "fact":{"text":original,"source":{"kind":"statement","reference":"試験会話0"}}
            }}),
        );
        assert_eq!(created["isError"], false, "{created}");
        uuid::Uuid::parse_str(args["id"].as_str().unwrap()).unwrap();
        args["id"] = created["structuredContent"]["id"].clone();
        if kind == "retime" {
            let changed = client.request(
                seq + 1,
                "tools/call",
                json!({"name":"memory_correct","arguments":{
                    "request_id":uuid::Uuid::new_v4(),"id":args["id"],"version":1,"reason":"売却",
                    "revision":{"change":{"at":"2025-06-01T10:00:00+09:00","replacement":{
                        "text":"売却済み","source":{"kind":"statement","reference":"試験会話1"}}}}
                }}),
            );
            assert_eq!(changed["isError"], false, "{changed}");
            args["revision"]["retime"]["previous_id"] = args["id"].clone();
            args["id"] = changed["structuredContent"]["new"]["id"].clone();
            seq += 1;
        }
        if kind == "restore" {
            let retracted = client.request(
                seq + 1,
                "tools/call",
                json!({"name":"memory_correct","arguments":{
                    "request_id":uuid::Uuid::new_v4(),"id":args["id"],"version":1,
                    "reason":"誤って撤回",
                    "revision":{"retract":{"source":{"kind":"statement","reference":"試験会話1"}}}
                }}),
            );
            assert_eq!(retracted["isError"], false, "{retracted}");
            seq += 1;
        }
        let result = client.request(
            seq + 1,
            "tools/call",
            json!({"name":"memory_correct","arguments":args}),
        );
        assert_eq!(result["isError"], false, "{result}");
        let receipt = &result["structuredContent"];
        assert_eq!(receipt["old"]["status"], status);
        assert_eq!(
            receipt["new"].is_null(),
            matches!(kind.as_str(), "retract" | "restore" | "retime")
        );
        kinds.push(kind);
        seq += 2;
    }
    client.close();
    kinds.sort();
    assert_eq!(kinds, ["change", "correct", "restore", "retime", "retract"]);
}

#[test]
fn local_dreaming_corrects_a_record_while_mcp_is_connected() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("tree");
    let cli = || Command::new(env!("CARGO_BIN_EXE_irminsul"));
    assert!(
        cli()
            .arg("init")
            .arg(&dir)
            .arg("local")
            .output()
            .unwrap()
            .status
            .success()
    );
    let mut mcp = Client::start(&dir);
    let response = mcp.request(
        2,
        "tools/call",
        json!({"name":"memory_record","arguments":{
            "request_id":uuid::Uuid::new_v4(),"topic":"kite",
            "fact":{"text":"瑠璃色","source":{"kind":"statement","reference":"風#1"}}
        }}),
    );
    let id = &response["structuredContent"]["id"];
    let output = cli()
        .current_dir(&dir)
        .args(["changes", "--since-last-dream"])
        .output()
        .unwrap();
    let pending: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(pending["changes"][0]["id"], *id);
    let mut child = cli()
        .current_dir(&dir)
        .arg("correct")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let correction = json!({"id":id,"version":1,"request_id":uuid::Uuid::new_v4(),
    "reason":"本人による訂正","revision":{"correct":{"replacement":{
        "text":"若草色","source":{"kind":"statement","reference":"風#2"}
    }}}});
    write!(child.stdin.take().unwrap(), "{correction}").unwrap();
    assert!(child.wait_with_output().unwrap().status.success());
    let current = mcp.request(
        3,
        "tools/call",
        json!({"name":"memory_get","arguments":{"key":"kite"}}),
    );
    let records = &current["structuredContent"]["records"];
    assert_eq!(records.as_array().unwrap().len(), 1);
    assert_eq!(records[0]["fact"]["text"], "若草色");
    assert_eq!(records[0]["previous_id"], *id);
    mcp.close();
}

#[test]
fn mcp_combines_wiki_questions_and_new_records_until_a_citation_is_retracted() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("tree");
    let cli = || Command::new(env!("CARGO_BIN_EXE_irminsul"));
    assert!(
        cli()
            .arg("init")
            .arg(&dir)
            .arg("local")
            .output()
            .unwrap()
            .status
            .success()
    );
    let mut client = Client::start(&dir);
    let mut seq = 1;
    let mut call = |name: &str, arguments: Value| {
        seq += 1;
        let response = client.request(
            seq,
            "tools/call",
            json!({"name":name,"arguments":arguments}),
        );
        assert_eq!(response["isError"], false, "{response}");
        response["structuredContent"].clone()
    };
    let record = |text: &str, reference: &str| {
        json!({"request_id":uuid::Uuid::new_v4(),"topic":"sheet-p30",
        "fact":{"text":text,"source":{"kind":"document","reference":reference}}})
    };
    let port = call("memory_record", record("港の物置", "当番表"));
    let hill = call("memory_record", record("丘の物置", "引き継ぎ票"));
    let page = json!({"topic":"sheet-p30","markdown":"# 星空シート\n所在は未確定",
        "sources":[{"id":port["id"],"version":1},{"id":hill["id"],"version":1}],
        "questions":["港と丘のどちらにあるか"]});
    let mut publish = cli()
        .current_dir(&dir)
        .arg("wiki-publish")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    write!(publish.stdin.take().unwrap(), "{page}").unwrap();
    assert!(publish.wait_with_output().unwrap().status.success());
    let matched = call("memory_search", json!({"query":"港の物置"}));
    assert_eq!(matched["records"].as_array().unwrap().len(), 1);
    assert_eq!(matched["wiki"][0]["questions"], page["questions"]);
    assert_eq!(matched["wiki"][0]["sources"].as_array().unwrap().len(), 2);
    let added = call("memory_record", record("鍵は返却済み", "台帳"));
    // 未確認のまま日次を完了できない。見送りを保存しても検索時の補足は残る。
    let changes = cli()
        .current_dir(&dir)
        .args(["changes", "--since-last-dream"])
        .output()
        .unwrap();
    let changes: Value = serde_json::from_slice(&changes.stdout).unwrap();
    let finish = || {
        cli()
            .current_dir(&dir)
            .args(["finish-dream", "0", "3", changes["token"].as_str().unwrap()])
            .output()
            .unwrap()
    };
    let blocked = finish();
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).starts_with("wiki_review_required:"));
    let result = call("memory_search", json!({"query":"星空シート"}));
    assert_eq!(result["records"], json!([]));
    assert_eq!(result["wiki"][0]["state"], "partial");
    let current = &result["wiki"][0];
    assert_eq!(current["content_state"], "current");
    assert_eq!(current["review"]["counts"]["unreviewed"], 1);
    assert!(current["editorial"].is_null());
    let id = current["id"].as_str().unwrap();
    let snapshot = cli()
        .current_dir(&dir)
        .args(["wiki-review", id])
        .output()
        .unwrap();
    let review: Value = serde_json::from_slice(&snapshot.stdout).unwrap();
    let mut item = review["review"]["items"][0].clone();
    item["decision"] = json!("excluded");
    item["reason"] = json!("other_question");
    let input = json!({"id":id,"version":review["version"],"items":[item],
        "editorial":{"result":"checked","token":review["token"]}});
    let mut edit = cli()
        .current_dir(&dir)
        .arg("wiki-review")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    write!(edit.stdin.take().unwrap(), "{input}").unwrap();
    assert!(edit.wait_with_output().unwrap().status.success());
    assert!(finish().status.success());
    let result = call("memory_search", json!({"query":"星空シート"}));
    assert_eq!(result["wiki"][0]["review"]["counts"]["excluded"], 1);
    let batch = call("memory_get_many", json!({"keys":[id]}));
    let reviewed = &batch["wiki"][id];
    assert_eq!(reviewed["state"], "partial");
    assert_eq!(reviewed["editorial"]["result"], "checked");
    assert_eq!(reviewed["review"]["counts"]["excluded"], 1);
    assert_eq!(reviewed["unreflected_ids"], json!([added["id"]]));
    assert!(!reviewed.to_string().contains("\"token\""));
    assert_eq!(result["wiki"][0]["unreflected"][0]["id"], added["id"]);
    assert_eq!(
        result["wiki"][0]["unreflected"][0]["fact"]["source"]["reference"],
        "台帳"
    );
    call(
        "memory_correct",
        json!({"request_id":uuid::Uuid::new_v4(),"id":port["id"],"version":1,
        "reason":"対象の取り違え","revision":{"retract":{"source":{"kind":"statement","reference":"本人"}}}}),
    );
    let stale = call("memory_get", json!({"key":"sheet-p30"}));
    assert_eq!(stale["wiki"][0]["state"], "stale");
    assert_eq!(stale["wiki"][0]["content_state"], "stale");
    assert_eq!(stale["wiki"][0]["review"]["counts"]["excluded"], 0);
    assert_eq!(stale["wiki"][0]["invalidated"][0]["id"], port["id"]);
    assert_eq!(stale["wiki"][0]["invalidated"][0]["withdrawn"], true);
    assert_eq!(stale["wiki"][0]["unreflected"], stale["records"]);
    assert!(stale["wiki"][0].get("markdown").is_none());
    assert!(stale["wiki"][0].get("questions").is_none());
    assert!(!stale.to_string().contains("港"));
    for query in ["星空シート", "港"] {
        assert_eq!(
            call("memory_search", json!({"query":query})),
            json!({"records":[],"wiki":[]})
        );
    }
    client.close();
}

#[test]
fn mcp_validates_document_versions_without_publishing_files() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("tree");
    let run = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_irminsul"))
            .current_dir(root.path())
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    run(&["init", "tree", "local"]);
    let mut client = Client::start(&dir);
    let path = dir.join("sources/private-note.md");
    std::fs::write(&path, "# 色\n白\n# 未採用部分\n星印").unwrap();
    let register = || run(&["--dir", "tree", "source-register", "private-note.md"]);
    let doc = register();
    let mut seq = 1;
    let mut call = |name: &str, arguments: Value| {
        seq += 1;
        client.request(
            seq,
            "tools/call",
            json!({"name":name,"arguments":arguments}),
        )["structuredContent"]
            .take()
    };
    let record = |id: &Value, version: i64| {
        json!({"request_id":uuid::Uuid::new_v4(),"topic":"test-camera",
        "fact":{"text":"カメラは白","occurred_at":"2025-05-03T12:00:00+09:00",
            "source":{"kind":"document","reference":"色の節","document":{"id":id,"version":version}}}})
    };
    assert_eq!(
        call("memory_record", record(&json!(uuid::Uuid::new_v4()), 1))["error"],
        "not_found"
    );
    let saved = call("memory_record", record(&doc["id"], 1));
    assert_eq!(saved["status"], "occurred");
    assert_eq!(saved["temporal_kind"], "occurrence");
    let before = call("memory_get", json!({"key":saved["id"]}));
    assert_eq!(before["records"][0]["status"], "occurred");
    assert_eq!(before["records"][0]["temporal_kind"], "occurrence");
    assert!(before["records"][0].get("pending_sources").is_none());
    assert_eq!(
        before["records"][0]["fact"]["source"]["document"],
        json!({"id":doc["id"],"version":1})
    );
    for hidden in ["private-note.md", "星印", doc["sha256"].as_str().unwrap()] {
        assert!(!before.to_string().contains(hidden));
    }
    assert_eq!(
        call("memory_search", json!({"query":"星印"})),
        json!({"records":[],"wiki":[]})
    );
    std::fs::write(&path, "# 色\n白は誤記で銀色").unwrap();
    register();
    let at = "2025-05-03T03:00:00Z";
    let pending = call("memory_search", json!({"query":"カメラ","at":at}));
    assert_eq!(pending["records"][0]["time_match"], "occurrence");
    assert_eq!(
        pending["records"][0]["pending_sources"],
        json!([{"id":doc["id"],"cited_version":1,"latest_version":2}])
    );
    for hidden in ["private-note.md", "銀色", doc["sha256"].as_str().unwrap()] {
        assert!(!pending.to_string().contains(hidden));
    }
    assert_eq!(
        call("memory_record", record(&doc["id"], 1))["error"],
        "version_conflict"
    );
    let mut replacement = record(&doc["id"], 2)["fact"].take();
    replacement["text"] = json!("カメラは銀色");
    let corrected = call(
        "memory_correct",
        json!({"request_id":uuid::Uuid::new_v4(),"id":saved["id"],
        "version":1,"revision":{"correct":{"replacement":replacement}},"reason":"ノートの誤記"}),
    );
    assert_eq!(corrected["old"]["status"], "withdrawn");
    let actual = call("memory_get", json!({"key":"test-camera","at":at}));
    assert_eq!(actual["records"].as_array().unwrap().len(), 1);
    assert_eq!(actual["records"][0]["fact"]["text"], "カメラは銀色");
    assert!(actual["records"][0].get("pending_sources").is_none());
    assert_eq!(
        call(
            "memory_get",
            json!({"key":"test-camera","at":"2025-05-03T03:00:01Z"})
        )["records"],
        json!([])
    );
    let history = call("memory_get", json!({"key":saved["id"],"history":true}));
    for (i, version) in [1, 2].into_iter().enumerate() {
        assert_eq!(
            history["records"][i]["fact"]["source"]["document"]["version"],
            version
        );
    }
    client.close();
}

#[test]
fn concurrent_stdio_and_cli_writes_succeed_with_wal_and_busy_timeout() {
    use std::sync::{Arc, Barrier};

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("tree");
    assert!(
        Command::new(env!("CARGO_BIN_EXE_irminsul"))
            .arg("init")
            .arg(&dir)
            .arg("local")
            .output()
            .unwrap()
            .status
            .success()
    );
    let db = rusqlite::Connection::open(dir.join("irminsul.sqlite3")).unwrap();
    let mode: String = db
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode.to_ascii_lowercase(), "wal");
    drop(db);

    let per_worker = 10;
    let barrier = Arc::new(Barrier::new(3));
    let mut handles = Vec::new();

    for worker in 0..2 {
        let dir = dir.clone();
        let barrier = barrier.clone();
        handles.push(std::thread::spawn(move || {
            let mut client = Client::start(&dir);
            barrier.wait();
            for i in 0..per_worker {
                let res = client.request(
                    (i + 2) as u32,
                    "tools/call",
                    json!({"name":"memory_record","arguments":{
                        "request_id":uuid::Uuid::new_v4(),
                        "topic":"concurrent",
                        "fact":{"text":format!("stdio-{worker}-{i}"),
                            "source":{"kind":"statement","reference":format!("w{worker}#{i}")}}
                    }}),
                );
                assert_eq!(res["isError"], false, "{res}");
            }
            client.close();
        }));
    }

    {
        let dir = dir.clone();
        let barrier = barrier.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            for i in 0..per_worker {
                let payload = json!({
                    "request_id":uuid::Uuid::new_v4(),
                    "topic":"concurrent",
                    "fact":{"text":format!("cli-{i}"),
                        "source":{"kind":"statement","reference":format!("cli#{i}")}}
                });
                let mut child = Command::new(env!("CARGO_BIN_EXE_irminsul"))
                    .current_dir(&dir)
                    .arg("record")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                write!(child.stdin.take().unwrap(), "{payload}").unwrap();
                let out = child.wait_with_output().unwrap();
                assert!(out.status.success(), "{out:?}");
            }
        }));
    }

    for handle in handles {
        handle.join().unwrap();
    }

    let stats_out = Command::new(env!("CARGO_BIN_EXE_irminsul"))
        .current_dir(&dir)
        .arg("stats")
        .output()
        .unwrap();
    assert!(stats_out.status.success(), "{stats_out:?}");
    let stats: Value = serde_json::from_slice(&stats_out.stdout).unwrap();
    assert_eq!(stats["records"], per_worker * 3);
}

#[test]
fn stdio_refuses_implicit_migration_of_older_schema() {
    let dir = tempfile::tempdir().unwrap();
    let db = rusqlite::Connection::open(dir.path().join("irminsul.sqlite3")).unwrap();
    db.execute_batch(include_str!("../src/schema.sql")).unwrap();
    drop(db);
    write_private(&dir.path().join("stdio.json"), r#"{"name":"local"}"#);

    let out = Command::new(env!("CARGO_BIN_EXE_irminsul"))
        .arg("--stdio")
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("backup and restore"), "{stderr}");

    let db = rusqlite::Connection::open(dir.path().join("irminsul.sqlite3")).unwrap();
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 1);
    let mode: String = db
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode.to_ascii_lowercase(), "delete");
    assert!(!dir.path().join("irminsul.sqlite3-wal").exists());
}

#[test]
fn stdio_refuses_non_empty_database_with_version_zero() {
    let dir = tempfile::tempdir().unwrap();
    let db = rusqlite::Connection::open(dir.path().join("irminsul.sqlite3")).unwrap();
    db.execute_batch("CREATE TABLE unrelated (id INTEGER PRIMARY KEY);")
        .unwrap();
    drop(db);
    write_private(&dir.path().join("stdio.json"), r#"{"name":"local"}"#);

    let out = Command::new(env!("CARGO_BIN_EXE_irminsul"))
        .arg("--stdio")
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("non-empty"), "{stderr}");
}

#[test]
fn insecure_config_permissions_and_non_loopback_listen_are_rejected() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let stdio_cfg = dir.path().join("stdio.json");
    std::fs::write(&stdio_cfg, r#"{"name":"local"}"#).unwrap();
    std::fs::set_permissions(&stdio_cfg, std::fs::Permissions::from_mode(0o644)).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_irminsul"))
        .arg("--stdio")
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("insecure permissions")
    );

    let agents_cfg = dir.path().join("agents.json");
    std::fs::write(
        &agents_cfg,
        format!(r#"[{{"name":"a","token":"{}"}}]"#, "a".repeat(32)),
    )
    .unwrap();
    std::fs::set_permissions(&agents_cfg, std::fs::Permissions::from_mode(0o644)).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_irminsul"))
        .args(["--http", "--listen", "127.0.0.1:0"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8(out.stderr)
            .unwrap()
            .contains("insecure permissions")
    );

    std::fs::set_permissions(&agents_cfg, std::fs::Permissions::from_mode(0o600)).unwrap();
    let non_loopback = Command::new(env!("CARGO_BIN_EXE_irminsul"))
        .args(["--http", "--listen", "0.0.0.0:8765"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!non_loopback.status.success());
    assert!(
        String::from_utf8(non_loopback.stderr)
            .unwrap()
            .contains("loopback")
    );
}

#[test]
fn mcp_memory_correct_returns_distinct_lifecycle_errors() {
    let dir = tempfile::tempdir().unwrap();
    write_private(&dir.path().join("stdio.json"), r#"{"name":"local"}"#);
    let mut client = Client::start(dir.path());
    let mut seq = 1;
    let mut call_raw = |name: &str, arguments: Value| {
        seq += 1;
        client.request(
            seq,
            "tools/call",
            json!({"name": name, "arguments": arguments}),
        )
    };

    let created = call_raw(
        "memory_record",
        json!({
            "request_id": uuid::Uuid::new_v4(),
            "topic": "lifecycle-mcp",
            "fact": {"text": "初期値", "source": {"kind": "statement", "reference": "m0"}}
        }),
    );
    assert_eq!(created["isError"], false);
    let id = created["structuredContent"]["id"].clone();

    // 現行記録への restore -> not_withdrawn
    let res_not_withdrawn = call_raw(
        "memory_correct",
        json!({
            "request_id": uuid::Uuid::new_v4(),
            "id": id,
            "version": 1,
            "reason": "現行へのrestore",
            "revision": {"restore": {"source": {"kind": "statement", "reference": "m1"}}}
        }),
    );
    assert_eq!(res_not_withdrawn["isError"], true);
    assert_eq!(
        res_not_withdrawn["structuredContent"]["error"],
        "not_withdrawn"
    );

    // 撤回 → 最新 version での再撤回 -> already_withdrawn
    let retracted = call_raw(
        "memory_correct",
        json!({
            "request_id": uuid::Uuid::new_v4(),
            "id": id,
            "version": 1,
            "reason": "撤回",
            "revision": {"retract": {"source": {"kind": "statement", "reference": "m2"}}}
        }),
    );
    assert_eq!(retracted["isError"], false);
    let res_already_withdrawn = call_raw(
        "memory_correct",
        json!({
            "request_id": uuid::Uuid::new_v4(),
            "id": id,
            "version": 2,
            "reason": "二重撤回",
            "revision": {"retract": {"source": {"kind": "statement", "reference": "m3"}}}
        }),
    );
    assert_eq!(res_already_withdrawn["isError"], true);
    assert_eq!(
        res_already_withdrawn["structuredContent"]["error"],
        "already_withdrawn"
    );

    // 復帰 → correct で後続作成 → 旧記録への restore -> has_successor
    let restored = call_raw(
        "memory_correct",
        json!({
            "request_id": uuid::Uuid::new_v4(),
            "id": id,
            "version": 2,
            "reason": "復帰",
            "revision": {"restore": {"source": {"kind": "statement", "reference": "m4"}}}
        }),
    );
    assert_eq!(restored["isError"], false);
    let replaced = call_raw(
        "memory_correct",
        json!({
            "request_id": uuid::Uuid::new_v4(),
            "id": id,
            "version": 3,
            "reason": "訂正",
            "revision": {"correct": {"replacement": {
                "text": "訂正後",
                "source": {"kind": "statement", "reference": "m5"}
            }}}
        }),
    );
    assert_eq!(replaced["isError"], false);
    let res_has_successor = call_raw(
        "memory_correct",
        json!({
            "request_id": uuid::Uuid::new_v4(),
            "id": id,
            "version": 4,
            "reason": "後続ありのrestore",
            "revision": {"restore": {"source": {"kind": "statement", "reference": "m6"}}}
        }),
    );
    assert_eq!(res_has_successor["isError"], true);
    assert_eq!(
        res_has_successor["structuredContent"]["error"],
        "has_successor"
    );

    client.close();
}

#[test]
fn unclassified_memory_is_immediately_searchable_from_another_client() {
    let dir = tempfile::tempdir().unwrap();
    write_private(&dir.path().join("stdio.json"), r#"{"name":"local"}"#);
    let mut writer = Client::start(dir.path());
    let mut reader = Client::start(dir.path());
    let tools = writer.request(2, "tools/list", json!({}));
    let schema = &tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "memory_record")
        .unwrap()["inputSchema"];
    assert!(
        !schema["required"]
            .as_array()
            .unwrap()
            .contains(&json!("topic"))
    );
    assert!(schema["properties"]["entity_ids"].is_object());
    let saved=writer.request(3,"tools/call",json!({"name":"memory_record","arguments":{"request_id":uuid::Uuid::new_v4(),"fact":{"text":"架空の機体を購入","source":{"kind":"statement","reference":"試験"}}}}));
    let found = reader.request(
        2,
        "tools/call",
        json!({"name":"memory_search","arguments":{"query":"架空の機体"}}),
    );
    let row = &found["structuredContent"]["records"][0];
    assert!(row["id"].is_string());
    assert_eq!(row["id"], saved["structuredContent"]["id"]);
    assert!(row["topic"].is_null());
    assert_eq!(found["structuredContent"]["wiki"], json!([]));
    writer.close();
    reader.close();
}

mod common;

#[test]
fn mcp_reads_locally_published_relations_and_invalidates_them_on_correction() {
    let dir = tempfile::tempdir().unwrap();
    write_private(&dir.path().join("stdio.json"), r#"{"name":"local"}"#);
    let mut client = Client::start(dir.path());
    common::publish_dependencies(dir.path());
    let call = json!({"name":"memory_get","arguments":{"key":"storage","depth":2,"at":"2025-03-01T00:00:00Z"}});
    let response = client.request(2, "tools/call", call.clone());
    let edges = &response["structuredContent"]["relations"];
    assert_eq!(edges[0]["to_name"], "storage");
    assert_eq!(edges[1]["from_name"], "gallery");
    let result = client.request(
        5,
        "tools/call",
        json!({"name":"memory_search","arguments":{"query":"接続手順2"}}),
    );
    let page = &result["structuredContent"]["wiki"][0];
    assert_eq!(page["sections"].as_array().unwrap().len(), 2);
    assert!(response["structuredContent"].get("wiki").is_none());
    let fetched = client.request(
        6,
        "tools/call",
        json!({"name":"memory_get","arguments":{"key":page["id"]}}),
    );
    assert_eq!(fetched["structuredContent"]["reference"]["kind"], "page");
    assert_eq!(
        fetched["structuredContent"]["evidence"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let batch = client.request(
        7,
        "tools/call",
        json!({"name":"memory_get_many","arguments":{"keys":[page["id"],page["sections"][0]["id"]]}}),
    );
    let data = &batch["structuredContent"];
    assert_eq!(
        data["results"][0]["evidence_ids"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        data["results"][1]["evidence_ids"].as_array().unwrap().len(),
        1
    );
    assert_eq!(data["records"].as_object().unwrap().len(), 2);
    assert_eq!(data["wiki"].as_object().unwrap().len(), 1);
    let citation = &edges[0]["sources"][0];
    let corrected = client.request(
        3,
        "tools/call",
        json!({"name":"memory_correct","arguments":{
        "request_id":uuid::Uuid::new_v4(),"id":citation["id"],"version":citation["version"],
        "reason":"確認結果","revision":{"correct":{"replacement":{"text":"依存先が異なる",
        "source":{"kind":"statement","reference":"再確認"}}}}}}),
    );
    assert_eq!(corrected["isError"], false);
    assert_eq!(
        client.request(4, "tools/call", call)["structuredContent"]["relations"],
        json!([])
    );
    let left = client.request(
        6,
        "tools/call",
        json!({"name":"memory_get","arguments":{"key":page["id"]}}),
    );
    assert_eq!(
        left["structuredContent"]["wiki"][0]["markdown"],
        "接続手順1"
    );
    assert_eq!(
        left["structuredContent"]["evidence"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_ne!(
        left["structuredContent"]["evidence"][0]["id"],
        citation["id"]
    );
    assert!(!left.to_string().contains("接続手順2"));
    assert!(
        left["structuredContent"]["wiki"][0]["unreflected"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == corrected["structuredContent"]["new"]["id"])
    );
    client.close();
}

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
    std::fs::write(dir.path().join("stdio.json"), r#"{"name":"local"}"#).unwrap();
    let mut a = Client::start(dir.path());
    let mut b = Client::start(dir.path());
    assert_eq!(
        a.request(2, "tools/list", json!({}))["tools"]
            .as_array()
            .unwrap()
            .len(),
        4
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
    std::fs::write(dir.path().join("stdio.json"), r#"{"name":"local"}"#).unwrap();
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
    client.close();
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

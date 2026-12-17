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
fn two_stdio_processes_share_committed_records_and_enforce_local_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let missing = Command::new(env!("CARGO_BIN_EXE_irminsul"))
        .arg("--stdio")
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!missing.status.success());
    assert!(!dir.path().join("irminsul.sqlite3").exists());
    std::fs::write(
        dir.path().join("stdio.json"),
        r#"{"name":"local","permissions":["record","read"]}"#,
    )
    .unwrap();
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
    let denied = b.request(
        3,
        "tools/call",
        json!({"name":"memory_get","arguments":{"key":"camera","history":true}}),
    );
    assert_eq!(denied["structuredContent"]["error"], "forbidden");
    a.close();
    b.close();
}

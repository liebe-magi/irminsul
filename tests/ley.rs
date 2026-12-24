use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    process::{Child, Command, Stdio},
};
use uuid::Uuid;

fn bin(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_irminsul"));
    cmd.current_dir(dir).args(args);
    cmd
}
fn call(dir: &Path, args: &[&str], data: Value) -> Result<Value, String> {
    let mut child = bin(dir, args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if !data.is_null() {
        write!(child.stdin.take().unwrap(), "{data}").unwrap();
    }
    let output = child.wait_with_output().unwrap();
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into());
    }
    Ok(serde_json::from_slice(&output.stdout).unwrap())
}
fn private(path: &Path, data: Value) {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    write!(file, "{data}").unwrap();
}
struct Service(Child, String);
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn serve(dir: &Path, args: &[&str]) -> Service {
    let mut child = bin(dir, args).stderr(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stderr.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let url = line
        .split_whitespace()
        .find(|s| s.starts_with("http://"))
        .unwrap_or_else(|| panic!("{line}"));
    Service(child, url.trim_end_matches("/mcp").to_owned())
}

#[tokio::test]
async fn federation_publication_and_review() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let cli = |args: &[&str], v| call(dir, args, v).unwrap();
    cli(&["init", "tree", "reader"], Value::Null);
    let a = cli(&["ley", "init", "admin", "public"], Value::Null)["line"].clone();
    let b = cli(&["ley", "init", "admin-b", "public-b"], Value::Null)["line"].clone();
    let doc = Uuid::new_v4().to_string();
    let publish = |admin: &str, body: &str, v: &str| {
        fs::write(dir.join("file.md"), body).unwrap();
        cli(
            &["ley", "stage", admin, &doc, "同名資料", "file.md"],
            Value::Null,
        );
        cli(&["ley", "publish", admin, &doc, v], Value::Null);
    };
    publish("admin", "# 転送\n朝8時まで", "1");
    publish("admin-b", "# 納品\n共有先B", "1");
    let token = Uuid::new_v4().to_string();
    for path in ["public/readers.json", "public-b/readers.json"] {
        private(&dir.join(path), json!([{"name":"test","token":token}]));
    }
    let server = serve(dir, &["ley", "serve", "public", "127.0.0.1:0"]);
    let other = serve(dir, &["ley", "serve", "public-b", "127.0.0.1:0"]);
    let config = dir.join("tree/ley-lines.json");
    let mut lines = json!([{"id":a,"name":"観測所","url":server.1,"token":token,"allow_references":true},
        {"id":b,"name":"機材室","url":other.1,"token":token}]);
    private(&config, lines.clone());
    let search = |v| cli(&["ley", "search", "tree"], v);
    assert_eq!(search(json!({"query":"転送"}))["ley_results"], json!([]));
    lines[0]["forward_query_by_default"] = json!(true);
    private(&config, lines.clone());
    let auto = search(json!({"query":"転送"}));
    assert_eq!(auto["ley_results"].as_array().unwrap().len(), 1);
    assert_eq!(
        auto["ley_results"][0]["matches"][0]["title"], "同名資料",
        "{auto}"
    );
    assert_eq!(
        search(json!({"query":"転送","ley_lines":[]}))["ley_results"],
        json!([])
    );
    assert_eq!(
        search(json!({"query":"転送","history":true}))["ley_results"],
        json!([])
    );
    for invalid in [
        Value::Null,
        json!([{"id":a,"keyword":" "}]),
        json!([{"id":a}]),
    ] {
        assert!(
            call(
                dir,
                &["ley", "search", "tree"],
                json!({"query":"個人","ley_lines":invalid})
            )
            .is_err()
        );
    }
    let only_b = search(json!({"query":"転送","ley_lines":[{"id":b,"keyword":"納品"}]}));
    assert_eq!(only_b["ley_results"].as_array().unwrap().len(), 1);
    assert!(!only_b.to_string().contains("朝8時"));
    let both = json!({"query":"私的な語","ley_lines":[{"id":a,"keyword":"転送"},{"id":b,"keyword":"納品"}]});
    let full = search(both.clone());
    assert_eq!(full["partial"], false);
    assert!(full["ley_results"][0].to_string().contains("朝8時"));
    assert!(full["ley_results"][1].to_string().contains("共有先B"));
    drop(other);
    let partial = search(both);
    assert_eq!(partial["partial"], true);
    assert_eq!(
        partial["ley_results"][1],
        json!({"id":b,"status":"unavailable"})
    );
    assert!(partial["ley_results"][0].to_string().contains("朝8時"));
    let citation = json!({"line":a,"document":doc,"version":1,"section":1});
    let entity = Uuid::new_v4();
    let wiki = Uuid::new_v4();
    cli(
        &["ley", "compile", "admin"],
        json!([
            {"id":entity,"kind":"entity","label":"試験対象","citations":[citation]},
            {"id":wiki,"kind":"wiki","label":"転送手順のまとめ","requires":[entity]}
        ]),
    );
    let decision = Uuid::new_v4();
    let track = |v| cli(&["ley", "track", "tree"], v);
    track(json!({"id":decision,"version":1,"label":"開始時刻","citations":[citation]}));
    let child = Uuid::new_v4();
    track(
        json!({"id":child,"version":1,"label":"起床時刻","requires":[{"id":decision,"version":1}]}),
    );
    let review = || cli(&["ley", "review", "tree"], Value::Null);
    assert_eq!(review(), json!([]));
    let viewer = serve(
        dir,
        &[
            "--dir",
            "tree",
            "wiki-serve",
            "--login",
            "reader",
            "--listen",
            "127.0.0.1:0",
        ],
    );
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let page = async |path: &str| {
        http.get(format!("{}{path}", viewer.1))
            .header("tailscale-user-login", "reader")
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    };
    let graph = format!("/ley/{}", a.as_str().unwrap());
    assert!(page(&graph).await.contains("転送手順のまとめ"));
    assert!(page(&format!("{graph}/{doc}/1/1")).await.contains("朝8時"));
    publish("admin", "# 転送\n朝7時まで", "2");
    assert!(!page(&graph).await.contains("転送手順のまとめ"));
    assert!(!page(&format!("{graph}/{doc}/1/1")).await.contains("朝8時"));
    assert_eq!(review().as_array().unwrap().len(), 2);
    assert!(page("/ley").await.contains("開始時刻"));
    assert!(page("/ley").await.contains("起床時刻"));
    assert_eq!(review().as_array().unwrap().len(), 2);
    let mut updated = citation.clone();
    updated["version"] = json!(2);
    track(json!({"id":decision,"version":2,"label":"開始時刻","citations":[updated]}));
    assert_eq!(review().as_array().unwrap().len(), 1);
    cli(
        &["ley", "retire", "tree", &child.to_string(), "1"],
        Value::Null,
    );
    assert_eq!(review(), json!([]));
    private(&dir.join("public/readers.json"), json!([]));
    assert!(!page(&graph).await.contains("同名資料"));
    let revoked = search(json!({"query":"転送"}));
    assert_eq!(
        revoked["ley_results"][0],
        json!({"id":a,"status":"inaccessible"})
    );
    assert_eq!(review()[0]["status"], "inaccessible");
    assert!(
        !cli(&["--dir", "tree", "search", "転送"], Value::Null)
            .to_string()
            .contains("同名資料")
    );
}

#[test]
fn compare_stdio_is_read_only() {
    let dir = tempfile::tempdir().unwrap();
    call(dir.path(), &["init", "tree", "test"], Value::Null).unwrap();
    private(&dir.path().join("tree/ley-lines.json"), json!([]));
    let mut child = bin(dir.path(), &["ley", "compare", "tree"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut send = |msg: Value| {
        writeln!(input, "{msg}").unwrap();
        if msg.get("id").is_none() {
            return Value::Null;
        }
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };
    let init = send(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}),
    );
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("保存・共有禁止")
    );
    send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let tools = send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    let list = tools["result"]["tools"].as_array().unwrap();
    assert_eq!(list.len(), 5);
    assert!(
        list.iter()
            .all(|t| t["annotations"]["readOnlyHint"] == true)
    );
    let search = list.iter().find(|t| t["name"] == "memory_search").unwrap();
    assert_eq!(search["annotations"]["openWorldHint"], true);
    let response = send(
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"転送","ley_lines":[]}}}),
    );
    assert_eq!(
        response["result"]["structuredContent"]["partial"], false,
        "{response}"
    );
    let denied = send(
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"memory_record","arguments":{}}}),
    );
    assert!(denied.get("error").is_some() || denied["result"]["isError"] == true);
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[tokio::test]
async fn shared_mcp_rechecks_bearer_on_existing_connection() {
    use rmcp::{
        ServiceExt,
        model::{CallToolRequestParams, object},
        transport::{
            StreamableHttpClientTransport,
            streamable_http_client::StreamableHttpClientTransportConfig,
        },
    };
    let dir = tempfile::tempdir().unwrap();
    let id = call(
        dir.path(),
        &["ley", "init", "editor", "public"],
        Value::Null,
    )
    .unwrap()["line"]
        .clone();
    let token = Uuid::new_v4().to_string();
    let readers = dir.path().join("public/readers.json");
    private(&readers, json!([{"name":"team","token":token}]));
    let server = serve(dir.path(), &["ley", "serve", "public", "127.0.0.1:0"]);
    let config = StreamableHttpClientTransportConfig::with_uri(format!("{}/mcp", server.1))
        .auth_header(token);
    let mcp = ().serve(StreamableHttpClientTransport::from_config(config)).await.unwrap();
    let tools = mcp.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 2);
    assert!(
        tools
            .iter()
            .all(|t| matches!(t.name.as_ref(), "ley_search" | "ley_get"))
    );
    let req = || {
        CallToolRequestParams::new("ley_search")
            .with_arguments(object(json!({"line":id,"keyword":"試験"})))
    };
    let result = mcp.call_tool(req()).await.unwrap();
    assert_eq!(result.structured_content.unwrap()["status"], "ok");
    private(&readers, json!([]));
    assert!(mcp.call_tool(req()).await.is_err());
}

#[test]
fn compilation_is_atomic_and_retracts_transitive_dependencies() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let run = |op: &str, data| call(dir, &["ley", op, "admin"], data);
    let line = call(dir, &["ley", "init", "admin", "public"], Value::Null).unwrap()["line"].clone();
    let doc = Uuid::new_v4().to_string();
    fs::write(dir.join("test.md"), "# 設備\n試験機Aは観測室にある。").unwrap();
    call(
        dir,
        &["ley", "stage", "admin", &doc, "機器一覧", "test.md"],
        Value::Null,
    )
    .unwrap();
    call(dir, &["ley", "publish", "admin", &doc, "1"], Value::Null).unwrap();
    let c = json!({"line":line,"document":doc,"version":1,"section":1});
    let [a, b, rel, wiki] = [(); 4].map(|_| Uuid::new_v4());
    let mut batch = json!([
        {"kind":"entity","label":"試験機A","id":a,"citations":[c]},
        {"kind":"entity","label":"観測室","id":b,"citations":[c]},
        {"kind":"relation","label":"located_in","id":rel,"requires":[a,b],"citations":[c],
            "define_kind":{"meaning":"場所","from_role":"機器","to_role":"場所","distinction":"設置場所を示す"}},
        {"kind":"wiki","label":"設備","markdown":"機材の配置","id":wiki,"requires":[rel]}
    ]);
    batch[2]["citations"][0]["line"] = json!(Uuid::new_v4());
    assert!(run("compile", batch.clone()).is_err());
    assert_eq!(run("dream", Value::Null).unwrap()["nodes"], json!([]));
    batch[2]["citations"][0]["line"] = line;
    run("compile", batch).unwrap();
    let kinds = call(dir, &["ley", "kinds", "admin", "located"], Value::Null).unwrap();
    assert_eq!(kinds[0]["kind"], "located_in");
    assert_eq!(
        run("dream", Value::Null).unwrap()["nodes"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    let result = call(
        dir,
        &["ley", "retract", "admin", &a.to_string()],
        Value::Null,
    )
    .unwrap();
    assert_eq!(result["withdrawn"], 3);
    let after = run("dream", Value::Null).unwrap();
    assert_eq!(after["nodes"][0]["id"], json!(b));
    assert_eq!(after["nodes"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn remote_compare_is_scoped_read_only_and_revocable() {
    use rmcp::{
        ServiceExt,
        model::{CallToolRequestParams, object},
        transport::{
            StreamableHttpClientTransport,
            streamable_http_client::StreamableHttpClientTransportConfig,
        },
    };
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let cli = |args: &[&str], v| call(dir, args, v).unwrap();
    cli(&["init", "tree", "reader"], Value::Null);
    cli(
        &["--dir", "tree", "record"],
        json!({
            "request_id":Uuid::new_v4(),"fact":{"text":"転送には45分","source":{"kind":"observation","reference":"試験"}}
        }),
    );
    // HTTP must not depend on enabling local stdio access.
    fs::remove_file(dir.join("tree/stdio.json")).unwrap();
    let line = cli(&["ley", "init", "admin", "public"], Value::Null)["line"].clone();
    let doc = Uuid::new_v4().to_string();
    fs::write(dir.join("guide.md"), "# 試験\n転送は8時まで").unwrap();
    cli(
        &["ley", "stage", "admin", &doc, "観測所", "guide.md"],
        Value::Null,
    );
    cli(&["ley", "publish", "admin", &doc, "1"], Value::Null);
    let upstream = Uuid::new_v4();
    private(
        &dir.join("public/readers.json"),
        json!([{"name":"akasha","token":upstream}]),
    );
    let public = serve(dir, &["ley", "serve", "public", "127.0.0.1:0"]);
    private(
        &dir.join("tree/ley-lines.json"),
        json!([
            {"id":line,"name":"観測所","token":upstream,"url":public.1,"forward_query_by_default":true}
        ]),
    );
    let agents = dir.join("tree/ley-agents.json");
    let (alice, bob) = (Uuid::new_v4(), Uuid::new_v4());
    private(
        &agents,
        json!([
            {"name":"alice","token":alice,"lines":[line]},
            {"name":"bob","token":bob,"lines":[]}
        ]),
    );
    let remote = serve(dir, &["ley", "compare-serve", "tree", "127.0.0.1:0"]);
    let url = format!("{}/mcp", remote.1);
    let connect = async |token: Uuid| {
        let config = StreamableHttpClientTransportConfig::with_uri(url.clone())
            .auth_header(token.to_string());
        ().serve(StreamableHttpClientTransport::from_config(config))
            .await
            .unwrap()
    };
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(http.post(&url).send().await.unwrap().status(), 401);
    assert_eq!(
        http.post(&url)
            .bearer_auth(upstream)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        http.post(&url)
            .bearer_auth(alice)
            .header("Origin", "https://example.invalid")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    for route in ["/ley", "/api/v1/memory"] {
        assert_eq!(
            http.post(format!("{}{route}", remote.1))
                .bearer_auth(alice)
                .send()
                .await
                .unwrap()
                .status(),
            404
        );
    }
    let first = connect(alice).await;
    let second = connect(bob).await;
    let info = first.peer_info().unwrap();
    let names = info.instructions.as_ref().unwrap();
    assert!(names.contains("観測所") && !names.contains(&upstream.to_string()));
    assert!(
        !second
            .peer_info()
            .unwrap()
            .instructions
            .as_ref()
            .unwrap()
            .contains("観測所")
    );
    let tools = first.list_all_tools().await.unwrap();
    assert_eq!(tools.len(), 5);
    assert!(tools.iter().all(|t| matches!(
        t.name.as_ref(),
        "memory_search" | "memory_get" | "memory_get_many" | "ley_search" | "ley_get"
    )));
    let req =
        |op: &'static str, args: Value| CallToolRequestParams::new(op).with_arguments(object(args));
    let auto = || req("memory_search", json!({"query":"転送"}));
    let hit = first
        .call_tool(auto())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(hit["partial"], false);
    assert!(hit["records"].to_string().contains("45分"));
    assert!(!hit.to_string().contains(&upstream.to_string()));
    assert_eq!(hit["ley_results"][0]["matches"][0]["document"], doc);
    let empty = second
        .call_tool(auto())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(empty["ley_results"], json!([]));
    assert!(empty["records"].to_string().contains("45分"));
    let forced = second
        .call_tool(req(
            "memory_search",
            json!({"query":"私的","ley_lines":[{"id":line,"keyword":"転送"}]}),
        ))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(forced["partial"], true);
    assert_eq!(
        forced["ley_results"],
        json!([{"id":line,"status":"inaccessible"}])
    );
    let cite = || {
        req(
            "ley_get",
            json!({"line":line,"document":doc,"version":1,"section":1}),
        )
    };
    assert!(
        first
            .call_tool(cite())
            .await
            .unwrap()
            .structured_content
            .unwrap()
            .to_string()
            .contains("8時")
    );
    assert_eq!(
        second
            .call_tool(cite())
            .await
            .unwrap()
            .structured_content
            .unwrap()["status"],
        "inaccessible"
    );
    let denied = second
        .call_tool(req("ley_search", json!({"line":line,"keyword":"転送"})))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(denied, json!({"status":"inaccessible"}));
    for method in ["memory_record", "memory_correct"] {
        assert!(
            !first
                .call_tool(req(method, json!({})))
                .await
                .is_ok_and(|r| r.is_error != Some(true))
        );
    }
    private(&agents, json!([{"name":"alice","token":alice,"lines":[]}]));
    assert_eq!(
        first
            .call_tool(cite())
            .await
            .unwrap()
            .structured_content
            .unwrap()["status"],
        "inaccessible"
    );
    assert!(second.call_tool(auto()).await.is_err());
}

#[tokio::test]
async fn protocol_rejects_missing_future_or_malformed_requests_before_lookup() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let line = call(dir, &["ley", "init", "admin", "public"], Value::Null).unwrap()["line"].clone();
    let token = Uuid::new_v4();
    private(
        &dir.join("public/readers.json"),
        json!([{"name":"agent","token":token}]),
    );
    let server = serve(dir, &["ley", "serve", "public", "127.0.0.1:0"]);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{}/ley", server.1);
    let req = |v: &Value| client.post(&url).bearer_auth(token).json(v);
    let old = json!({"op":"search","line":line,"keyword":"転送"});
    let future = json!({"protocol_version":2,"request":{"op":"future"}});
    assert_eq!(
        client
            .post(&url)
            .json(&future)
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    for bad in [&old, &future] {
        let res = req(bad).send().await.unwrap();
        assert_eq!(res.status(), 409);
        assert_eq!(
            res.json::<Value>().await.unwrap(),
            json!({"error":"unsupported_protocol_version","supported_versions":[1]})
        );
    }
    let bad = req(&json!({"protocol_version":1,"request":{"op":"record"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    let res = req(&json!({"protocol_version":1,"request":old}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let result = res.json::<Value>().await.unwrap();
    assert_eq!(result["protocol_version"], 1);
    assert_eq!(result["result"]["matches"], json!([]));
}

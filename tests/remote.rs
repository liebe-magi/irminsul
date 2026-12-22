use std::{
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
};

use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

struct Server {
    _work: TempDir,
    tree: PathBuf,
    child: Child,
    url: String,
}

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_irminsul"))
}

fn private_file(path: &Path, bytes: &[u8]) {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .unwrap()
        .write_all(bytes)
        .unwrap();
}

impl Server {
    fn start(token: &str, api: bool) -> Self {
        let work = tempfile::tempdir().unwrap();
        let tree = work.path().join("tree");
        assert!(
            bin()
                .arg("init")
                .arg(&tree)
                .arg("local")
                .output()
                .unwrap()
                .status
                .success()
        );
        private_file(
            &tree.join("agents.json"),
            json!([{"name":"remote-actor","token":token}])
                .to_string()
                .as_bytes(),
        );
        let mut cmd = bin();
        cmd.args(["--http", "--listen", "127.0.0.1:0"]).arg(&tree);
        if api {
            cmd.arg("--api");
        }
        let child = cmd.stderr(Stdio::piped()).spawn().unwrap();
        let mut server = Self {
            _work: work,
            tree,
            child,
            url: String::new(),
        };
        let mut line = String::new();
        let mut stderr = BufReader::new(server.child.stderr.take().unwrap());
        stderr.read_line(&mut line).unwrap();
        server.url = line
            .trim()
            .strip_prefix("Irminsul ")
            .unwrap()
            .strip_suffix("/mcp")
            .unwrap()
            .to_owned();
        if api {
            let mut api_line = String::new();
            stderr.read_line(&mut api_line).unwrap();
            assert!(api_line.contains("/api/v1"));
        }
        server
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn remote(
    dir: &Path,
    url: &str,
    token_file: &Path,
    args: &[&str],
    input: Option<&Value>,
) -> Output {
    let mut child = bin()
        .current_dir(dir)
        .arg("remote")
        .args(args)
        .env("IRMINSUL_REMOTE_URL", url)
        .env("IRMINSUL_REMOTE_TOKEN_FILE", token_file)
        .env_remove("IRMINSUL_REMOTE_CA_FILE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(value) = input {
        writeln!(child.stdin.take().unwrap(), "{value}").unwrap();
    }
    child.wait_with_output().unwrap()
}

fn success(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn remote_cli_records_searches_and_corrects_from_a_directory_without_a_db() {
    let token = Uuid::new_v4().to_string();
    let server = Server::start(&token, true);
    let client = tempfile::tempdir().unwrap();
    let token_file = client.path().join("token");
    private_file(&token_file, format!("{token}\n").as_bytes());
    let run = |args: &[&str], input: Option<&Value>| {
        remote(client.path(), &server.url, &token_file, args, input)
    };
    let fact =
        |text| json!({"text":text,"source":{"kind":"statement","reference":"fictional test"}});
    let raw =
        json!({"request_id":Uuid::new_v4(),"mentions":["blue-device"],"fact":fact("workshop")});
    let unclassified = success(run(&["record"], Some(&raw)));
    let result = success(run(&["search", "blue-device"], None));
    assert_eq!(result["records"][0]["id"], unclassified["id"]);
    assert!(result["records"][0]["topic"].is_null());
    let request =
        json!({"request_id":Uuid::new_v4(),"topic":"test-camera","fact":fact("camera is silver")});
    let saved = success(run(&["record"], Some(&request)));
    assert_eq!(success(run(&["record"], Some(&request))), saved);
    let found = success(run(&["search", "silver"], None));
    assert_eq!(found["records"][0]["id"], saved["id"]);
    assert_eq!(found["records"][0]["recorded_by"], "remote-actor");
    assert_eq!(
        success(run(&["inspect", "unknown"], None))["records"],
        json!([])
    );
    let mut correction = json!({"request_id":Uuid::new_v4(),"id":saved["id"],"version":saved["version"],
        "reason":"wrong color","revision":{"correct":{"replacement":fact("camera is black")}}});
    let corrected = success(run(&["correct"], Some(&correction)));
    assert_eq!(corrected["old"]["id"], saved["id"]);
    let old = success(run(&["inspect", saved["id"].as_str().unwrap()], None));
    assert_eq!(old["reference"]["state"], "inactive");
    assert_eq!(
        old["reference"]["current_ids"],
        json!([corrected["new"]["id"]])
    );
    assert_eq!(old["records"], json!([]));
    assert!(!old.to_string().contains("silver"));
    let batch = success(run(
        &[
            "inspect-many",
            saved["id"].as_str().unwrap(),
            "test-camera",
            "unknown",
            " TEST-camera ",
        ],
        None,
    ));
    assert_eq!(batch["results"].as_array().unwrap().len(), 4);
    let new_id = &corrected["new"]["id"];
    assert_eq!(batch["results"][0]["next_key"], *new_id);
    assert_eq!(batch["results"][0]["record_ids"], json!([]));
    assert_eq!(batch["results"][1]["record_ids"], json!([new_id]));
    assert_eq!(batch["results"][2]["reference"]["state"], "not_found");
    assert_eq!(batch["results"][3]["key"], *new_id);
    assert_eq!(batch["records"].as_object().unwrap().len(), 1);
    assert_eq!(
        batch["records"][new_id.as_str().unwrap()]["fact"]["text"],
        "camera is black"
    );
    assert!(!batch.to_string().contains("silver"));
    assert!(!run(&["inspect-many"], None).status.success());
    assert!(!run(&["inspect-many", "   "], None).status.success());
    correction["request_id"] = json!(Uuid::new_v4());
    let conflict = run(&["correct"], Some(&correction));
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("version_conflict"));
    let history = success(run(&["inspect", "test-camera", "--history"], None));
    assert_eq!(history["records"].as_array().unwrap().len(), 2);
    let current = success(
        bin()
            .arg("--dir")
            .arg(&server.tree)
            .args(["inspect", "test-camera"])
            .output()
            .unwrap(),
    );
    assert_eq!(current["records"][0]["id"], corrected["new"]["id"]);
    assert_eq!(current["records"][0]["fact"]["text"], "camera is black");
    assert!(!client.path().join("irminsul.sqlite3").exists());
}

#[tokio::test]
async fn api_is_opt_in_and_rejects_unauthorized_or_invalid_requests() {
    let token = Uuid::new_v4().to_string();
    let disabled = Server::start(&token, false);
    let enabled = Server::start(&token, true);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = |server: &Server| {
        client
            .post(format!("{}/api/v1/memory", server.url))
            .json(&json!({"operation":"get","arguments":{"key":"unknown"}}))
    };
    assert_eq!(
        post(&disabled)
            .bearer_auth(&token)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        post(&enabled)
            .bearer_auth("wrong")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        post(&enabled)
            .bearer_auth(&token)
            .header("origin", "https://example.net")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    for body in [
        json!({"operation":"forget","arguments":{"id":Uuid::new_v4()}}),
        json!({"operation":"get","arguments":{"key":null}}),
        json!({"operation":"get","arguments":{"key":"unknown"},"actor":"local"}),
    ] {
        let response = post(&enabled)
            .bearer_auth(&token)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 422);
        assert_eq!(
            response.json::<Value>().await.unwrap(),
            json!({"error":"invalid_input"})
        );
    }
}

#[test]
fn remote_cli_rejects_cleartext_remote_urls_and_unprotected_tokens() {
    let client = tempfile::tempdir().unwrap();
    let token = Uuid::new_v4().to_string();
    let file = client.path().join("token");
    private_file(&file, token.as_bytes());
    let run = |url: &str| remote(client.path(), url, &file, &["search", "test"], None);
    for url in [
        "http://192.0.2.1",
        "https://user:pass@example.net",
        "https://example.net/?token=secret",
    ] {
        let out = run(url);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("must be an HTTPS origin"));
        assert!(!stderr.contains(url));
    }
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let out = run("https://example.net");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("insecure permissions"));
    assert!(!stderr.contains(&token));
}

mod common;

#[test]
fn remote_inspect_traverses_the_same_graph_at_the_requested_time() {
    let token = Uuid::new_v4().to_string();
    let server = Server::start(&token, true);
    common::publish_dependencies(&server.tree);
    let client = tempfile::tempdir().unwrap();
    let path = client.path().join("token");
    private_file(&path, token.as_bytes());
    let run = |args: &[&str]| success(remote(client.path(), &server.url, &path, args, None));
    let result = run(&[
        "inspect",
        "gallery",
        "--at",
        "2025-01-01T00:00:00Z",
        "--depth",
        "2",
    ]);
    assert_eq!(result["relations"][1]["to_name"], "storage");
    assert_eq!(result["relations"][1]["hop"], 2);
    assert!(result.get("wiki").is_none());
    let current = run(&["search", "依存一覧"]);
    let page = &current["wiki"][0];
    let key = page["sections"][0]["id"].as_str().unwrap();
    let rejected = remote(
        client.path(),
        &server.url,
        &path,
        &["inspect", key, "--history"],
        None,
    );
    assert!(!rejected.status.success());
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("400 Bad Request: wiki_requires_current_lookup")
    );
    let got = run(&["inspect", key]);
    assert_eq!(got["reference"]["page_id"], page["id"]);
    assert_eq!(got["evidence"].as_array().unwrap().len(), 1);
    assert_eq!(
        got["evidence"][0]["fact"]["source"]["reference"],
        "接続試験"
    );
    assert_eq!(
        got,
        success(
            bin()
                .arg("--dir")
                .arg(&server.tree)
                .args(["inspect", key])
                .output()
                .unwrap()
        )
    );
    assert_eq!(
        run(&["inspect", page["sections"][0]["id"].as_str().unwrap()])["wiki"][0],
        *page
    );
    assert_eq!(
        run(&[
            "inspect",
            "gallery",
            "--at",
            "2024-12-31T23:59:59Z",
            "--depth",
            "2"
        ])["relations"],
        json!([])
    );
}

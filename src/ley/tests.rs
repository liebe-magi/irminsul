use super::*;
use std::fs;
use tempfile::tempdir;

#[test]
fn section_versions_are_immutable_and_cursors_expire() -> Result<()> {
    let temp = tempdir()?;
    let admin = temp.path().canonicalize()?.join("admin");
    let public = temp.path().canonicalize()?.join("public");
    let file = temp.path().canonicalize()?.join("private-name.md");
    let id = catalog::init(&admin, &public)?;
    let line = serde_json::from_value(id["line"].clone())?;
    let document = Uuid::new_v4();
    let doc = document.to_string();
    let stage = || catalog::manage(&admin, "stage", &[&doc, "観測所", file.to_str().unwrap()]);
    let read = |keyword: &str, cursor| {
        catalog::read(
            &public,
            Read::Search(Query {
                line,
                keyword: keyword.to_string(),
                limit: Some(1),
                cursor,
            }),
        )
    };
    let cite = || {
        Read::Get(Citation {
            line,
            document,
            version: 1,
            section: 2,
        })
    };
    fs::write(
        &file,
        "# 手順\n## 転送\n朝8時まで\n```\n# code\n```\n## 転送\n別の項目",
    )?;
    assert_eq!(stage()?["version"], 1);
    assert_eq!(stage()?["version"], 1);
    fs::write(&file, "改訂後の手順だけ")?;
    assert_eq!(read("転送", None)?["matches"], json!([]));
    assert_eq!(catalog::read(&public, cite())?["status"], "inaccessible");
    catalog::manage(&admin, "publish", &[&doc, "1"])?;
    let s = catalog::read(&public, cite())?;
    assert_eq!(s["source"]["heading"], "手順 / 転送");
    assert!(s["source"]["body"].as_str().unwrap().contains("# code"));
    assert!(!s.to_string().contains("private-name"));
    let page = read("転送", None)?;
    let cursor: Cursor = serde_json::from_value(page["cursor"].clone())?;
    assert_eq!(
        read("転送", Some(cursor.clone()))?["matches"][0]["section"],
        3
    );
    assert_eq!(read("朝8時", None)?["matches"][0]["section"], 2);
    assert_eq!(stage()?["version"], 2);
    assert_eq!(read("改訂後", None)?["matches"], json!([]));
    assert_eq!(stage()?["version"], 2);
    assert_eq!(
        catalog::read(
            &public,
            Read::Get(Citation {
                line,
                document,
                version: 2,
                section: 1
            })
        )?["status"],
        "inaccessible"
    );
    catalog::manage(&admin, "publish", &[&doc, "2"])?;
    assert_eq!(read("転送", Some(cursor))?["status"], "restart");
    assert_eq!(read("朝8時", None)?["matches"], json!([]));
    assert_eq!(catalog::read(&public, cite())?["status"], "stale");
    assert!(catalog::manage(&admin, "publish", &[&doc, "1"]).is_err());
    assert!(catalog::manage(&admin, "stop", &[&doc, "1"]).is_err());
    catalog::manage(&admin, "stop", &[&doc, "2"])?;
    assert_eq!(catalog::read(&public, cite())?["status"], "inaccessible");
    assert_eq!(read("改訂後", None)?["matches"], json!([]));
    assert_eq!(stage()?["version"], 3);
    catalog::manage(&admin, "publish", &[&doc, "3"])?;
    assert_eq!(stage()?["version"], 3);
    catalog::manage(&admin, "publish", &[&doc, "3"])?;
    Ok(())
}

#[tokio::test]
async fn only_the_selected_keyword_crosses_each_boundary() -> Result<()> {
    use axum::{Json, Router, routing::post};
    use std::os::unix::fs::PermissionsExt;
    let temp = tempdir()?;
    let dir = temp.path().canonicalize()?;
    workspace::initialize(&dir.join("tree"), "reader", None)?;
    let dir = dir.join("tree");
    let (tx, rx) = std::sync::mpsc::channel();
    let mut config = vec![];
    for forward in [true, false] {
        let id = Uuid::new_v4();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        config.push(json!({"name":"test","id":id,"token":Uuid::new_v4(),"url":format!("http://{}",listener.local_addr()?),"forward_query_by_default":forward}));
        let send = tx.clone();
        let router = Router::new().route(
            "/ley",
            post(move |Json(v): Json<Value>| {
                assert_eq!(v["protocol_version"], 1);
                send.send((id, v["request"].clone())).unwrap();
                async move {
                    Json(protocol::encode(
                        json!({"status":"ok","matches":[],"line":id}),
                    ))
                }
            }),
        );
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
    }
    let path = dir.join("ley-lines.json");
    fs::write(&path, serde_json::to_vec(&config)?)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    let a = &config[0]["id"];
    let b = &config[1]["id"];
    let run = async |v| client::search(&dir, serde_json::from_value(v).unwrap()).await;
    run(json!({"query":"私的","ley_lines":[]})).await?;
    assert!(rx.try_recv().is_err());
    run(json!({"query":"省略"})).await?;
    let (id, body) = rx.try_recv()?;
    assert_eq!(json!(id), *a);
    assert_eq!(body["keyword"], "省略");
    assert!(rx.try_recv().is_err());
    run(json!({"query":"私的","ley_lines":[{"id":b,"keyword":"納品"}]})).await?;
    let (id, body) = rx.try_recv()?;
    assert_eq!(json!(id), *b);
    assert_eq!(body["keyword"], "納品");
    assert!(!body.to_string().contains("私的"));
    assert!(rx.try_recv().is_err());
    run(json!({"query":"私的","ley_lines":[{"id":a,"keyword":"転送"},{"id":b,"keyword":"機材"}]}))
        .await?;
    for _ in 0..2 {
        let (id, body) = rx.try_recv()?;
        let (word, other, foreign) = if json!(id) == *a {
            ("転送", "機材", b)
        } else {
            ("機材", "転送", a)
        };
        assert_eq!(body["keyword"], word);
        for secret in ["私的", other, foreign.as_str().unwrap()] {
            assert!(!body.to_string().contains(secret));
        }
    }
    assert!(rx.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn incompatible_responses_are_isolated_and_never_retried() -> Result<()> {
    use axum::{Json, Router, routing::post};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let temp = tempdir()?;
    let dir = temp.path().canonicalize()?.join("tree");
    workspace::initialize(&dir, "reader", None)?;
    let mut config = Vec::new();
    let calls = Arc::new(AtomicUsize::new(0));
    for version in [Some(1), Some(2), None] {
        let id = Uuid::new_v4();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        config.push(json!({"name":"test","id":id,"token":Uuid::new_v4(),"url":format!("http://{}",listener.local_addr()?),"forward_query_by_default":true}));
        let counter = calls.clone();
        let router = Router::new().route(
            "/ley",
            post(move || {
                counter.fetch_add(1, Ordering::Relaxed);
                async move {
                    let mut body = json!({"result":{"line":id,"status":"ok","matches":[]}});
                    if let Some(version) = version {
                        body["protocol_version"] = json!(version);
                    }
                    if version != Some(1) {
                        body["result"]["extra"] = json!("must not escape");
                    }
                    Json(body)
                }
            }),
        );
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
    }
    let path = dir.join("ley-lines.json");
    fs::write(&path, serde_json::to_vec(&config)?)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    let result = client::search(&dir, serde_json::from_value(json!({"query":"試験"}))?).await?;
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    assert_eq!(result["partial"], true);
    assert_eq!(result["ley_results"][0]["status"], "ok");
    for i in [1, 2] {
        assert_eq!(
            result["ley_results"][i],
            json!({"id":config[i]["id"],"status":"incompatible"})
        );
    }
    assert!(!result.to_string().contains("must not escape"));
    Ok(())
}

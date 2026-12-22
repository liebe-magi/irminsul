use super::*;
use rmcp::{
    RoleClient, ServiceExt,
    model::{CallToolRequestParams, object},
    service::RunningService,
    transport::{
        StreamableHttpClientTransport, streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use uuid::Uuid;

type Client = RunningService<RoleClient, ()>;

fn agent(name: &str) -> Agent {
    Agent {
        name: name.to_owned(),
        token: Uuid::new_v4().to_string(),
    }
}

async fn start(agents: Vec<Agent>, enable_api: bool) -> String {
    let app = app(
        Connection::open_in_memory().unwrap(),
        agents,
        enable_api,
        &[],
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    url
}

async fn connect(url: &str, token: String) -> Result<Client, SetupError> {
    let config = StreamableHttpClientTransportConfig::with_uri(url.to_owned()).auth_header(token);
    Ok(
        ().serve(StreamableHttpClientTransport::from_config(config))
            .await?,
    )
}

async fn call(client: &Client, tool: &'static str, args: Value) -> Value {
    let result = client
        .call_tool(CallToolRequestParams::new(tool).with_arguments(object(args)))
        .await
        .unwrap();
    let value = result.structured_content.unwrap();
    assert_eq!(result.is_error, Some(value.get("error").is_some()));
    value
}

const APRIL: &str = "2025-04-01T10:00:00+09:00";
const MAY: &str = "2025-05-01T10:00:00+09:00";
const JUNE: &str = "2025-06-01T10:00:00+09:00";

fn fact(text: &str, reference: &str) -> Value {
    json!({"text":text,"experienced_by":"owner",
        "source":{"kind":"statement","reported_by":"owner","reference":reference}})
}

fn record(text: &str) -> Value {
    json!({"request_id":Uuid::new_v4(),"topic":"camera-a","aliases":["前のカメラ"],
        "fact":fact(text,"会話A#1"),"valid_from":APRIL})
}

fn correction(id: &Value) -> Value {
    json!({"request_id":Uuid::new_v4(),"id":id,"version":1,"reason":"色の言い間違い",
        "revision":{"correct":{"replacement":fact("銀色のカメラ","会話B#1")}}})
}

#[tokio::test]
async fn two_mcp_clients_share_the_camera_timeline() {
    let a = agent("a");
    let b = agent("b");
    let tokens = (a.token.clone(), b.token.clone());
    let url = start(vec![a, b], true).await;
    let a = connect(&url, tokens.0).await.unwrap();
    let b = connect(&url, tokens.1.clone()).await.unwrap();
    assert_eq!(a.list_all_tools().await.unwrap().len(), 5);
    let purchase = record("ＡＢＣ-123を購入");
    let saved = call(&a, "memory_record", purchase.clone()).await;
    assert_eq!(saved["version"], 1);
    assert_eq!(call(&a, "memory_record", purchase).await, saved);
    let owner = call(&b, "memory_record", record("所有中")).await;
    let color = call(&a, "memory_record", record("白いカメラ")).await;
    let original = call(&b, "memory_get", json!({"key":"前のカメラ"})).await;
    assert_eq!(original["records"].as_array().unwrap().len(), 3);
    assert_eq!(original["records"][0]["recorded_by"], "a");
    assert_eq!(original["records"][1]["recorded_by"], "b");
    assert_eq!(
        original["records"][0]["fact"]["source"]["reference"],
        "会話A#1"
    );
    assert_eq!(original["records"][2]["fact"]["text"], "白いカメラ");

    let edit = correction(&color["id"]);
    let corrected = call(&b, "memory_correct", edit.clone()).await;
    assert_eq!(corrected["old"]["status"], "withdrawn");
    assert_eq!(call(&b, "memory_correct", edit).await, corrected);
    assert_eq!(
        call(&a, "memory_correct", correction(&color["id"])).await["error"],
        "version_conflict"
    );
    for query in ["白い", "白いカメラ", "売却理由"] {
        assert_eq!(
            call(&b, "memory_search", json!({"query":query})).await["records"],
            json!([])
        );
    }
    for query in ["銀色", "カメラ", "abc-123"] {
        let result = call(&b, "memory_search", json!({"query":query,"at":APRIL})).await;
        assert!(!result["records"].as_array().unwrap().is_empty());
    }
    let id = &color["id"];
    assert_eq!(
        call(&b, "memory_get", json!({"key":id,"at":APRIL})).await["records"],
        json!([])
    );
    let history = call(&a, "memory_get", json!({"key":id,"history":true})).await;
    let withdrawn = call(&b, "memory_search", json!({"query":"白い","history":true})).await;
    assert_eq!(withdrawn["records"], json!([history["records"][0]]));
    assert_eq!(history["records"][0]["status"], "withdrawn");
    assert_eq!(history["records"][0]["recorded_by"], "a");
    assert_eq!(history["records"][0]["revisions"][0]["by"], "b");
    assert_eq!(
        history["records"][0]["revisions"][0]["reason"],
        "色の言い間違い"
    );
    assert_eq!(history["records"][1]["fact"]["text"], "銀色のカメラ");
    assert_eq!(history["records"][1]["recorded_by"], "b");

    let sold = call(&a,"memory_correct",json!({"request_id":Uuid::new_v4(),"id":owner["id"],
        "version":1,"reason":"本人申告","revision":{"change":{"at":JUNE,"replacement":fact("売却済み","会話C#1")}}})).await;
    assert_eq!(sold["old"]["status"], "ended");
    for (at, count) in [(MAY, 1), (JUNE, 0)] {
        let result = call(&b, "memory_search", json!({"query":"所有","at":at})).await;
        assert_eq!(result["records"].as_array().unwrap().len(), count);
    }
    let current = call(&b, "memory_get", json!({"key":"camera-a"})).await;
    assert_eq!(current["records"].as_array().unwrap().len(), 3);
    assert_eq!(current["records"][0]["id"], saved["id"]);
    assert_eq!(current["records"][2]["fact"]["text"], "売却済み");
    assert!(!current.to_string().contains("売却理由"));
    let api_url = format!("{}{}", url.strip_suffix("/mcp").unwrap(), api::PATH);
    let api_result: Value = reqwest::Client::new()
        .post(api_url)
        .bearer_auth(tokens.1)
        .json(&json!({"operation":"get","arguments":{"key":"camera-a"}}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(api_result, current);
}

#[tokio::test]
async fn http_requires_a_registered_token() {
    let a = agent("a");
    let token = a.token.clone();
    let url = start(vec![a], false).await;
    assert!(
        ().serve(StreamableHttpClientTransport::from_uri(url.clone()))
            .await
            .is_err()
    );
    assert!(connect(&url, Uuid::new_v4().to_string()).await.is_err());
    connect(&url, token).await.unwrap();
}

#[tokio::test]
async fn mcp_accepts_only_the_configured_proxy_host_and_keeps_origin_validation() {
    let a = agent("a");
    let token = a.token.clone();
    let hostname = "memory.example.net:18443";
    let router = app(
        Connection::open_in_memory().unwrap(),
        vec![a],
        false,
        &[parse_mcp_host(hostname).unwrap()],
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let initialize = |host| {
        client
            .post(&url)
            .bearer_auth(&token)
            .header("Host", host)
            .header("Accept", "application/json, text/event-stream")
            .json(
                &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                    "protocolVersion":"2025-06-18","capabilities":{},
                    "clientInfo":{"name":"test","version":"1"}
                }}),
            )
    };
    for host in [hostname, "127.0.0.1"] {
        assert_eq!(initialize(host).send().await.unwrap().status(), 200);
    }
    for host in [
        "example.net:18443",
        "memory.example.net",
        "memory.example.net:443",
    ] {
        assert_eq!(initialize(host).send().await.unwrap().status(), 403);
    }
    assert_eq!(
        initialize(hostname)
            .header("Origin", "https://memory.example.net:18443")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    for invalid in [
        "*",
        "https://memory.example.net",
        "user@memory.example.net",
        "example.net:70000",
    ] {
        assert!(parse_mcp_host(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn legacy_permissions_cannot_silently_expand_access() {
    let config = json!([{"name":"a","token":Uuid::new_v4(),"permissions":["read"]}]);
    assert!(serde_json::from_value::<Vec<Agent>>(config).is_err());
    assert!(
        serde_json::from_value::<LocalAgent>(json!({"name":"a","permissions":["read"]})).is_err()
    );
}

#[tokio::test]
async fn concurrent_corrections_only_commit_once() {
    let a = agent("a");
    let b = agent("b");
    let tokens = (a.token.clone(), b.token.clone());
    let url = start(vec![a, b], false).await;
    let a = connect(&url, tokens.0).await.unwrap();
    let b = connect(&url, tokens.1).await.unwrap();
    let original = call(&a, "memory_record", record("白いカメラ")).await;
    let id = &original["id"];
    let (left, right) = tokio::join!(
        call(&a, "memory_correct", correction(id)),
        call(&b, "memory_correct", correction(id))
    );
    let (winner, loser) = if left.get("error").is_some() {
        (right, left)
    } else {
        (left, right)
    };
    assert_eq!(winner["new"]["version"], 1);
    assert_eq!(loser["error"], "version_conflict");
    let records = call(&b, "memory_search", json!({"query":"銀色"})).await;
    assert_eq!(records["records"].as_array().unwrap().len(), 1);
}

fn save(db: &mut Connection, input: Value) -> Result<Value, store::Error> {
    store::record(db, "a", serde_json::from_value(input).unwrap())
}

fn get(db: &Connection, input: Value) -> Value {
    store::lookup(db, Lookup::Get(serde_json::from_value(input).unwrap())).unwrap()["records"]
        .take()
}

#[test]
fn restart_preserves_receipts_and_checks_payload() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.sqlite3");
    let payload = record("購入");
    let mut db = Connection::open(&path).unwrap();
    store::migrate(&mut db).unwrap();
    let response = save(&mut db, payload.clone()).unwrap();
    drop(db);
    let mut db = Connection::open(&path).unwrap();
    store::migrate(&mut db).unwrap();
    assert_eq!(save(&mut db, payload.clone()).unwrap(), response);
    let mut different = payload;
    different["fact"]["text"] = json!("売却");
    assert!(matches!(
        save(&mut db, different),
        Err(store::Error::Reused)
    ));
    assert_eq!(
        get(&db, json!({"key":"camera-a"}))
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn failed_replacement_rolls_back_and_retraction_keeps_history() {
    let mut db = Connection::open_in_memory().unwrap();
    store::migrate(&mut db).unwrap();
    let id = save(&mut db, record("白いカメラ")).unwrap()["id"].take();
    let mut edit = correction(&id);
    edit["revision"]["correct"]["replacement"]["text"] = json!(" ");
    assert!(matches!(
        store::correct(&mut db, "a", serde_json::from_value(edit).unwrap()),
        Err(store::Error::Invalid)
    ));
    assert_eq!(get(&db, json!({"key":id}))[0]["version"], 1);
    let input = json!({"request_id":Uuid::new_v4(),"id":id,"version":1,"reason":"別個体",
        "revision":{"retract":{"source":{"kind":"observation","reference":"実測#1"}}}});
    store::correct(&mut db, "a", serde_json::from_value(input).unwrap()).unwrap();
    assert_eq!(get(&db, json!({"key":id,"at":MAY})), json!([]));
    assert_eq!(
        get(&db, json!({"key":id,"history":true}))[0]["status"],
        "withdrawn"
    );

    // 撤回済み記録への最新 version での再 retract / correct は already_withdrawn、古い version は version_conflict を返す。
    let duplicate_retract = json!({"request_id":Uuid::new_v4(),"id":id,"version":2,"reason":"再撤回",
        "revision":{"retract":{"source":{"kind":"observation","reference":"実測#1b"}}}});
    assert!(matches!(
        store::correct(
            &mut db,
            "a",
            serde_json::from_value(duplicate_retract).unwrap()
        ),
        Err(store::Error::AlreadyWithdrawn)
    ));
    let mut edit_withdrawn = correction(&id);
    edit_withdrawn["version"] = json!(2);
    assert!(matches!(
        store::correct(
            &mut db,
            "a",
            serde_json::from_value(edit_withdrawn).unwrap()
        ),
        Err(store::Error::AlreadyWithdrawn)
    ));
    assert!(matches!(
        store::correct(
            &mut db,
            "a",
            serde_json::from_value(correction(&id)).unwrap()
        ),
        Err(store::Error::Conflict)
    ));

    // 誤撤回の復帰は同じ ID・履歴系列のまま版を進めて有効化する。
    let restore = json!({"request_id":Uuid::new_v4(),"id":id,"version":2,"reason":"同個体と再確認",
        "revision":{"restore":{"source":{"kind":"observation","reference":"実測#2"}}}});
    let restored = store::correct(
        &mut db,
        "b",
        serde_json::from_value(restore.clone()).unwrap(),
    )
    .unwrap();
    assert_eq!(restored["old"]["version"], 3);
    assert_eq!(restored["old"]["status"], "current");
    assert!(restored["new"].is_null());
    assert_eq!(
        store::correct(&mut db, "b", serde_json::from_value(restore).unwrap()).unwrap(),
        restored
    );
    assert_eq!(get(&db, json!({"key":id,"at":MAY}))[0]["version"], 3);
    let history = get(&db, json!({"key":id,"history":true}));
    assert_eq!(history.as_array().unwrap().len(), 1);
    assert_eq!(history[0]["revisions"].as_array().unwrap().len(), 2);
    assert_eq!(history[0]["revisions"][0]["kind"], "retract");
    assert_eq!(history[0]["revisions"][1]["kind"], "restore");

    // 現行記録への restore は not_withdrawn、correct で後続記録ができた旧記録への restore は has_successor で区別する。
    let invalid_restore = json!({"request_id":Uuid::new_v4(),"id":id,"version":3,"reason":"重複復帰",
        "revision":{"restore":{"source":{"kind":"observation","reference":"実測#3"}}}});
    assert!(matches!(
        store::correct(
            &mut db,
            "b",
            serde_json::from_value(invalid_restore).unwrap()
        ),
        Err(store::Error::NotWithdrawn)
    ));
    let mut replace = correction(&id);
    replace["version"] = json!(3);
    store::correct(&mut db, "a", serde_json::from_value(replace).unwrap()).unwrap();
    let restore_replaced = json!({"request_id":Uuid::new_v4(),"id":id,"version":4,"reason":"置換済み復帰不可",
        "revision":{"restore":{"source":{"kind":"observation","reference":"実測#4"}}}});
    assert!(matches!(
        store::correct(
            &mut db,
            "a",
            serde_json::from_value(restore_replaced).unwrap()
        ),
        Err(store::Error::HasSuccessor)
    ));

    // 期間終了済み（valid_until あり）の記録を Change -> 後続の単独 forget -> 誤撤回 -> restore すると
    // valid_until を保ったまま ended で復帰し、過去の at 照会と履歴に復活する（通常 get/search には出ない）。
    let owned = save(&mut db, record("所有中")).unwrap();
    let changed = store::correct(
        &mut db,
        "a",
        serde_json::from_value(json!({
            "request_id": Uuid::new_v4(), "id": owned["id"], "version": 1, "reason": "売却",
            "revision": {"change": {"at": JUNE, "replacement": fact("売却済み", "会話C")}}
        }))
        .unwrap(),
    )
    .unwrap();
    store::forget(
        &mut db,
        "local",
        changed["new"]["id"].as_str().unwrap().parse().unwrap(),
        false,
        false,
        Some("後続のみ忘却"),
    )
    .unwrap();
    store::correct(
        &mut db,
        "a",
        serde_json::from_value(json!({
            "request_id": Uuid::new_v4(), "id": owned["id"], "version": 2, "reason": "誤撤回",
            "revision": {"retract": {"source": {"kind": "statement", "reference": "会話D"}}}
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(get(&db, json!({"key": owned["id"], "at": MAY})), json!([]));
    let restored_ended = store::correct(
        &mut db,
        "a",
        serde_json::from_value(json!({
            "request_id": Uuid::new_v4(), "id": owned["id"], "version": 3, "reason": "誤撤回取消",
            "revision": {"restore": {"source": {"kind": "statement", "reference": "会話E"}}}
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(restored_ended["old"]["status"], "ended");
    assert_eq!(
        restored_ended["old"]["valid_until"],
        changed["old"]["valid_until"]
    );
    assert_eq!(
        restored_ended["old"]["valid_until"],
        "2025-06-01T01:00:00.000000000Z"
    );
    assert_eq!(get(&db, json!({"key": owned["id"]})), json!([]));
    let search_default = store::lookup(
        &db,
        Lookup::Search(serde_json::from_value(json!({"query": "所有中"})).unwrap()),
    )
    .unwrap();
    assert_eq!(search_default["records"], json!([]));
    assert_eq!(
        get(&db, json!({"key": owned["id"], "at": MAY}))[0]["status"],
        "current"
    );
    assert_eq!(
        get(&db, json!({"key": owned["id"], "history": true}))[0]["status"],
        "ended"
    );
}

#[test]
fn restore_rules_cover_independent_records_chains_and_forgotten_claims() {
    let mut db = Connection::open_in_memory().unwrap();
    store::migrate(&mut db).unwrap();

    // (a) 独立して記録した同一トピック・本文の別記録は restore を阻害せず、復帰後は2件共存する。
    let a1 = save(&mut db, record("独立重複テスト")).unwrap();
    store::correct(
        &mut db,
        "a",
        serde_json::from_value(json!({
            "request_id": Uuid::new_v4(), "id": a1["id"], "version": 1, "reason": "誤撤回",
            "revision": {"retract": {"source": {"kind": "statement", "reference": "r1"}}}
        }))
        .unwrap(),
    )
    .unwrap();
    let mut a2_req = record("独立重複テスト");
    a2_req["fact"]["source"]["reference"] = json!("別会話#1");
    let _a2 = save(&mut db, a2_req).unwrap();
    let restored = store::correct(
        &mut db,
        "a",
        serde_json::from_value(json!({
            "request_id": Uuid::new_v4(), "id": a1["id"], "version": 2, "reason": "復帰",
            "revision": {"restore": {"source": {"kind": "statement", "reference": "r2"}}}
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(restored["old"]["status"], "current");
    let active = store::lookup(
        &db,
        Lookup::Search(serde_json::from_value(json!({"query": "独立重複テスト"})).unwrap()),
    )
    .unwrap();
    assert_eq!(active["records"].as_array().unwrap().len(), 2);

    // (b) 撤回済みの後続記録が存在する場合でも、親の restore は has_successor で拒否される。
    let mut p_req = record("親記録");
    p_req["topic"] = json!("chain-b");
    p_req["aliases"] = json!([]);
    let parent = save(&mut db, p_req).unwrap();
    let child_res = store::correct(
        &mut db,
        "a",
        serde_json::from_value(json!({
            "request_id": Uuid::new_v4(), "id": parent["id"], "version": 1, "reason": "訂正",
            "revision": {"correct": {"replacement": fact("子記録", "c1")}}
        }))
        .unwrap(),
    )
    .unwrap();
    store::correct(
        &mut db,
        "a",
        serde_json::from_value(json!({
            "request_id": Uuid::new_v4(), "id": child_res["new"]["id"], "version": 1, "reason": "子も撤回",
            "revision": {"retract": {"source": {"kind": "statement", "reference": "c2"}}}
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(matches!(
        store::correct(
            &mut db,
            "a",
            serde_json::from_value(json!({
                "request_id": Uuid::new_v4(), "id": parent["id"], "version": 2, "reason": "親復帰試行",
                "revision": {"restore": {"source": {"kind": "statement", "reference": "c3"}}}
            }))
            .unwrap(),
        ),
        Err(store::Error::HasSuccessor)
    ));
    // 撤回済みの後続記録を単独 forget すれば、親を restore して復帰できる（(b) の回復経路）。
    store::forget(
        &mut db,
        "local",
        child_res["new"]["id"].as_str().unwrap().parse().unwrap(),
        false,
        false,
        Some("撤回済み後続を忘却"),
    )
    .unwrap();
    let restored_parent = store::correct(
        &mut db,
        "a",
        serde_json::from_value(json!({
            "request_id": Uuid::new_v4(), "id": parent["id"], "version": 2, "reason": "後続忘却後の親復帰",
            "revision": {"restore": {"source": {"kind": "statement", "reference": "c4"}}}
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(restored_parent["old"]["status"], "current");

    // (c) 3連チェーン A -> B -> C で中間 B を単独 forget すると C.previous_id = A に付け替わるため
    // A の restore は依然 has_successor。さらに末尾 C を単独 forget すれば A を restore できる。
    let mut a_req = record("チェーンA");
    a_req["topic"] = json!("chain-c");
    a_req["aliases"] = json!([]);
    let rec_a = save(&mut db, a_req).unwrap();
    let rec_b = store::correct(
        &mut db,
        "a",
        serde_json::from_value(json!({
            "request_id": Uuid::new_v4(), "id": rec_a["id"], "version": 1, "reason": "A->B",
            "revision": {"correct": {"replacement": fact("チェーンB", "ch1")}}
        }))
        .unwrap(),
    )
    .unwrap()["new"]
        .take();
    let rec_c = store::correct(
        &mut db,
        "a",
        serde_json::from_value(json!({
            "request_id": Uuid::new_v4(), "id": rec_b["id"], "version": 1, "reason": "B->C",
            "revision": {"correct": {"replacement": fact("チェーンC", "ch2")}}
        }))
        .unwrap(),
    )
    .unwrap()["new"]
        .take();
    store::forget(
        &mut db,
        "local",
        rec_b["id"].as_str().unwrap().parse().unwrap(),
        false,
        false,
        Some("中間Bを忘却"),
    )
    .unwrap();
    assert!(matches!(
        store::correct(
            &mut db,
            "a",
            serde_json::from_value(json!({
                "request_id": Uuid::new_v4(), "id": rec_a["id"], "version": 2, "reason": "中間忘却後のA復帰",
                "revision": {"restore": {"source": {"kind": "statement", "reference": "ch3"}}}
            }))
            .unwrap(),
        ),
        Err(store::Error::HasSuccessor)
    ));
    store::forget(
        &mut db,
        "local",
        rec_c["id"].as_str().unwrap().parse().unwrap(),
        false,
        false,
        Some("末尾Cも忘却"),
    )
    .unwrap();
    let restored_a = store::correct(
        &mut db,
        "a",
        serde_json::from_value(json!({
            "request_id": Uuid::new_v4(), "id": rec_a["id"], "version": 2, "reason": "末尾忘却後のA復帰",
            "revision": {"restore": {"source": {"kind": "statement", "reference": "ch4"}}}
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(restored_a["old"]["status"], "current");

    // (d) 同じ主張（topic/text/valid_from 一致）を持つ後続を単独 forget した後は、前任の restore も forgotten_claim で阻止する。
    let mut f_req = record("忘却すべき主張");
    f_req["topic"] = json!("chain-f");
    f_req["aliases"] = json!([]);
    let rec_x = save(&mut db, f_req).unwrap();
    let rec_y = store::correct(
        &mut db,
        "a",
        serde_json::from_value(json!({
            "request_id": Uuid::new_v4(), "id": rec_x["id"], "version": 1, "reason": "出典差替",
            "revision": {"correct": {"replacement": fact("忘却すべき主張", "別出典#2")}}
        }))
        .unwrap(),
    )
    .unwrap()["new"]
        .take();
    store::forget(
        &mut db,
        "local",
        rec_y["id"].as_str().unwrap().parse().unwrap(),
        false,
        false,
        Some("主張を忘却"),
    )
    .unwrap();
    assert!(matches!(
        store::correct(
            &mut db,
            "a",
            serde_json::from_value(json!({
                "request_id": Uuid::new_v4(), "id": rec_x["id"], "version": 2, "reason": "前任からの復活試行",
                "revision": {"restore": {"source": {"kind": "statement", "reference": "ch5"}}}
            }))
            .unwrap(),
        ),
        Err(store::Error::Forgotten)
    ));
}

#[test]
fn ambiguous_aliases_and_unknown_start_are_not_guessed() {
    let mut db = Connection::open_in_memory().unwrap();
    store::migrate(&mut db).unwrap();
    save(&mut db, record("購入")).unwrap();
    let mut other = record("購入");
    other["topic"] = json!("camera-b");
    other["valid_from"] = Value::Null;
    let saved_other = save(&mut db, other).unwrap();
    assert_eq!(saved_other["ambiguous_aliases"], json!(["前のカメラ"]));
    let both = get(&db, json!({"key":"前のカメラ"}));
    assert_eq!(both.as_array().unwrap().len(), 2);
    assert_eq!(both[1]["valid_from"], Value::Null);
    let past = get(&db, json!({"key":"前のカメラ","at":MAY}));
    assert_eq!(past.as_array().unwrap().len(), 1);
    assert_eq!(past[0]["topic"], "camera-a");
}

#[tokio::test]
async fn http_verifies_the_embedded_skill_and_rejects_unknown_uris() {
    use rmcp::model::{
        GetSkillRequestParams, ReadResourceRequestParams, ResourceContents, SkillResources,
    };

    let reader = agent("reader");
    let token = reader.token.clone();
    let url = start(vec![reader], false).await;
    let client = connect(&url, token).await.unwrap();
    let skills = client.list_all_skills().await.unwrap();
    assert_eq!(skills.len(), 1);
    let skill = &skills[0];
    skill.validate().unwrap();
    let fetched = client
        .get_skill(GetSkillRequestParams::new(&skill.uri))
        .await
        .unwrap();
    assert_eq!(fetched.skill, *skill);
    let SkillResources::Files(files) = &skill.resources else {
        panic!("expected a static manifest")
    };
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].uri, skill.uri);
    let result = client
        .read_resource(ReadResourceRequestParams::new(&skill.uri))
        .await
        .unwrap();
    let ResourceContents::TextResourceContents { text, .. } = &result.contents[0] else {
        panic!("expected Markdown")
    };
    assert_eq!(text, include_str!("../.agents/skills/irminsul/SKILL.md"));
    files[0].verify(text.as_bytes()).unwrap();

    for uri in ["skill://irminsul/../stdio.json", "file:///irminsul.sqlite3"] {
        assert!(
            client
                .read_resource(ReadResourceRequestParams::new(uri))
                .await
                .is_err()
        );
        assert!(
            client
                .get_skill(GetSkillRequestParams::new(uri))
                .await
                .is_err()
        );
    }
}

#[test]
fn a_correction_invalidates_all_dependent_pages_and_blocks_a_stale_republish() {
    use irminsul::wiki;
    let mut db = Connection::open_in_memory().unwrap();
    store::migrate(&mut db).unwrap();
    let first = save(&mut db, record("白いカメラ")).unwrap();
    let mut other = record("旅行に持参");
    other["topic"] = json!("trip");
    let second = save(&mut db, other).unwrap();
    let page = json!({"topic":"trip","markdown":"# 旅の装備\n白い機材",
        "sources":[{"id":first["id"],"version":1},{"id":second["id"],"version":1}]});
    let publish = |db: &mut Connection| {
        wiki::publish(db, "local", serde_json::from_value(page.clone()).unwrap())
    };
    publish(&mut db).unwrap();
    store::correct(
        &mut db,
        "a",
        serde_json::from_value(correction(&first["id"])).unwrap(),
    )
    .unwrap();
    assert!(matches!(publish(&mut db), Err(store::Error::Conflict)));
    let index = wiki::index(&db).unwrap();
    assert_eq!(index["pages"][1]["state"], "stale");
    assert!(index["pages"][1]["title"].is_null());
    let result = store::lookup(
        &db,
        Lookup::Get(serde_json::from_value(json!({"key":"trip"})).unwrap()),
    )
    .unwrap();
    assert_eq!(result["wiki"][0]["invalidated"][0]["current_version"], 2);
    assert!(!result.to_string().contains("白い"));
}

#[test]
fn parse_listen_accepts_loopback_and_rejects_non_loopback() {
    assert!(parse_listen("127.0.0.1:8765").is_ok());
    assert!(parse_listen("127.0.0.1:0").is_ok());
    assert!(parse_listen("[::1]:9765").is_ok());
    assert!(parse_listen("0.0.0.0:8765").is_err());
    assert!(parse_listen("not-an-addr").is_err());
}

#[tokio::test]
async fn poisoned_mutex_returns_storage_error_without_panicking() {
    let db = prepare(Connection::open_in_memory().unwrap()).unwrap();
    let poisoned = db.clone();
    let _ = std::thread::spawn(move || {
        let _guard = poisoned.lock().unwrap();
        panic!("intentional poison");
    })
    .join();
    let server = Akasha::new(db, "a".to_owned());
    let result = server.execute(|_, _| Ok(json!({"ok": true}))).await;
    assert_eq!(result.is_error, Some(true));
    assert_eq!(
        result.structured_content,
        Some(json!({"error":"storage_error"}))
    );
}

#[test]
fn future_occurred_at_is_scheduled_and_interval_takes_precedence_over_occurred_at() {
    let mut db = Connection::open_in_memory().unwrap();
    store::migrate(&mut db).unwrap();

    // 未来の occurred_at は occurred ではなく scheduled になり、通常照会でも scheduled で返る。
    let mut future = record("点検予定");
    future["valid_from"] = Value::Null;
    future["fact"]["occurred_at"] = json!("2099-05-03T12:00:00+09:00");
    let saved_future = save(&mut db, future).unwrap();
    assert_eq!(saved_future["status"], "scheduled");
    assert_eq!(saved_future["temporal_kind"], "occurrence");
    let fetched_future = get(&db, json!({"key": saved_future["id"]}));
    assert_eq!(fetched_future[0]["status"], "scheduled");
    assert_eq!(fetched_future[0]["temporal_kind"], "occurrence");
    let searched_future = store::lookup(
        &db,
        Lookup::Search(serde_json::from_value(json!({"query": "点検予定"})).unwrap()),
    )
    .unwrap();
    assert_eq!(searched_future["records"][0]["status"], "scheduled");
    assert_eq!(searched_future["records"][0]["temporal_kind"], "occurrence");

    // valid_from と occurred_at の両方がある場合は通常照会・at 照会ともに interval が優先される。
    let mut both = record("購入時から所有");
    both["fact"]["occurred_at"] = json!(APRIL);
    let saved_both = save(&mut db, both).unwrap();
    assert_eq!(saved_both["status"], "current");
    assert_eq!(saved_both["temporal_kind"], "interval");
    let at_both = get(&db, json!({"key": saved_both["id"], "at": APRIL}));
    assert_eq!(at_both[0]["time_match"], "interval");
    assert_eq!(at_both[0]["temporal_kind"], "interval");

    // correct の old にも temporal_kind が返る。
    let edited = store::correct(
        &mut db,
        "a",
        serde_json::from_value(correction(&saved_both["id"])).unwrap(),
    )
    .unwrap();
    assert_eq!(edited["old"]["temporal_kind"], "interval");
}

#[test]
fn restore_keeps_wiki_stale_until_republished_and_unreflected_has_temporal_kind() {
    use irminsul::wiki;
    let mut db = Connection::open_in_memory().unwrap();
    store::migrate(&mut db).unwrap();

    let state_rec = save(&mut db, record("所有中")).unwrap();
    let page = json!({
        "topic": "camera-a",
        "markdown": "# カメラ\n所有中",
        "sources": [{"id": state_rec["id"], "version": 1}]
    });
    wiki::publish(&mut db, "local", serde_json::from_value(page).unwrap()).unwrap();

    // 未反映の単発観測を追加すると wiki.unreflected にも temporal_kind / status が付く。
    let mut obs = record("北棟で確認");
    obs["valid_from"] = Value::Null;
    obs["fact"]["occurred_at"] = json!("2025-05-03T12:00:00+09:00");
    let obs_saved = save(&mut db, obs).unwrap();
    let partial = store::lookup(
        &db,
        Lookup::Get(serde_json::from_value(json!({"key":"camera-a"})).unwrap()),
    )
    .unwrap();
    assert_eq!(partial["wiki"][0]["state"], "partial");
    assert_eq!(partial["wiki"][0]["unreflected"][0]["id"], obs_saved["id"]);
    assert_eq!(
        partial["wiki"][0]["unreflected"][0]["temporal_kind"],
        "occurrence"
    );
    assert_eq!(partial["wiki"][0]["unreflected"][0]["status"], "occurred");

    // 撤回 → restore で version が 1 → 3 に進むため、Wiki は stale のまま維持される。
    store::correct(
        &mut db,
        "a",
        serde_json::from_value(json!({
            "request_id": Uuid::new_v4(), "id": state_rec["id"], "version": 1,
            "reason": "誤撤回",
            "revision": {"retract": {"source": {"kind": "statement", "reference": "会話1"}}}
        }))
        .unwrap(),
    )
    .unwrap();
    let restored = store::correct(
        &mut db,
        "a",
        serde_json::from_value(json!({
            "request_id": Uuid::new_v4(), "id": state_rec["id"], "version": 2,
            "reason": "誤撤回の復帰",
            "revision": {"restore": {"source": {"kind": "statement", "reference": "会話2"}}}
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(restored["old"]["version"], 3);
    assert_eq!(restored["old"]["temporal_kind"], "interval");
    let after = store::lookup(
        &db,
        Lookup::Get(serde_json::from_value(json!({"key":"camera-a"})).unwrap()),
    )
    .unwrap();
    assert_eq!(after["wiki"][0]["state"], "stale");
    assert_eq!(after["wiki"][0]["invalidated"][0]["current_version"], 3);
    assert_eq!(after["wiki"][0]["invalidated"][0]["withdrawn"], false);
}

#[tokio::test]
async fn http_server_enables_wal_on_file_database() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("irminsul.sqlite3");
    let a = agent("a");
    let _router = app(Connection::open(&db_path).unwrap(), vec![a], false, &[]).unwrap();
    let check = Connection::open(&db_path).unwrap();
    let mode: String = check
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode.to_ascii_lowercase(), "wal");
}

#[tokio::test]
async fn http_server_refuses_older_schema_without_enabling_wal_and_repairs_missing_forget_meta() {
    let dir = tempfile::tempdir().unwrap();
    let old_path = dir.path().join("old.sqlite3");
    let db = Connection::open(&old_path).unwrap();
    db.execute_batch(include_str!("schema.sql")).unwrap();
    drop(db);
    assert!(
        app(
            Connection::open(&old_path).unwrap(),
            vec![agent("a")],
            false,
            &[]
        )
        .is_err()
    );
    let check = Connection::open(&old_path).unwrap();
    let mode: String = check
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode.to_ascii_lowercase(), "delete");
    assert!(!dir.path().join("old.sqlite3-wal").exists());

    // 中間コミット相当の forget_meta 欠損 v5 DB でも prepare が冪等に修復して動作する。
    let legacy_v5 = dir.path().join("v5.sqlite3");
    let mut db = Connection::open(&legacy_v5).unwrap();
    store::migrate(&mut db).unwrap();
    db.execute_batch("DROP TABLE forget_meta;").unwrap();
    drop(db);
    let repaired = prepare(Connection::open(&legacy_v5).unwrap()).unwrap();
    let mut guard = repaired.lock().unwrap();
    let saved = save(&mut guard, record("修復テスト")).unwrap();
    let forgotten = store::forget(
        &mut guard,
        "local",
        saved["id"].as_str().unwrap().parse().unwrap(),
        false,
        false,
        Some("検証"),
    )
    .unwrap();
    assert_eq!(forgotten["forgotten_ids"].as_array().unwrap().len(), 1);
}

#[test]
fn missing_claim_salt_fails_closed_and_migrate_preserves_existing_salt() {
    use irminsul::wiki;

    let mut db = Connection::open_in_memory().unwrap();
    store::migrate(&mut db).unwrap();
    let rec = save(&mut db, record("ソルト検証記録")).unwrap();
    store::forget(
        &mut db,
        "local",
        rec["id"].as_str().unwrap().parse().unwrap(),
        false,
        false,
        Some("ソルト生成"),
    )
    .unwrap();

    // 再 migrate でも既存 claim_salt が上書きされないこと。
    let salt_before: Vec<u8> = db
        .query_row(
            "SELECT value FROM forget_meta WHERE key='claim_salt'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    store::migrate(&mut db).unwrap();
    let salt_after: Vec<u8> = db
        .query_row(
            "SELECT value FROM forget_meta WHERE key='claim_salt'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(salt_before, salt_after);

    // 生存中の別記録を用意してから forget_meta を欠落させる（forgotten_claims に履歴がある状態）。
    let alive = save(&mut db, record("生存記録")).unwrap();
    db.execute_batch("DROP TABLE forget_meta;").unwrap();

    // record / correct / wiki::publish はいずれも missing_claim_salt で fail-closed する。
    assert!(matches!(
        save(&mut db, record("新規試行")),
        Err(store::Error::MissingSalt)
    ));
    let mut edit = correction(&alive["id"]);
    edit["revision"]["correct"]["replacement"]["text"] = json!("書き換え試行");
    assert!(matches!(
        store::correct(&mut db, "a", serde_json::from_value(edit).unwrap()),
        Err(store::Error::MissingSalt)
    ));
    let page = json!({
        "topic": "camera-a",
        "markdown": "# ページ\n内容",
        "sources": [{"id": alive["id"], "version": 1}]
    });
    assert!(matches!(
        wiki::publish(&mut db, "local", serde_json::from_value(page).unwrap()),
        Err(store::Error::MissingSalt)
    ));

    // forget も新規ソルトを無言発行せず missing_claim_salt で fail-closed する（forget_meta 欠損・行欠損とも）。
    let alive_id = alive["id"].as_str().unwrap().parse().unwrap();
    assert!(matches!(
        store::forget(&mut db, "local", alive_id, false, false, Some("忘却試行")),
        Err(store::Error::MissingSalt)
    ));
    store::ensure_forget_meta(&db).unwrap();
    assert!(matches!(
        store::forget(&mut db, "local", alive_id, false, false, Some("忘却試行2")),
        Err(store::Error::MissingSalt)
    ));
    let meta_rows: i64 = db
        .query_row("SELECT count(*) FROM forget_meta", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        meta_rows, 0,
        "failed forget must not issue a new claim_salt"
    );
}

#[test]
fn get_many_enforces_key_bounds_deduplicates_successors_and_caps_follow_hops() {
    let mut db = Connection::open_in_memory().unwrap();
    store::migrate(&mut db).unwrap();

    for bad in [
        vec![],
        vec![" \t ".to_owned()],
        (0..17).map(|i| format!("k-{i}")).collect::<Vec<_>>(),
    ] {
        assert!(matches!(
            store::get_many(&db, GetMany { keys: bad }),
            Err(store::Error::Invalid)
        ));
    }

    // 同一系列の旧版 r0 -> r1 -> r2 をまとめて渡しても後続 r2 は一度だけ自動取得する。
    let r0 = save(&mut db, record("初代")).unwrap();
    let c1 = store::correct(
        &mut db,
        "a",
        serde_json::from_value(correction(&r0["id"])).unwrap(),
    )
    .unwrap();
    let r1_id = c1["new"]["id"].clone();
    let mut c2_req = correction(&r1_id);
    c2_req["revision"]["correct"]["replacement"]["text"] = json!("三代目");
    let c2 = store::correct(&mut db, "a", serde_json::from_value(c2_req).unwrap()).unwrap();
    let r2_id = c2["new"]["id"].as_str().unwrap().to_owned();

    let dedup = store::get_many(
        &db,
        GetMany {
            keys: vec![
                r0["id"].as_str().unwrap().to_owned(),
                r1_id.as_str().unwrap().to_owned(),
            ],
        },
    )
    .unwrap();
    let items = dedup["results"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0]["next_key"], r2_id);
    assert_eq!(items[1]["next_key"], r2_id);
    assert_eq!(items[2]["key"], r2_id);
    assert_eq!(dedup["records"].as_object().unwrap().len(), 1);

    // 65段の一意転送チェーンでは入力込み64件で打ち切り follow_limit: true を付ける。
    let ids: Vec<Uuid> = (0..65).map(|_| Uuid::new_v4()).collect();
    let mut pages = Vec::new();
    for i in 0..64 {
        pages.push(json!({
            "id": ids[i],
            "version": 0,
            "title": format!("転送{i}"),
            "redirects": [ids[i + 1]]
        }));
    }
    pages.push(json!({
        "id": ids[64],
        "version": 0,
        "title": "終着ページ",
        "sections": [{
            "version": 0,
            "markdown": "終着の説明",
            "sources": [{"id": r2_id, "version": 1}]
        }]
    }));
    irminsul::articles::edit(
        &mut db,
        "local",
        serde_json::from_value(json!({"pages": pages})).unwrap(),
    )
    .unwrap();

    let capped = store::get_many(
        &db,
        GetMany {
            keys: vec![ids[0].to_string()],
        },
    )
    .unwrap();
    let capped_items = capped["results"].as_array().unwrap();
    assert_eq!(capped_items.len(), 64);
    assert_eq!(capped_items[0]["next_key"], ids[1].to_string());
    assert_eq!(capped_items[63]["key"], ids[63].to_string());
    assert_eq!(capped_items[63]["follow_limit"], true);
    assert!(capped_items[63].get("next_key").is_none());
}

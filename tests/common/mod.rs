use serde_json::{Value, json};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
use uuid::Uuid;

// 公開する側は手元の CLI のみを使い、別接続からの探索を検証する。
pub fn publish_dependencies(dir: &Path) {
    let local = |cmd: &str, input: Value| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_irminsul"))
            .current_dir(dir)
            .arg(cmd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        write!(child.stdin.take().unwrap(), "{input}").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["id"].clone()
    };
    let ids = ["gallery", "worker", "storage"]
        .map(|name| local("entity-edit", json!({"op":"create","name":name})));
    let mut sections = vec![];
    for pair in ids.windows(2) {
        let id = local(
            "record",
            json!({"request_id":Uuid::new_v4(),"entity_ids":pair,
            "valid_from":"2025-01-01T00:00:00Z","fact":{"text":"架空の依存関係","source":{"kind":"statement","reference":"接続試験"}}}),
        );
        let mut edit = json!({"op":"create","relation":{"from":pair[0],"to":pair[1],"kind":"depends_on",
            "basis":"stated","sources":[{"id":id,"version":1}]}});
        if sections.is_empty() {
            edit["define_kind"] = json!({"meaning":"A の動作に B が必要","from_role":"利用側","to_role":"依存先","distinction":"必須の依存"});
        }
        let relation = local("relation-edit", edit);
        sections.push(
            json!({"version":0,"markdown":format!("接続手順{}",sections.len()+1),
            "relations":[{"id":relation,"version":1}],"entities":pair}),
        );
    }
    local(
        "wiki-edit",
        json!({"pages":[{"version":0,"title":"依存一覧","sections":sections}]}),
    );
}

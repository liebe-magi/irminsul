use super::*;
use crate::ley::{Citation, Read, client, reviews};
use axum::Json;
use serde_json::json;

pub(super) async fn screen(config: &Config, path: &str) -> Response {
    let Some(dir) = config.db.parent() else {
        return missing();
    };
    let lines = client::lines(dir).ok();
    if path == "/ley/status" {
        let pending = reviews::pending(dir).ok().map(|v| items(&v).len());
        return Json(
            json!({"enabled":lines.is_some()||pending.is_some_and(|n|n>0),"pending":pending}),
        )
        .into_response();
    }
    let lines = lines.unwrap_or_default();
    if path == "/ley" {
        let Ok(pending) = reviews::pending(dir) else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        return document(
            "地脈",
            false,
            html! {
                main.reader {
                    .eyebrow {"LEY LINES"}
                    h1 {"地脈"}
                    h2 {"要見直し · " (items(&pending).len())}
                    @for decision in items(&pending){
                        .row { (text(&decision["label"]))
                            small.alert { (match text(&decision["status"]){
                                "stale"=>"前提を再確認", "inaccessible"=>"参照不可", "incompatible"=>"地脈の通信バージョンが未対応", _=>"照合できない"
                            }) }
                        }
                    }
                    h2 {"星図に重ねる"}
                    @for line in &lines{
                        a.row href={"/ley/"(line.id)} {(line.name)"　✧"}
                    }
                }
            },
        );
    }
    let parts = path.split('/').skip(2).collect::<Vec<_>>();
    let Some(id) = parts.first().and_then(|s| Uuid::parse_str(s).ok()) else {
        return missing();
    };
    let Some(line) = lines.iter().find(|l| l.id == id) else {
        return missing();
    };
    let read = match parts.as_slice() {
        [_] => Read::Map { line: id },
        [_, doc, v, s] => {
            let (Ok(document), Ok(version), Ok(section)) = (doc.parse(), v.parse(), s.parse())
            else {
                return missing();
            };
            Read::Get(Citation {
                line: id,
                document,
                version,
                section,
            })
        }
        _ => return missing(),
    };
    let Some(http) = client::http().ok() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let result = client::request(&http, line, read).await;
    match text(&result["status"]) {
        "ok" if parts.len() == 1 => {
            let now = Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true);
            open(&config.db)
                .and_then(|db| {
                    graph::overlay(
                        &*db.unchecked_transaction()?,
                        &now,
                        Some((id, &line.name, &result)),
                    )
                })
                .unwrap_or_else(|_| missing())
        }
        "ok" => {
            let source = &result["source"];
            document(
                text(&source["title"]),
                false,
                html! {
                    main.reader {
                        a href={"/ley/"(id)} {(line.name)" の星図へ"}
                        h1 {(text(&source["title"]))}
                        p {"第"(source["version"])"版　§"(source["section"])"　"(text(&source["heading"]))}
                        article.ley-source {(text(&source["body"]))}
                    }
                },
            )
        }
        "stale" => document(
            "要再確認",
            false,
            html! {main.reader{h1 {"資料が改訂されました"} a href={"/ley/"(id)} {"現在の星図を開く"}}},
        ),
        "incompatible" => {
            (StatusCode::BAD_GATEWAY, "地脈の通信バージョンが未対応です").into_response()
        }
        "unavailable" => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        _ => missing(),
    }
}

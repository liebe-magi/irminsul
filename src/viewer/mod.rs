//! 本人用の読み取り専用リスナー。Tailscale Serve と同じホストで動かす。
mod graph;
mod ley;
mod reader;

use crate::{SetupError, parse_listen, workspace};
use axum::{
    Form, Router,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::get,
};
use chrono::{SecondsFormat, Utc};
use irminsul::{
    articles::{self, View},
    store,
};
use maud::{DOCTYPE, Markup, html};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Clone)]
struct Config {
    db: PathBuf,
    home: Option<String>,
    login: HeaderValue,
}

fn open(path: &Path) -> Result<Connection, SetupError> {
    let db = workspace::open(path, false)?;
    if db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? != store::SCHEMA {
        return Err(store::Error::Schema.into());
    }
    db.prepare("SELECT id FROM article_heads LIMIT 0")?;
    Ok(db)
}

#[tokio::main]
pub async fn serve(db: PathBuf, args: &[&str]) -> Result<(), SetupError> {
    let mut login = None;
    let mut home = None;
    let mut listen = None;
    for pair in args.chunks(2) {
        match pair {
            ["--login", value]
                if login.is_none() && !value.is_empty() && !value.contains([',', ' ', '\t']) =>
            {
                login = Some(HeaderValue::from_str(value)?)
            }
            ["--home", id] if home.is_none() => home = Some(Uuid::parse_str(id)?.to_string()),
            ["--listen", addr] if listen.is_none() => listen = Some(parse_listen(addr)?),
            _ => return Err(crate::cli::USAGE.into()),
        }
    }
    let login = login.ok_or("wiki-serve requires --login <tailscale-login>")?;
    open(&db)?;
    let listener =
        tokio::net::TcpListener::bind(listen.unwrap_or(parse_listen("127.0.0.1:8766")?)).await?;
    eprintln!(
        "Wiki viewer listening on http://{} (Tailscale Serve only)",
        listener.local_addr()?
    );
    axum::serve(listener, router(Config { db, home, login })).await?;
    Ok(())
}

async fn authorize(State(config): State<Config>, req: Request, next: Next) -> Response {
    let mut logins = req.headers().get_all("tailscale-user-login").iter();
    let mut response = if logins.next() == Some(&config.login) && logins.next().is_none() {
        next.run(req).await
    } else {
        StatusCode::FORBIDDEN.into_response()
    };
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::CONTENT_SECURITY_POLICY,HeaderValue::from_static(
        "default-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"
    ));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

fn router(config: Config) -> Router {
    Router::new()
        .route(
            "/tree.svg",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    logo().into_string(),
                )
            }),
        )
        .route(
            "/sky.css",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("../../assets/viewer/sky.css"),
                )
            }),
        )
        .route(
            "/stars.js",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../../assets/viewer/stars.js"),
                )
            }),
        )
        .route("/wiki/search", get(screen).post(search))
        .route("/", get(screen))
        .route("/{*route}", get(screen))
        .layer(middleware::from_fn_with_state(config.clone(), authorize))
        .with_state(config)
}

#[derive(Deserialize)]
struct Search {
    q: String,
}

async fn search(State(config): State<Config>, Form(form): Form<Search>) -> Response {
    if form.q.len() > 1024 || form.q.contains('\0') {
        return StatusCode::BAD_REQUEST.into_response();
    }
    request(config, "/wiki/search".into(), form.q).await
}

async fn screen(State(config): State<Config>, uri: Uri) -> Response {
    if uri.path().split('/').nth(1) == Some("ley") {
        return ley::screen(&config, uri.path()).await;
    }
    request(config, uri.path().into(), String::new()).await
}

async fn request(config: Config, path: String, query: String) -> Response {
    tokio::task::spawn_blocking(move || {
        let run = || -> Result<Response, SetupError> {
            let db = open(&config.db)?;
            let tx = db.unchecked_transaction()?;
            let now = Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true);
            render(&tx, &now, &path, config.home.as_deref(), query.trim())
        };
        run().unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    })
    .await
    .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}
fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
fn title(page: &Value) -> String {
    if let Some(name) = page["title"].as_str() {
        return name.to_owned();
    }
    if let Some(topic) = page["topic"].as_str()
        && !matches!(page["content_state"].as_str(), Some("stale" | "partial"))
    {
        return topic.to_owned();
    }
    let state = if items(&page["redirects"]).is_empty() {
        "見出し非表示"
    } else {
        "移動済み"
    };
    format!(
        "{} · {}",
        state,
        text(&page["id"]).chars().take(8).collect::<String>()
    )
}

fn logo() -> Markup {
    html! {
        svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 60 64" aria-hidden="true" stroke="#efd6a0" stroke-width="2" fill="none" {
            path d="M30 2 L34 14 30 19 26 14Z M30 21V50 M30 45Q29 24 9 19Q9 36 30 39 M30 45Q31 24 51 19Q51 36 30 39 M20 23L17 11 26 23 M40 23L43 11 34 23 M4 31Q9 48 30 45Q51 48 56 31 M11 53Q25 53 30 45Q35 53 49 53 M20 57L30 50 40 57 M30 50V62" {}
        }
    }
}

fn document(name: &str, sky: bool, content: Markup) -> Response {
    Html(html!{
        (DOCTYPE)
        html lang="ja" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (name) "  ·  Irminsul" }
                link rel="icon" type="image/svg+xml" href="/tree.svg";
                link rel="stylesheet" href="/sky.css";
                script type="module" src="/stars.js" {}
            }
            body class=[sky.then_some("sky")] {
                canvas id="firmament" aria-hidden="true" {}
                header {
                    a.brand href="/" aria-label="Irminsul 全景" {
                        (logo())
                        span { "Irminsul" }
                    }
                    nav {
                        a class=[sky.then_some("active")] href="/" { "全景" }
                        a class=[(!sky).then_some("active")] href="/wiki" { "Wiki" }
                        a href="/wiki/search" {
                            svg viewBox="0 0 24 24" aria-hidden="true" { circle cx="10" cy="10" r="7" {} path d="M15 15L22 22" {} }
                            "検索"
                        }
                    }
                }
                (content)
            }
        }
    }.into_string()).into_response()
}

fn missing() -> Response {
    let mut response = document(
        "閲覧できません",
        false,
        html! {main.reader { h1 {"閲覧できません"} a href="/wiki/pages" {"全ページ一覧へ"} }},
    );
    *response.status_mut() = StatusCode::NOT_FOUND;
    response
}

fn render(
    db: &Connection,
    now: &str,
    path: &str,
    home: Option<&str>,
    query: &str,
) -> Result<Response, SetupError> {
    let parts = path.split('/').skip(1).collect::<Vec<_>>();
    let (kind, key) = match parts.as_slice() {
        [""] => return graph::overview(db, now),
        ["wiki", "pages"] => return reader::index(db, now, None),
        ["wiki", "search"] => return reader::index(db, now, Some(query)),
        ["wiki"] => match home {
            Some(id) => ("home", id),
            None => return reader::index(db, now, None),
        },
        ["wiki", id] => ("wiki", *id),
        ["sections", id] => ("sections", *id),
        ["graph", kind @ ("page" | "section" | "entity"), id] => (*kind, *id),
        _ => return Ok(missing()),
    };
    let Ok(id) = Uuid::parse_str(key) else {
        return Ok(missing());
    };
    let key = id.to_string();
    let mode = if matches!(kind, "home" | "wiki") {
        View::Page(&key)
    } else {
        View::Graph
    };
    let pages = articles::view(db, now, mode)?;
    if kind == "entity" {
        return graph::entity(db, now, &pages, &key);
    }
    let section = matches!(kind, "sections" | "section");
    let page = pages.iter().find(|p| {
        if section {
            items(&p["sections"]).iter().any(|s| s["id"] == key)
        } else {
            p["id"] == key
        }
    });
    let Some(page) = page else {
        return if kind == "home" {
            reader::index(db, now, None)
        } else {
            Ok(missing())
        };
    };
    if kind == "sections" {
        return Ok(
            Redirect::to(&format!("/wiki/{}#section-{key}", text(&page["id"]))).into_response(),
        );
    }
    if kind == "home" && page["content_state"] == "stale" {
        return reader::index(db, now, None);
    }
    let redirects = items(&page["redirects"]);
    let graph = kind == "page";
    let base = if graph { "/graph/page/" } else { "/wiki/" };
    if let [target] = redirects {
        return Ok(Redirect::to(&format!("{base}{}", text(target))).into_response());
    }
    if !redirects.is_empty() {
        // 旧形式のトピック名は、失効時の非表示を適用した閲覧用ページから取得する。
        return Ok(document(
            "移動先",
            false,
            html! {main.reader {h1 {"移動先を選択"}
                @for id in redirects {
                    @if let Some(target) = pages.iter().find(|p| &p["id"] == id) {
                        a.row href={(base)(text(id))} {(title(target))}
                    }
                }
            }},
        ));
    }
    if section || graph {
        graph::detail(db, now, &pages, page, &key)
    } else {
        reader::article(db, now, &pages, page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn legacy_article_has_one_title_and_keeps_its_original_section() {
        let mut db = Connection::open_in_memory().unwrap();
        store::migrate(&mut db).unwrap();
        let record = json!({"request_id":Uuid::new_v4(),"topic":"observatory",
            "fact":{"text":"観測所で測定","source":{"kind":"statement","reference":"確認"}}});
        let id = store::record(&mut db, "editor", serde_json::from_value(record).unwrap()).unwrap()
            ["id"]
            .clone();
        let source = "# 観測所の機器\n\n携帯機で現地の値を読む。\n\n## 集計\n\n据え置き機を使う。";
        let old =
            json!({"topic":"observatory","markdown":source,"sources":[{"id":id,"version":1}]});
        irminsul::wiki::publish(&mut db, "editor", serde_json::from_value(old).unwrap()).unwrap();
        let now = "2099-01-01T00:00:00.000000000Z";
        let pages = articles::round_pages(&db, now).unwrap();
        assert_eq!(pages[0]["heading_problem"], true);
        let id = text(&pages[0]["id"]);
        let response = render(&db, now, &format!("/wiki/{id}"), None, "").unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert_eq!(html.matches("<h1").count(), 1);
        assert!(html.contains("<h1>観測所の機器</h1>"));
        assert!(html.contains(">概要</a>"));
        assert!(html.contains("<h2>集計</h2>"));
        let stored = articles::view(&db, now, View::Page(id)).unwrap();
        assert_eq!(stored[0]["sections"][0]["markdown"], source);
        assert_eq!(stored[0]["version"], 1);
    }

    #[tokio::test]
    async fn closing_hashes_are_syntax_only_in_legacy_headings() {
        let mut db = Connection::open_in_memory().unwrap();
        store::migrate(&mut db).unwrap();
        let now = "2099-01-01T00:00:00.000000000Z";
        let record = json!({"request_id":Uuid::new_v4(),"topic":"lab",
            "fact":{"text":"観測所で測定","source":{"kind":"statement","reference":"確認"}}});
        let memory =
            store::record(&mut db, "editor", serde_json::from_value(record).unwrap()).unwrap();
        let sources = json!([{"id":memory["id"],"version":1}]);
        for (raw, expected) in [
            ("観測所の機器 #", "観測所の機器"),
            ("C# ###", "C#"),
            // 本文のパーサーはタブ直後の # を文字として残す。
            ("C#\t###", "C# ###"),
            ("C#", "C#"),
        ] {
            let source = format!("# {raw}\n\n観測所で測定する。");
            let old = json!({"topic":"lab","markdown":source,"sources":sources});
            irminsul::wiki::publish(&mut db, "editor", serde_json::from_value(old).unwrap())
                .unwrap();
            let index = articles::view(&db, now, View::Index).unwrap();
            let id = text(&index[0]["id"]);
            let response = render(&db, now, &format!("/wiki/{id}"), None, "").unwrap();
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let html = std::str::from_utf8(&bytes).unwrap();
            assert!(html.contains(&format!("<h1>{expected}</h1>")), "{raw}");
            assert!(!html.contains(&format!("<h2>{expected}</h2>")));
            assert!(html.contains(">概要</a>"));
            assert!(html.contains("<p>観測所で測定する。</p>"));
            assert_eq!(index[0]["title"], expected);
            assert_eq!(articles::round_pages(&db, now).unwrap()[0]["title"], raw);
            let history = articles::history(&db, id.parse().unwrap()).unwrap();
            let page = &history["editions"].as_array().unwrap().last().unwrap()["page"];
            assert_eq!(page["title"], raw);
            assert_eq!(page["sections"][0]["markdown"], source);
        }

        let title = "観測所の機器 #";
        let id = Uuid::new_v4();
        let batch = json!({"pages":[{"id":id,"version":0,"title":title,"sections":[
            {"version":0,"markdown":"## 観測所の機器\n\n測定する。","sources":sources}]}]});
        articles::edit(&mut db, "editor", serde_json::from_value(batch).unwrap()).unwrap();
        let response = render(&db, now, &format!("/wiki/{id}"), None, "").unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let html = std::str::from_utf8(&bytes).unwrap();
        assert!(html.contains("<h1>観測所の機器 #</h1>"));
        assert!(html.contains("<h2>観測所の機器</h2>"));
    }

    #[tokio::test]
    async fn redirect_choices_keep_order_and_hide_legacy_topic_only_when_stale() {
        let mut db = Connection::open_in_memory().unwrap();
        store::migrate(&mut db).unwrap();
        let now = "2099-01-01T00:00:00.000000000Z";
        let source = json!({"kind":"statement","reference":"確認"});
        let [a, b] = ["カメラ", "レンズ"].map(|text| {
            let record = json!({"request_id":Uuid::new_v4(),"topic":"camera-a",
                "fact":{"text":text,"source":source}});
            store::record(&mut db, "editor", serde_json::from_value(record).unwrap()).unwrap()["id"]
                .clone()
        });
        let article = json!({"topic":"camera-a","markdown":"機材の説明",
            "sources":[{"id":a,"version":1}]});
        irminsul::wiki::publish(&mut db, "editor", serde_json::from_value(article).unwrap())
            .unwrap();
        let index = articles::view(&db, now, View::Index).unwrap();
        let legacy = text(&index[0]["id"]);
        assert_eq!(index[0]["state"], "partial");
        assert_eq!(index[0]["content_state"], "current");
        // 公開時の並びを UUID 順と逆にする。
        let first = Uuid::max();
        let old = Uuid::new_v4();
        let batch = json!({"pages":[
            {"id":first,"version":0,"title":"レンズ","sections":[
                {"version":0,"markdown":"レンズの説明","sources":[{"id":b,"version":1}]}]},
            {"id":old,"version":0,"title":"旧機材一覧","redirects":[first,legacy]}
        ]});
        articles::edit(&mut db, "editor", serde_json::from_value(batch).unwrap()).unwrap();

        for stale in [false, true] {
            if stale {
                let retract = json!({"request_id":Uuid::new_v4(),"id":a,"version":1,
                    "reason":"訂正","revision":{"retract":{"source":source}}});
                store::correct(&mut db, "editor", serde_json::from_value(retract).unwrap())
                    .unwrap();
            }
            for base in ["/wiki/", "/graph/page/"] {
                let response = render(&db, now, &format!("{base}{old}"), None, "").unwrap();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                let html = std::str::from_utf8(&bytes).unwrap();
                let first_link = format!(r#"href="{base}{first}">レンズ</a>"#);
                let label = if stale {
                    format!("見出し非表示 · {}", &legacy[..8])
                } else {
                    "camera-a".to_owned()
                };
                let second_link = format!(r#"href="{base}{legacy}">{label}</a>"#);
                assert!(html.contains(&second_link), "{base} {label}");
                assert!(html.find(&first_link).unwrap() < html.find(&second_link).unwrap());
                assert_eq!(html.contains("camera-a"), !stale);
            }
        }
    }

    #[test]
    fn editorial_legacy_title_depends_on_content_not_uncited_records() {
        let mut page = json!({
            "id":"12345678-1234-1234-1234-123456789abc","title":null,"topic":"camera-a",
            "state":"partial","content_state":"current",
            "editorial":{"result":"checked"},"review":{"counts":{"excluded":1}}
        });
        assert_eq!(title(&page), "camera-a");
        for state in ["partial", "stale"] {
            page["content_state"] = json!(state);
            page["state"] = json!(state);
            assert_eq!(title(&page), "見出し非表示 · 12345678");
        }
    }
}

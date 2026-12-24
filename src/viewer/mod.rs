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
        && page["state"] != "stale"
        && page["state"] != "partial"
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
    if kind == "home" && page["state"] == "stale" {
        return reader::index(db, now, None);
    }
    let redirects = items(&page["redirects"]);
    let graph = kind == "page";
    let base = if graph { "/graph/page/" } else { "/wiki/" };
    if let [target] = redirects {
        return Ok(Redirect::to(&format!("{base}{}", text(target))).into_response());
    }
    if !redirects.is_empty() {
        return Ok(document(
            "移動先",
            false,
            html! {main.reader {h1 {"移動先を選択"}
                @for target in items(&page["redirect_targets"]) {
                    a.row href={(base)(text(&target["id"]))} {(title(target))}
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

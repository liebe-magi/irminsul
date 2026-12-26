use super::*;
use maud::PreEscaped;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

fn markdown(input: &str) -> Markup {
    let events = Parser::new_ext(
        input,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
    )
    .filter_map(|event| match event {
        Event::Html(raw) | Event::InlineHtml(raw) => Some(Event::Text(raw)),
        Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => None,
        Event::Start(Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        }) => {
            let safe = dest_url.starts_with("https://")
                || dest_url.starts_with("http://")
                || dest_url.starts_with('#')
                || dest_url.starts_with("/wiki/")
                || dest_url.starts_with("/sections/");
            Some(Event::Start(Tag::Link {
                link_type,
                dest_url: if safe { dest_url } else { "#".into() },
                title,
                id,
            }))
        }
        other => Some(other),
    });
    let mut out = String::new();
    pulldown_cmark::html::push_html(&mut out, events);
    PreEscaped(out)
}

pub(super) fn caption(s: &Value) -> String {
    let source = text(&s["markdown"])
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("失効した節");
    source
        .trim_start_matches('#')
        .trim()
        .chars()
        .take(46)
        .collect()
}

fn status(page: &Value) -> Markup {
    let label = match text(&page["content_state"]) {
        "stale" => "失効",
        "partial" => "一部失効",
        "pending_review" => "新版未確認",
        _ => "",
    };
    html! {
        @if !label.is_empty(){small.alert {(label)}}
        @if page["editorial"]["result"]=="revise" { small.alert {"要改稿"} }
        @for (key, name) in [("needs_update","要更新"),("deferred","保留"),("unreviewed","未確認")] {
            @if let Some(n) = page["review"]["counts"][key].as_u64().filter(|n| *n>0) {
                small.alert {(name)" "(n)"件"}
            }
        }
        @for (key, name) in [("needs_update","前回要更新"),("deferred","前回保留")] {
            @if let Some(n) = page["review"]["previous_counts"][key].as_u64().filter(|n| *n>0) {
                small.alert {"未確認のうち "(name)" "(n)"件"}
            }
        }
    }
}

fn related(page: &Value) -> Markup {
    let records = items(&page["unreflected"]);
    let decisions = items(&page["review"]["items"]);
    html! {
        @if records.len()!=decisions.len() {
            details {summary {"関連記録 · 確認状況不明"}
                @for r in records {(record(r))}
            }
        } @else if !records.is_empty() {
            h2 {"関連記録"}
            @for (key,label) in [("needs_update","要更新"),("previous","前回の判断を再確認"),
                ("deferred","保留"),("unreviewed","未確認"),
                ("other_question","見送り · 別の問い"),("no_impact","見送り · 影響なし")] {
                @let group=records.iter().zip(decisions).filter(|(_,d)|{
                    if d["decision"]=="excluded" {d["reason"]==key}
                    else if !d["previous"].is_null(){key=="previous"}
                    else {d["decision"]==key}
                }).collect::<Vec<_>>();
                @if !group.is_empty(){
                    details open[key=="needs_update" || key=="previous"] {
                        summary {(label)" · "(group.len())}
                        @for (r,d) in group {
                            @if d["previous"]=="needs_update" {small.alert {"前回要更新"}}
                            @if d["previous"]=="deferred" {small.alert {"前回保留"}}
                            (record(r))
                        }
                    }
                }
            }
        }
    }
}

fn page_list(pages: &[Value]) -> Markup {
    html! {
        @for p in pages {
            a.row href={"/wiki/"(text(&p["id"]))} { (title(p)) (status(p)) }
        }
    }
}

fn menu() -> Markup {
    html! { .menu {a href="/wiki" {"Wiki トップ"} a href="/wiki/pages" {"全ページ一覧"} a href="/wiki/search" {"検索"}} }
}

pub(super) fn index(
    db: &Connection,
    now: &str,
    query: Option<&str>,
) -> Result<Response, SetupError> {
    let name = if query.is_some() {
        "Wiki 検索"
    } else {
        "全ページ一覧"
    };
    let mut pages = match query {
        None => articles::view(db, now, View::Index)?,
        Some("") => vec![],
        Some(q) => articles::view(db, now, View::Search(q))?,
    };
    pages.sort_by_cached_key(title);
    Ok(document(
        name,
        false,
        html! {
            main.reader {
                (menu())
                h1 {(name)}
                @if let Some(q)=query {
                    form method="post" action="/wiki/search" {
                        input type="search" name="q" aria-label="検索語" placeholder="タイトル・本文・確認事項" value=(q) required maxlength="256";
                        button {"検索"}
                    }
                }
                @if query!=Some("") {
                    @if pages.is_empty() {p {"該当するページはありません。"}}
                    (page_list(&pages))
                }
            }
        },
    ))
}

fn updates(value: &Value) -> Markup {
    html! {
        @for update in items(&value["pending_sources"]) {
            p.alert {"第"(update["cited_version"])"版を引用 · 第"(update["latest_version"])"版は未確認"}
        }
    }
}

pub(super) fn record(r: &Value) -> Markup {
    let source = &r["fact"]["source"];
    html! {
        .evidence {
            p {(text(&r["fact"]["text"]))}
            small { "記録 第"(r["version"])"版 · "(text(&source["kind"]))" · "(text(&source["reference"]))
                @if let Some(version)=source["document"]["version"].as_i64() { "（資料 第"(version)"版）" }
            }
            (updates(r))
            @for m in items(&r["mentions"]){
                @if let Some(id)=m["resolved_id"].as_str(){
                    a.tag href={"/graph/entity/"(id)} {"✧ "(text(&m["name"]))}
                } @else {small {"未同定 · "(text(&m["label"]))}}
            }
        }
    }
}

fn invalid(s: &Value) -> Markup {
    html! {
        @for change in items(&s["invalidated"]) {
            p.alert {(match text(&change["reason"]){
                "withdrawn"=>"引用元が撤回されました",
                "version_changed"=>"引用元が改訂されました",
                "outside_period"=>"有効期間外です",
                "assignment_changed"=>"対象の同定が変わりました",
                "relation_invalid"=>"引用した関係が失効しました",
                _=>"前提の節が変わりました",
            })}
        }
    }
}

fn references(db: &Connection, now: &str, s: &Value) -> Result<Markup, SetupError> {
    let records = articles::cited_records(db, now, &s["evidence"], true)?;
    let mut relations = Vec::new();
    for rel in items(&s["relations"]) {
        let label = db
            .prepare_cached(
                "SELECT f.name,r.kind,t.name FROM latest_relations r
            JOIN entities f ON f.id=r.from_root JOIN entities t ON t.id=r.to_root
            WHERE r.id=?1 AND r.version=?2 AND r.state='verified'",
            )?
            .query_row(
                rusqlite::params![text(&rel["id"]), rel["version"].as_i64()],
                |r| {
                    Ok(format!(
                        "{} → {} · {}",
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(1)?
                    ))
                },
            )?;
        relations.push(label);
    }
    Ok(html! {
        details {
            summary {"根拠を読む · "(records.len())}
            @for label in relations {p {(label)}}
            @for req in items(&s["requires"]){
                a.row href={"/sections/"(text(&req["id"]))} {"前提の節 · 第"(req["version"])"版"}
            }
            @for r in &records {(record(r))}
        }
    })
}

pub(super) fn article(
    db: &Connection,
    now: &str,
    pages: &[Value],
    page: &Value,
) -> Result<Response, SetupError> {
    let sections = items(&page["sections"]);
    let page_id = text(&page["id"]);
    let heading = title(page);
    Ok(document(
        &heading,
        false,
        html! {
            main.book {
                aside {
                    (menu())
                    @if !sections.is_empty(){
                        details.index {
                            summary {"このページの目次"}
                            @for s in sections {
                                a.row href={"#section-"(text(&s["id"]))} {(caption(s))}
                            }
                        }
                    }
                    details.index.pages {summary {"全ページ一覧"}(page_list(pages))}
                }
                article {
                    .menu {a href={"/graph/page/"(page_id)} {"✧ グラフを開く"} (status(page))}
                    h1 {(heading)}
                    @if page["content_state"]=="current" {small {"根拠は有効　"}}
                    @if !page["content_state"].is_null() {
                        @if page["editorial"].is_null() {small {"この版は未点検"}}
                        @else {
                            @let at = text(&page["editorial"]["at"]);
                            small {"第"(page["version"])"版を点検 · "
                                time datetime=(at) {(at.get(..10).unwrap_or(at))" UTC"}
                            }
                        }
                    }
                    @for s in sections {
                        @let id=text(&s["id"]);
                        section id={"section-"(id)} {
                            @if s["state"]=="stale" { (invalid(s)) }
                            @else {
                                @if s["historical"]==true {small {"過去の記録"}}
                                .prose {(markdown(text(&s["markdown"])))}
                                (updates(s))
                                .menu { a href={"/sections/"(id)} {"節のリンク"} a href={"/graph/section/"(id)} {"✧ グラフを開く"} }
                                (references(db,now,s)?)
                            }
                        }
                    }
                    @if !items(&page["questions"]).is_empty(){
                        h2 {"確認事項"}
                        @for q in items(&page["questions"]) {p {(text(q))}}
                    }
                    (related(page))
                    @for (field,label) in [("links","関連ページ"),("backlinks","リンク元")] {
                        @if !items(&page[field]).is_empty(){
                            h2 {(label)}
                            @for p in pages.iter().filter(|p|items(&page[field]).contains(&p["id"])) {
                                a.row href={"/wiki/"(text(&p["id"]))} {(title(p))}
                            }
                        }
                    }
                }
            }
        },
    ))
}

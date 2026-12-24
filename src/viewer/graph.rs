use super::*;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize)]
struct Node {
    kind: &'static str,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    markdown: Option<String>,
}

#[derive(Default, Serialize)]
struct Graph {
    nodes: BTreeMap<String, Node>,
    edges: BTreeSet<(String, String, String)>,
}

impl Graph {
    fn add(&mut self, id: &str, kind: &'static str, label: String) {
        self.nodes.insert(
            id.to_owned(),
            Node {
                kind,
                label,
                markdown: None,
            },
        );
    }

    fn connect(&mut self, from: &str, to: &str, label: &str) {
        self.edges
            .insert((from.to_owned(), to.to_owned(), label.to_owned()));
    }

    fn page(&mut self, p: &Value) {
        self.add(text(&p["id"]), "page", title(p));
    }

    fn section(&mut self, s: &Value) {
        self.add(text(&s["id"]), "section", reader::caption(s));
    }

    fn record(&mut self, r: &Value) {
        let id = text(&r["id"]);
        self.add(
            id,
            "record",
            text(&r["fact"]["text"]).chars().take(36).collect(),
        );
        for m in items(&r["mentions"]) {
            if let Some(entity) = m["resolved_id"].as_str() {
                self.add(entity, "entity", text(&m["name"]).to_owned());
                self.connect(id, entity, "言及");
            }
        }
    }

    fn relations(
        &mut self,
        db: &Connection,
        now: &str,
        key: Option<&str>,
    ) -> Result<(), SetupError> {
        let mut stmt=db.prepare("SELECT r.from_root,f.name,r.to_root,t.name,r.kind,r.basis FROM latest_relations r
            JOIN entities f ON f.id=r.from_root JOIN entities t ON t.id=r.to_root
            WHERE r.state='verified' AND r.basis<>'planned'
            AND ((r.valid_from<=?1 AND (r.valid_until IS NULL OR ?1<r.valid_until)) OR r.occurred_at=?1)
            AND (?2 IS NULL OR r.from_root=?2 OR r.to_root=?2)")?;
        let mut rows = stmt.query(rusqlite::params![now, key])?;
        while let Some(row) = rows.next()? {
            let a: String = row.get(0)?;
            let b: String = row.get(2)?;
            self.add(&a, "entity", row.get(1)?);
            self.add(&b, "entity", row.get(3)?);
            let kind: String = row.get(4)?;
            let basis: String = row.get(5)?;
            let label = if basis == "inference" {
                format!("{kind}（推論）")
            } else {
                kind
            };
            self.connect(&a, &b, &label);
        }
        Ok(())
    }

    fn render(self, focus: &str, records: &[Value]) -> Response {
        let heading = self
            .nodes
            .get(focus)
            .map_or("世界樹の全景", |n| n.label.as_str());
        let data = serde_json::to_string(&self).expect("string node keys");
        document(
            heading,
            true,
            html! {
                main #atlas data-map=(data) data-focus=(focus) {
                    canvas #chart aria-label="星図" {}
                    .intro {
                        .eyebrow { (if focus.is_empty(){"STELLAR ATLAS"}else{"CONSTELLATION"}) }
                        h1 {(heading)}
                        .legend {
                            @for (kind,label) in [("page","Wiki"),("entity","対象"),("section","節"),("record","記録"),("ley","地脈")] {
                                @let count=self.nodes.values().filter(|n|n.kind==kind).count();
                                @if count>0 {span class=(kind) {(label)" "(count)}}
                            }
                        }
                    }
                    @if self.nodes.is_empty(){
                        .empty {h2 {"まだ星がありません"} p {"Wiki ページや対象を登録すると、ここに星が現れます。"}}
                    } @else {
                        .tools {
                            button #directory aria-controls="panel" {"☷　一覧"}
                            button #minus aria-label="縮小" {"−"}
                            button #reset aria-label="表示位置を戻す" {"◎"}
                            button #plus aria-label="拡大" {"＋"}
                        }
                        aside #panel hidden {
                            button #close aria-label="閉じる" {"×"}
                            div #info {}
                        }
                        @for r in records {
                            template id={"record-"(text(&r["id"]))} {(reader::record(r))}
                        }
                    }
                }
            },
        )
    }
}

// 登録済みの引用だけを逆引きする。対象の全記録はブラウザに渡さない。
fn mentions(
    db: &Connection,
    entity: Option<&str>,
) -> Result<BTreeMap<String, Vec<String>>, SetupError> {
    let mut stmt = db.prepare(
        "SELECT DISTINCT m.memory_id,r.root FROM current_mentions m
        JOIN entity_roots r ON r.id=m.entity_id WHERE ?1 IS NULL OR r.root=?1",
    )?;
    let mut rows = stmt.query([entity])?;
    let mut map = BTreeMap::<String, Vec<String>>::new();
    while let Some(row) = rows.next()? {
        map.entry(row.get(0)?).or_default().push(row.get(1)?);
    }
    Ok(map)
}

pub(super) fn overview(db: &Connection, now: &str) -> Result<Response, SetupError> {
    overlay(db, now, None)
}

pub(super) fn overlay(
    db: &Connection,
    now: &str,
    layer: Option<(Uuid, &str, &Value)>,
) -> Result<Response, SetupError> {
    let mut graph = Graph::default();
    let mut stmt = db.prepare("SELECT id,name FROM entities WHERE merged_into IS NULL")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        graph.add(&row.get::<_, String>(0)?, "entity", row.get(1)?);
    }
    graph.relations(db, now, None)?;
    let mentions = mentions(db, None)?;
    for p in articles::view(db, now, View::Map)? {
        graph.page(&p);
        let id = text(&p["id"]);
        for link in items(&p["links"]) {
            graph.connect(id, text(link), "関連ページ")
        }
        for record in items(&p["citations"]) {
            if let Some(targets) = mentions.get(text(record)) {
                for target in targets {
                    graph.connect(id, target, "根拠で言及")
                }
            }
        }
    }
    if let Some((line, name, map)) = layer {
        let key = |s: &Value| {
            format!(
                "ley/{line}/{}/{}/{}",
                text(&s["document"]),
                s["version"],
                s["section"]
            )
        };
        for s in items(&map["sections"]) {
            let document = Uuid::parse_str(text(&s["document"]))?;
            let version = s["version"].as_i64().ok_or("invalid version")?;
            let section = s["section"].as_i64().ok_or("invalid section")?;
            let id = format!("ley/{line}/{document}/{version}/{section}");
            graph.add(
                &id,
                "ley",
                format!(
                    "{name} · {} 第{version}版 §{section} {}",
                    text(&s["title"]),
                    text(&s["heading"])
                ),
            );
        }
        for n in items(&map["nodes"]) {
            let id = format!("node/{line}/{}", Uuid::parse_str(text(&n["id"]))?);
            graph.add(
                &id,
                "ley",
                format!("{name} · {} · {}", text(&n["kind"]), text(&n["label"])),
            );
            if let Some(node) = graph.nodes.get_mut(&id) {
                node.markdown = n["markdown"].as_str().map(str::to_owned);
            }
            for c in items(&n["citations"]) {
                graph.connect(&id, &key(c), "引用");
            }
            for (i, p) in items(&n["requires"]).iter().enumerate() {
                let label = match (text(&n["kind"]), i) {
                    ("relation", 0) => "始点",
                    ("relation", 1) => "終点",
                    _ => "前提",
                };
                graph.connect(&id, &format!("node/{line}/{}", text(p)), label);
            }
        }
    }
    Ok(graph.render("", &[]))
}

pub(super) fn entity(
    db: &Connection,
    now: &str,
    pages: &[Value],
    id: &str,
) -> Result<Response, SetupError> {
    use rusqlite::OptionalExtension;
    let Some((root, name)) = db
        .query_row(
            "SELECT root,name FROM entity_roots r JOIN entities e ON e.id=r.root WHERE r.id=?1",
            [id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(missing());
    };
    let mut graph = Graph::default();
    graph.add(&root, "entity", name);
    graph.relations(db, now, Some(&root))?;
    let matching = mentions(db, Some(&root))?;
    let mut sources = vec![];
    for page in pages {
        for s in items(&page["sections"]) {
            for citation in items(&s["evidence"]) {
                let memory = text(&citation["id"]);
                if matching.contains_key(memory) {
                    sources.push(citation);
                    graph.page(page);
                    graph.section(s);
                    graph.connect(text(&page["id"]), text(&s["id"]), "所属");
                    citation_edge(&mut graph, s, citation);
                }
            }
        }
    }
    let records = articles::cited_records(db, now, &serde_json::to_value(sources)?, true)?;
    for r in &records {
        graph.record(r)
    }
    Ok(graph.render(&root, &records))
}

fn citation_edge(graph: &mut Graph, s: &Value, citation: &Value) {
    let kind = if items(&s["sources"]).contains(citation) {
        "引用"
    } else {
        "間接引用"
    };
    graph.connect(text(&s["id"]), text(&citation["id"]), kind);
}

pub(super) fn detail(
    db: &Connection,
    now: &str,
    pages: &[Value],
    page: &Value,
    key: &str,
) -> Result<Response, SetupError> {
    let mut graph = Graph::default();
    graph.page(page);
    let id = text(&page["id"]);
    let mut sources = vec![];
    let mut prerequisites = BTreeSet::new();
    for s in items(&page["sections"]) {
        let section = text(&s["id"]);
        if key != id && section != key {
            continue;
        }
        if s["state"] == "stale" {
            if section == key {
                return Ok(missing());
            }
            continue;
        }
        graph.section(s);
        graph.connect(id, section, "所属");
        for citation in items(&s["evidence"]) {
            sources.push(citation);
            citation_edge(&mut graph, s, citation);
        }
        for req in items(&s["requires"]) {
            let target = text(&req["id"]);
            prerequisites.insert(target);
            graph.connect(section, target, "前提");
        }
    }
    for p in pages {
        let target = text(&p["id"]);
        if items(&page["links"]).contains(&p["id"]) {
            graph.page(p);
            graph.connect(id, target, "関連ページ");
        }
        if items(&page["backlinks"]).contains(&p["id"]) {
            graph.page(p);
            graph.connect(target, id, "関連ページ");
        }
        for s in items(&p["sections"]) {
            if prerequisites.contains(text(&s["id"])) {
                graph.section(s)
            }
        }
    }
    let records = articles::cited_records(db, now, &serde_json::to_value(sources)?, true)?;
    for r in &records {
        graph.record(r)
    }
    Ok(graph.render(key, &records))
}

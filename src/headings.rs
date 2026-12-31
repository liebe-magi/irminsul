//! 保存済みの Markdown は変更せず、記事タイトルとの重複をブロック単位で判定する。
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

pub fn parse(input: &str) -> Vec<Event<'_>> {
    Parser::new_ext(
        input,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
    )
    .collect()
}

fn visible(events: &[Event<'_>]) -> String {
    let mut s = String::new();
    for e in events {
        match e {
            Event::Text(t) | Event::Code(t) | Event::InlineHtml(t) => s.push_str(t),
            Event::SoftBreak | Event::HardBreak => s.push(' '),
            _ => {}
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn leading(events: &[Event<'_>]) -> Option<(usize, String)> {
    if !matches!(events.first(), Some(Event::Start(Tag::Heading { .. }))) {
        return None;
    }
    let end = events
        .iter()
        .position(|e| matches!(e, Event::End(TagEnd::Heading(_))))?;
    Some((end + 1, visible(&events[..end])))
}

fn matches_title(title: &str, heading: &str) -> bool {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    // 先頭を通常の段落に固定して、題名の「1. 」や「> 」をリスト・引用に変換させない。
    heading == title || visible(&parse(&format!("x {title}"))).strip_prefix("x ") == Some(heading)
}

fn repeated_title(title: &str, events: &[Event<'_>]) -> usize {
    if let Some(Event::Start(Tag::Heading {
        level: HeadingLevel::H1 | HeadingLevel::H2,
        ..
    })) = events.first()
        && let Some((len, heading)) = leading(events)
        && !heading.is_empty()
        && matches_title(title, &heading)
    {
        len
    } else {
        0
    }
}

pub fn duplicate(title: &str, events: &[Event<'_>]) -> usize {
    let len = repeated_title(title, events);
    // 新規公開時は重複を指摘するが、既存の記事ではリンクを含む見出しを残す。
    if events[..len]
        .iter()
        .any(|e| matches!(e, Event::Start(Tag::Link { .. })))
    {
        0
    } else {
        len
    }
}

pub fn problem(input: &str, first_title: Option<&str>) -> Option<&'static str> {
    let events = parse(input);
    if first_title.is_some_and(|t| repeated_title(t, &events) > 0) {
        return Some("remove the repeated page title");
    }
    if events.iter().any(|e| {
        matches!(
            e,
            Event::Start(Tag::Heading {
                level: HeadingLevel::H1,
                ..
            })
        )
    }) {
        return Some("use H2 or lower in the article body");
    }
    None
}

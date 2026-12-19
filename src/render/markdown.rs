//! Only the standalone reader interprets Markdown. Timelines just link to it.

use html_escape::encode_double_quoted_attribute as attr;
use pulldown_cmark::{Alignment, Event, LinkType, Options, Parser, Tag, TagEnd, html};
use std::fmt;
use url::Url;

pub fn actions(path: &str) -> String {
    let Some(key) = path.strip_prefix("/uploads/originals/") else {
        return String::new();
    };
    format!(
        r#"<div class="markdown-attachment"><strong>Markdown attachment</strong><a class="markdown-read" href="/uploads/read/{}">Read</a>{}</div>"#,
        attr(key),
        download(key)
    )
}

fn download(key: &str) -> String {
    format!(
        r#"<a download="attachment.md" href="/uploads/originals/{}">Download original</a>"#,
        attr(key)
    )
}

pub fn page(key: &str, result: Result<String, &'static str>) -> String {
    let body = result.unwrap_or_else(|reason| format!(
        "<h1>Preview unavailable</h1><p>{} Use Download original to open it on your device.</p>",
        html_escape::encode_text(reason)
    ));
    format!(
        r#"<!doctype html>
<html lang="en"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Markdown attachment · RustPost</title>
<link rel="stylesheet" href="/assets/markdown.css">
</head><body>
<header><nav><a href="/home" aria-label="RustPost home">RustPost</a>{}</nav></header>
<main><div class="kind">Markdown attachment</div><article>{body}</article></main>
</body></html>"#,
        download(key)
    )
}

const TOO_COMPLEX: &str = "This document is too complex to preview.";

/// Bound the expanded output as it is written. Many short references may
/// expand to the same long destination.
#[derive(Default)]
struct Output(String);

impl fmt::Write for Output {
    fn write_str(&mut self, fragment: &str) -> fmt::Result {
        if self.0.len().saturating_add(fragment.len()) > 512 * 1024 {
            return Err(fmt::Error);
        }
        self.0.push_str(fragment);
        Ok(())
    }
}

pub fn render(bytes: &[u8]) -> Result<String, &'static str> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "This file is not valid UTF-8 text.")?
        .trim_start_matches('\u{feff}');
    if text.trim().is_empty() || crate::media::markdown::has_binary_controls(bytes) {
        return Err("This file is empty or contains binary data.");
    }
    // Ragged tables may be padded before the first parser event is yielded.
    let mut width = 0;
    for (row, line) in text
        .split(['\r', '\n'])
        .filter(|s| !s.is_empty())
        .enumerate()
    {
        width = width.max(line.matches('|').count() + 1);
        if width.saturating_mul(row + 1) > 128 * 1024 {
            return Err(TOO_COMPLEX);
        }
    }

    let mut output = Output::default();
    let mut depth = 0_usize;
    let mut links = Vec::new();
    let events = Parser::new_ext(text, Options::ENABLE_TABLES)
        .take_while(|event| {
            match event {
                Event::Start(_) => depth += 1,
                Event::End(_) => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth <= 64
        })
        .filter_map(|event| match event {
            Event::Html(raw) | Event::InlineHtml(raw) => Some(Event::Text(raw)),
            Event::Start(Tag::Image { .. }) => Some(Event::Text("[Image omitted] ".into())),
            Event::End(TagEnd::Image) => None,
            Event::Start(Tag::Link { dest_url, .. }) => {
                let url = external_link(&dest_url);
                links.push(url.is_some());
                url.map(|href| {
                    Event::Start(Tag::Link {
                        link_type: LinkType::Inline,
                        dest_url: href.into(),
                        title: "".into(),
                        id: "".into(),
                    })
                })
            }
            Event::End(TagEnd::Link) => links.pop()?.then_some(event),
            Event::Start(Tag::Table(mut columns)) => {
                // Avoid inline alignment styles under the reader's strict CSP.
                columns.fill(Alignment::None);
                Some(Event::Start(Tag::Table(columns)))
            }
            _ => Some(event),
        });
    html::write_html_fmt(&mut output, events).map_err(|_| TOO_COMPLEX)?;
    if depth != 0 || output.0.trim().is_empty() {
        return Err(TOO_COMPLEX);
    }
    Ok(output.0)
}

fn external_link(value: &str) -> Option<String> {
    if value.len() > 2048 || value.contains('\\') || value.chars().any(char::is_control) {
        return None;
    }
    let url = Url::parse(value).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.into())
}

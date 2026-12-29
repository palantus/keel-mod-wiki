use std::collections::HashMap;

use keel_mod_files::FileRef;
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd, html};

use super::{MAX_TITLE_LOOKUPS, id_to_title};

pub(super) fn wiki_page_link_ids(body: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let mut remaining = body;
    while let Some(open) = remaining.find("[[") {
        let content = &remaining[open + 2..];
        let Some(close) = content.find("]]") else {
            break;
        };
        let target = &content[..close];
        if !target.starts_with('/')
            && !target.is_empty()
            && target
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && !ids.iter().any(|id| id == target)
        {
            ids.push(target.to_owned());
            if ids.len() == MAX_TITLE_LOOKUPS {
                break;
            }
        }
        remaining = &content[close + 2..];
    }
    ids
}

pub(super) fn render_body(body: &str, titles: &HashMap<String, String>, api_base: &str) -> String {
    let source = expand_wiki_links(body, titles);
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let parser = Parser::new_ext(&source, options).map(|event| match event {
        Event::SoftBreak => Event::HardBreak,
        Event::Html(html) | Event::InlineHtml(html) => Event::Text(html),
        Event::Start(Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        }) => Event::Start(Tag::Link {
            link_type,
            dest_url: if safe_markdown_url(&dest_url) {
                dest_url
            } else {
                "#".into()
            },
            title,
            id,
        }),
        Event::Start(Tag::Image {
            link_type,
            dest_url,
            title,
            id,
        }) => Event::Start(Tag::Image {
            link_type,
            dest_url: markdown_image_destination(&dest_url, api_base).into(),
            title,
            id,
        }),
        event => event,
    });
    let mut rendered_events = Vec::new();
    let mut suppressed_depth = 0_usize;
    for event in parser {
        match &event {
            Event::Start(Tag::Link { .. } | Tag::Image { .. } | Tag::CodeBlock(_)) => {
                suppressed_depth += 1;
                rendered_events.push(event);
            }
            Event::End(TagEnd::Link | TagEnd::Image | TagEnd::CodeBlock) => {
                suppressed_depth = suppressed_depth.saturating_sub(1);
                rendered_events.push(event);
            }
            Event::Text(text) if suppressed_depth == 0 => {
                rendered_events.extend(autolink_text(text.as_ref()));
            }
            _ => rendered_events.push(event),
        }
    }
    let mut html = String::new();
    html::push_html(&mut html, rendered_events.into_iter());
    html
}

fn autolink_text(text: &str) -> Vec<Event<'static>> {
    let mut events = Vec::new();
    let mut scan_at = 0;
    let mut text_at = 0;
    while scan_at < text.len() {
        let is_token_start = scan_at == 0
            || text[..scan_at]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        if is_token_start && let Some((end, email)) = auto_email_token(text, scan_at) {
            push_email_autolink(&mut events, text, text_at, scan_at, email);
            text_at = end;
            scan_at = end;
            continue;
        }
        let Some((prefix, link_type)) = auto_link_prefix(&text[scan_at..]) else {
            scan_at += text[scan_at..]
                .chars()
                .next()
                .expect("scan position is before the end")
                .len_utf8();
            continue;
        };
        let has_word_boundary = text[..scan_at]
            .chars()
            .next_back()
            .is_none_or(|character| !character.is_alphanumeric() && character != '_');
        if !has_word_boundary {
            scan_at += prefix.len();
            continue;
        }
        let Some(url_end_offset) =
            text[scan_at..]
                .char_indices()
                .find_map(|(offset, character)| {
                    (character.is_ascii_whitespace() || matches!(character, '\'' | '"' | '>'))
                        .then_some(offset)
                })
        else {
            let end = text.len();
            if has_domain_dot(&text[scan_at + prefix.len()..end]) {
                push_autolink(&mut events, text, text_at, scan_at, end, link_type);
                text_at = end;
            }
            break;
        };
        let end = scan_at + url_end_offset;
        if has_domain_dot(&text[scan_at + prefix.len()..end]) {
            push_autolink(&mut events, text, text_at, scan_at, end, link_type);
            text_at = end;
            scan_at = end;
        } else {
            scan_at += prefix.len();
        }
    }
    if text_at < text.len() {
        events.push(Event::Text(text[text_at..].to_owned().into()));
    }
    if events.is_empty() {
        events.push(Event::Text(text.to_owned().into()));
    }
    events
}

fn auto_email_token(text: &str, start: usize) -> Option<(usize, &str)> {
    let end = text[start..]
        .find(char::is_whitespace)
        .map_or(text.len(), |offset| start + offset);
    let token = &text[start..end];
    let email = token.strip_prefix("mailto:").unwrap_or(token);
    let (local, domain) = email.split_once('@')?;
    if local.is_empty()
        || !local.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'/'
                        | b'='
                        | b'?'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'{'
                        | b'|'
                        | b'}'
                        | b'~'
                        | b'.'
                )
        })
    {
        return None;
    }
    let labels = domain.split('.').collect::<Vec<_>>();
    if labels.len() < 2
        || labels.iter().any(|label| {
            label.is_empty()
                || !label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
        || !labels
            .last()
            .is_some_and(|label| label.bytes().all(|byte| byte.is_ascii_alphabetic()))
    {
        return None;
    }
    Some((end, email))
}

fn auto_link_prefix(text: &str) -> Option<(&'static str, LinkType)> {
    [
        ("https://", LinkType::Autolink),
        ("http://", LinkType::Autolink),
        ("www.", LinkType::Autolink),
    ]
    .into_iter()
    .find(|(prefix, _)| {
        text.get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    })
}

fn has_domain_dot(text: &str) -> bool {
    text.split_once('.')
        .is_some_and(|(_, suffix)| suffix.chars().any(|character| character.is_alphanumeric()))
}

fn push_autolink(
    events: &mut Vec<Event<'static>>,
    text: &str,
    text_at: usize,
    start: usize,
    end: usize,
    link_type: LinkType,
) {
    if text_at < start {
        events.push(Event::Text(text[text_at..start].to_owned().into()));
    }
    let url = &text[start..end];
    let destination = if url
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("www."))
    {
        format!("http://{url}")
    } else {
        url.to_owned()
    };
    events.push(Event::Start(Tag::Link {
        link_type,
        dest_url: destination.into(),
        title: "".into(),
        id: "".into(),
    }));
    events.push(Event::Text(url.to_owned().into()));
    events.push(Event::End(TagEnd::Link));
}

fn push_email_autolink(
    events: &mut Vec<Event<'static>>,
    text: &str,
    text_at: usize,
    start: usize,
    email: &str,
) {
    if text_at < start {
        events.push(Event::Text(text[text_at..start].to_owned().into()));
    }
    events.push(Event::Start(Tag::Link {
        link_type: LinkType::Email,
        dest_url: email.to_owned().into(),
        title: "".into(),
        id: "".into(),
    }));
    events.push(Event::Text(email.to_owned().into()));
    events.push(Event::End(TagEnd::Link));
}

fn expand_wiki_links(body: &str, titles: &HashMap<String, String>) -> String {
    let mut expanded = String::with_capacity(body.len());
    let mut remaining = body;
    while let Some(open) = remaining.find("[[") {
        expanded.push_str(&remaining[..open]);
        let content = &remaining[open + 2..];
        let Some(close) = content.find("]]") else {
            expanded.push_str(&remaining[open..]);
            return expanded;
        };
        let target = &content[..close];
        if let Some((label, destination)) = wiki_link(target, titles) {
            expanded.push('[');
            expanded.push_str(&escape_markdown_link_text(&label));
            expanded.push_str("](");
            expanded.push_str(&destination);
            expanded.push(')');
        } else {
            expanded.push_str("[[");
            expanded.push_str(target);
            expanded.push_str("]]");
        }
        remaining = &content[close + 2..];
    }
    expanded.push_str(remaining);
    expanded
}

fn wiki_link(target: &str, titles: &HashMap<String, String>) -> Option<(String, String)> {
    if let Some(path) = target.strip_prefix('/')
        && !path.is_empty()
        && path.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'/' | b'&' | b'?' | b'=')
        })
    {
        let label = path.rsplit('/').next().unwrap_or(path).to_owned();
        return Some((label, target.to_owned()));
    }
    if !target.is_empty()
        && target
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        let label = titles
            .get(target)
            .cloned()
            .unwrap_or_else(|| id_to_title(target));
        return Some((label, format!("/wiki/{target}")));
    }
    None
}

fn escape_markdown_link_text(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
}

fn safe_markdown_url(destination: &str) -> bool {
    let destination = destination.trim_start_matches(|character: char| {
        character.is_ascii_whitespace() || character.is_control()
    });
    let Some(colon) = destination.find(':') else {
        return true;
    };
    let first_path_separator = destination.find(['/', '?', '#']).unwrap_or(usize::MAX);
    if colon > first_path_separator {
        return true;
    }
    matches!(
        destination[..colon].to_ascii_lowercase().as_str(),
        "http" | "https" | "mailto"
    )
}

/// Resolve a Markdown image destination to the public API image route.
///
/// Accepts the legacy editor `/img/<ref>` form, the reader `/wiki/image/<ref>`
/// form, and the legacy-import `/api/wiki/image/<ref>` form, and normalizes all
/// of them under the configured public API base. The image route lives on the
/// API host or `/api` prefix, not on the site host, so the rendered `src` must
/// be absolute for the browser to load it.
fn markdown_image_destination(destination: &str, api_base: &str) -> String {
    let reference = destination
        .strip_prefix("/img/")
        .or_else(|| destination.strip_prefix("/wiki/image/"))
        .or_else(|| destination.strip_prefix("/api/wiki/image/"));
    let Some(reference) = reference else {
        return if safe_markdown_url(destination) {
            destination.to_owned()
        } else {
            "#".to_owned()
        };
    };
    let file_ref = reference.split(['?', '#']).next().unwrap_or_default();
    FileRef::parse(file_ref)
        .map(|file_ref| format!("{api_base}/wiki/image/{}", file_ref.as_str()))
        .unwrap_or_else(|_| "#".to_owned())
}

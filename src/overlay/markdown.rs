//! Notes are Markdown: [`note_html`] turns one into the HTML the overlay's templates show
//! (`{{ note.html | safe }}`), for the Runs view, the capture modal and the note editor's
//! preview.
//!
//! A note's text is untrusted — run folders are files anyone can edit, and agents write
//! notes too — so only Markdown's own elements come out: raw HTML in the text (blocks and
//! inline) is shown as the text it is, never parsed (a `<button data-on-click>` in a note
//! would otherwise be a live overlay button), an image is its alt text (a `src` would load
//! an asset path the note chose), a task-list box is `[x]`/`[ ]` text (bevy_markup would
//! build an `<input>`), and a link is its text followed by its destination — except an
//! entity link, `[barrel](entity:4294966645)`, which stays a link: bevy_markup turns a click
//! on it into an `open` signal with the `href`, and the overlay shows that entity. Heading
//! ids and other attribute syntax are off; pulldown-cmark escapes every attribute value it
//! writes (a code block's language class). The text is cut into breakable pieces
//! ([`super::runs::breakable`]): bevy_text breaks only where Unicode allows. A single
//! line break is kept (a newline the stylesheet's `pre-wrap` keeps), as in GitHub
//! comments: notes are typed line by line.

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd, html};

use crate::record::ENTITY_LINK;

/// A note's Markdown as HTML for the overlay: Markdown's elements only, inside
/// `<div class="md">`.
pub(super) fn note_html(text: &str) -> String {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut events: Vec<Event> = Vec::new();
    // The destination of each open link: `None` for an entity link (kept as a link).
    let mut links: Vec<Option<String>> = Vec::new();
    for event in Parser::new_ext(text, options) {
        match event {
            // Raw HTML is text here.
            Event::Html(raw) | Event::InlineHtml(raw) => {
                events.push(Event::Text(super::runs::breakable(&raw).into()))
            }
            Event::Text(text) => events.push(Event::Text(super::runs::breakable(&text).into())),
            Event::Code(code) => events.push(Event::Code(super::runs::breakable(&code).into())),
            // A line break a person typed is a line break (as in GitHub comments): in
            // CommonMark it joins the lines, and a note typed line by line read as one.
            // A newline in the text, kept by the stylesheet's `pre-wrap` on `.md p, .md li`:
            // bevy_markup draws no `<br>`.
            Event::SoftBreak | Event::HardBreak => events.push(Event::Text("\n".into())),
            Event::TaskListMarker(done) => {
                events.push(Event::Text(if done { "[x] " } else { "[ ] " }.into()))
            }
            // An image is its alt text (the events between its start and end).
            Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => {}
            Event::Start(Tag::Link { dest_url, .. }) => {
                if entity_id(&dest_url).is_some() {
                    links.push(None);
                    events.push(Event::Start(Tag::Link {
                        link_type: pulldown_cmark::LinkType::Inline,
                        dest_url,
                        title: CowStr::Borrowed(""),
                        id: CowStr::Borrowed(""),
                    }));
                } else {
                    links.push(Some(dest_url.to_string()));
                }
            }
            Event::End(TagEnd::Link) => match links.pop().flatten() {
                None => events.push(Event::End(TagEnd::Link)),
                Some(dest) if dest.is_empty() => {}
                Some(dest) => events.push(Event::Text(
                    format!(" ({})", super::runs::breakable(&dest)).into(),
                )),
            },
            other => events.push(other),
        }
    }
    let mut out = String::from("<div class=\"md\">");
    html::push_html(&mut out, events.into_iter());
    out.push_str("</div>");
    out
}

/// The entity id of an `entity:<id>` link destination: the u64 or the logs' `612v0` form
/// (`record::entity_link_id`).
pub(super) fn entity_id(href: &str) -> Option<u64> {
    crate::record::entity_link_id(href)
}

/// The Markdown link to an entity, as the editor inserts it: its label with the characters
/// that would end the link text escaped.
pub(super) fn entity_link(label: &str, entity: u64) -> String {
    let mut text = String::with_capacity(label.len() + 24);
    for c in label.chars() {
        if matches!(c, '[' | ']' | '\\' | '`' | '*' | '_') {
            text.push('\\');
        }
        text.push(c);
    }
    format!("[{text}]({ENTITY_LINK}{entity})")
}

/// A pick's component values (`components::values_for`'s map, component name → reflected
/// JSON) as Markdown for [`note_html`]: each component's name in bold, then its fields as a
/// nested list, a field's value in a code span. A number keeps at most three decimals (or
/// three significant digits in scientific notation, far from 1); a list of at most four
/// numbers reads as a tuple, `(1, 2.5, 0)` (a `Vec3`, a quaternion, a colour); other short
/// lists of plain values stay on one line. Deep or long values are cut
/// (`VALUE_MAX_DEPTH`, `VALUE_MAX_ITEMS`, `VALUE_MAX_CHARS`). The values come from a run
/// folder, which anyone can edit: names are escaped and values are code, and [`note_html`]
/// shows any HTML as text.
pub(super) fn values_markdown(values: &serde_json::Map<String, serde_json::Value>) -> String {
    let mut out = String::new();
    for (name, value) in values.iter().take(VALUE_MAX_ITEMS) {
        if !out.is_empty() {
            out.push('\n');
        }
        match inline_value(value) {
            Some(text) => out.push_str(&format!("**{}**: {}\n", escape(name), code(&text))),
            None => {
                out.push_str(&format!("**{}**\n\n", escape(name)));
                list_value(value, 0, &mut out);
            }
        }
    }
    if values.len() > VALUE_MAX_ITEMS {
        out.push_str(&format!("\n… {} more\n", values.len() - VALUE_MAX_ITEMS));
    }
    out
}

const VALUE_MAX_DEPTH: usize = 6;
const VALUE_MAX_ITEMS: usize = 32;
const VALUE_MAX_CHARS: usize = 240;
/// A list of plain values longer than this (as text) is a list, not one line.
const VALUE_INLINE_CHARS: usize = 60;

/// `value` on one line, if it reads well there: a plain value, an empty container, up to four
/// numbers as a tuple, or a short list of plain values.
fn inline_value(value: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    match value {
        Value::Array(items) if items.is_empty() => Some("[]".to_owned()),
        Value::Object(fields) if fields.is_empty() => Some("{}".to_owned()),
        Value::Array(items) if items.len() <= 4 && items.iter().all(Value::is_number) => {
            let parts: Vec<String> = items.iter().filter_map(plain).collect();
            Some(format!("({})", parts.join(", ")))
        }
        Value::Array(items) => {
            let parts: Option<Vec<String>> = items.iter().map(plain).collect();
            let text = format!("[{}]", parts?.join(", "));
            (text.chars().count() <= VALUE_INLINE_CHARS).then_some(text)
        }
        Value::Object(_) => None,
        other => plain(other),
    }
}

/// A plain value as text: a number shortened, a string quoted and cut, `true`, `null`.
fn plain(value: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    Some(match value {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => number(n),
        Value::String(s) => {
            let quoted = serde_json::to_string(s).unwrap_or_default();
            if quoted.chars().count() > VALUE_MAX_CHARS {
                quoted.chars().take(VALUE_MAX_CHARS).collect::<String>() + "…"
            } else {
                quoted
            }
        }
        Value::Array(_) | Value::Object(_) => return None,
    })
}

fn number(n: &serde_json::Number) -> String {
    if n.is_i64() || n.is_u64() {
        return n.to_string();
    }
    let Some(f) = n.as_f64().filter(|f| f.is_finite()) else {
        return n.to_string();
    };
    if f != 0.0 && (f.abs() >= 1e6 || f.abs() < 1e-3) {
        return format!("{f:.3e}");
    }
    let text = format!("{f:.3}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" {
        "0".to_owned()
    } else {
        text.to_owned()
    }
}

/// `value`'s fields or items as list lines, `depth` levels in (two spaces each).
fn list_value(value: &serde_json::Value, depth: usize, out: &mut String) {
    use serde_json::Value;
    let indent = "  ".repeat(depth);
    if depth >= VALUE_MAX_DEPTH {
        out.push_str(&format!("{indent}- …\n"));
        return;
    }
    let mut entry = |label: Option<String>, item: &Value| match (label, inline_value(item)) {
        (Some(label), Some(text)) => out.push_str(&format!("{indent}- {label}: {}\n", code(&text))),
        (None, Some(text)) => out.push_str(&format!("{indent}- {}\n", code(&text))),
        (label, None) => {
            out.push_str(&format!(
                "{indent}- {}\n",
                label.unwrap_or_else(|| "·".to_owned())
            ));
            list_value(item, depth + 1, out);
        }
    };
    let (shown, total) = match value {
        Value::Object(fields) => {
            for (key, item) in fields.iter().take(VALUE_MAX_ITEMS) {
                entry(Some(escape(key)), item);
            }
            (fields.len().min(VALUE_MAX_ITEMS), fields.len())
        }
        Value::Array(items) => {
            for (i, item) in items.iter().take(VALUE_MAX_ITEMS).enumerate() {
                entry(Some(format!("\\[{i}\\]")), item);
            }
            (items.len().min(VALUE_MAX_ITEMS), items.len())
        }
        other => {
            entry(None, other);
            (1, 1)
        }
    };
    if total > shown {
        out.push_str(&format!("{indent}- … {} more\n", total - shown));
    }
}

/// `text` as a Markdown code span: fenced by more backticks than it holds in a row, padded
/// when it starts or ends with one.
fn code(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{text}{pad}{fence}")
}

/// `text` with Markdown's punctuation escaped, so a field name is shown as written.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        if c == '\n' || c == '\r' {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Component values read as Markdown: names in bold, fields as a nested list, numbers
    /// shortened, small number lists as tuples, long lists cut, names escaped and values code.
    #[test]
    fn component_values_read_as_markdown() {
        let values = serde_json::json!({
            "Health": 0,
            "Transform": {
                "translation": [1.0, 2.5, -0.0000001],
                "rotation": [0.0, 0.70710677, 0.0, 0.70710677],
                "scale": [1.0, 1.0, 1.0],
            },
            "Enemy": {"speed": 2.5, "target": null, "state": {"Chasing": {"since": 12}}},
            "Name": "goblin `boss`",
            "Path": {"points": [[0, 0], [1, 2]], "tags": ["a", "b"]},
            "Big": 12345678.9,
            "*strong*": true,
        });
        let markdown = values_markdown(values.as_object().unwrap());
        assert_eq!(
            markdown,
            "**\\*strong\\***: `true`\n\
             \n\
             **Big**: `1.235e7`\n\
             \n\
             **Enemy**\n\
             \n\
             - speed: `2.5`\n\
             - state\n\
             \x20 - Chasing\n\
             \x20   - since: `12`\n\
             - target: `null`\n\
             \n\
             **Health**: `0`\n\
             \n\
             **Name**: ``\"goblin `boss`\"``\n\
             \n\
             **Path**\n\
             \n\
             - points\n\
             \x20 - \\[0\\]: `(0, 0)`\n\
             \x20 - \\[1\\]: `(1, 2)`\n\
             - tags: `[\"a\", \"b\"]`\n\
             \n\
             **Transform**\n\
             \n\
             - rotation: `(0, 0.707, 0, 0.707)`\n\
             - scale: `(1, 1, 1)`\n\
             - translation: `(1, 2.5, -1.000e-7)`\n"
        );
        let html = note_html(&markdown);
        assert!(html.contains("<strong>Transform</strong>"), "{html}");
        assert!(html.contains("<li>"), "{html}");
        // A long list is cut, and depth too.
        let long = serde_json::json!({"List": (0..40).collect::<Vec<i32>>()});
        let markdown = values_markdown(long.as_object().unwrap());
        assert!(markdown.contains("- … 8 more"), "{markdown}");
        let mut deep = serde_json::json!(1);
        for _ in 0..10 {
            deep = serde_json::json!({"a": deep});
        }
        let markdown = values_markdown(
            &serde_json::json!({"Deep": deep})
                .as_object()
                .unwrap()
                .clone(),
        );
        assert!(markdown.contains("- …\n"), "{markdown}");
    }
    use proptest::prelude::*;

    fn plain(html: &str) -> String {
        html.replace('\u{200B}', "")
    }

    /// Markdown's elements come out; raw HTML, images and task boxes are text; a web link
    /// is its text and destination; an entity link stays a link.
    #[test]
    fn notes_render_markdown_and_nothing_more() {
        let html = plain(&note_html(
            "# Gate\n\n**stuck** at `frame 3`\n\n- one\n- [x] done\n\n\
             <button data-on-click=\"harness:close\">x</button>\n\n\
             see <b>this</b> and ![a crate](/crate.png) \
             [the docs](https://example.com) and [barrel](entity:42)",
        ));
        assert!(
            html.starts_with("<div class=\"md\"><h1>Gate</h1>"),
            "{html}"
        );
        assert!(html.contains("<strong>stuck</strong>"), "{html}");
        assert!(html.contains("<code>frame 3</code>"), "{html}");
        assert!(html.contains("<li>[x] done</li>"), "{html}");
        assert!(!html.contains("<button"), "{html}");
        assert!(html.contains("&lt;button data-on-click="), "{html}");
        assert!(html.contains("&lt;b&gt;this&lt;/b&gt;"), "{html}");
        assert!(!html.contains("<img"), "{html}");
        assert!(html.contains("a crate"), "{html}");
        assert!(html.contains("the docs (https://example.com)"), "{html}");
        assert!(html.contains("<a href=\"entity:42\">barrel</a>"), "{html}");
        assert_eq!(html.matches("<a ").count(), 1, "{html}");
        let lines = plain(&note_html("line one\nline two"));
        assert!(
            lines.contains("<p>line one\nline two</p>"),
            "a typed line break: {lines}"
        );
    }

    #[test]
    fn entity_links_round_trip() {
        assert_eq!(entity_id("entity:4294966645"), Some(4294966645));
        assert_eq!(entity_id("entity:"), None);
        assert_eq!(entity_id("entity:-1"), None);
        assert_eq!(entity_id("entity:1 2"), None);
        assert_eq!(entity_id("https://x"), None);
        // The logs' form, typed or pasted by hand, names the same entity.
        assert_eq!(entity_id("entity:612v0"), Some(4294966683));
        assert_eq!(entity_id("entity:1224v1"), Some(8589933367));
        for bad in [
            "entity:612v",
            "entity:v0",
            "entity:612v-1",
            "entity:4294967295v0",
            "entity: 612v0",
        ] {
            assert_eq!(entity_id(bad), None, "{bad}");
        }
        let link = entity_link("crate [big]_1", 7);
        assert_eq!(link, r"[crate \[big\]\_1](entity:7)");
        assert_eq!(
            crate::record::entity_links(&format!("see {link} and `[x](entity:9)`")),
            [("crate [big]_1".to_owned(), 7)]
        );
        assert_eq!(
            crate::record::entity_links("[the crate](entity:612v0) and [x](entity:612vx)"),
            [("the crate".to_owned(), 4294966683)]
        );
    }

    proptest! {
        /// Whatever the text, the only tags are Markdown's (no tag the note wrote), every
        /// link is an entity link, and `<` from the text is escaped.
        #[test]
        fn any_note_renders_to_markdown_tags_only(text in "(?s)[ -~\\n<>\\[\\]()!#*`]{0,200}") {
            let html = note_html(&text);
            let allowed = ["div", "p", "h1", "h2", "h3", "h4", "h5", "h6", "strong", "em",
                           "del", "code", "pre", "ul", "ol", "li", "blockquote", "hr", "br",
                           "table", "thead", "tbody", "tr", "th", "td", "a"];
            let mut rest = html.as_str();
            while let Some(i) = rest.find('<') {
                rest = &rest[i + 1..];
                let name: String = rest
                    .trim_start_matches('/')
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                prop_assert!(allowed.contains(&name.as_str()), "<{} in {}", name, html);
                if name == "a" && !rest.starts_with('/') {
                    prop_assert!(rest.starts_with("a href=\"entity:"), "{}", html);
                }
            }
        }
    }
}

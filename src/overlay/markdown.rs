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

/// The entity id of an `entity:<id>` link destination.
pub(super) fn entity_id(href: &str) -> Option<u64> {
    href.strip_prefix(ENTITY_LINK)
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|id| id.parse().ok())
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

#[cfg(test)]
mod tests {
    use super::*;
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
        let link = entity_link("crate [big]_1", 7);
        assert_eq!(link, r"[crate \[big\]\_1](entity:7)");
        assert_eq!(
            crate::record::entity_links(&format!("see {link} and `[x](entity:9)`")),
            [("crate [big]_1".to_owned(), 7)]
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

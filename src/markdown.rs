//! The one shared Markdown helper. Templates print its output and nothing else unescaped.
//!
//! Text is stored exactly as typed and drawn here, on the server:
//!  * `pulldown-cmark` turns it into HTML, with GitHub-style tables, strikethrough and
//!    checklists. Raw HTML in the text is shown as plain text, never passed through.
//!  * `ammonia` then strips anything unsafe (scripts, event attributes, `javascript:` links) as a
//!    second guard.
//!  * Only after that does the helper add its own markup, in place of markers it left in the
//!    text: checkboxes, Mermaid diagrams (`<pre class="mermaid">`, drawn by the pinned Mermaid
//!    script in the browser at `securityLevel: 'strict'`) and SVG drawings, which are only ever
//!    shown as an `<img>` with a `data:` URL so the browser never runs or fetches anything from
//!    them. Nothing typed can reach the page with a class or a `data:` URL.

use std::fmt::Write;

use base64::Engine;
use pulldown_cmark::{html, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use sha2::{Digest, Sha256};

/// The largest SVG drawing shown as a picture; anything bigger shows as its text.
pub const MAX_SVG_BYTES: usize = 256 * 1024;

// Markers the helper leaves in the text for its own markup. Both are private-use characters,
// three bytes in UTF-8 like the U+FFFD they are replaced with in typed text, so byte offsets
// (and so line numbers) stay the same.
const OPEN: char = '\u{E000}';
const CLOSE: char = '\u{E001}';

/// HTML ready to print, and whether it holds a diagram (the page then loads Mermaid).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rendered {
    pub html: String,
    pub has_diagram: bool,
}

/// Where ticking a checklist item posts to. Without it, checkboxes are shown but can't be ticked.
#[derive(Debug, Clone, Copy)]
pub struct Ticks<'a> {
    pub url: &'a str,
    pub csrf_token: &'a str,
}

enum Special {
    Task { line: usize, checked: bool },
    Mermaid(String),
    Svg(String),
}

fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH
}

/// Typed text with the helper's marker characters swapped for U+FFFD, same length in bytes.
fn without_markers(text: &str) -> String {
    text.replace([OPEN, CLOSE], "\u{FFFD}")
}

fn line_of(text: &str, offset: usize) -> usize {
    text.as_bytes()[..offset.min(text.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
}

/// Renders Markdown to safe HTML.
pub fn markdown(text: &str, ticks: Option<Ticks<'_>>) -> Rendered {
    let clean = without_markers(text);
    let mut specials: Vec<Special> = Vec::new();
    let mut events: Vec<Event<'_>> = Vec::new();
    // Inside a mermaid or svg block: which one, and its text so far.
    let mut block: Option<(bool, String)> = None;

    for (event, range) in Parser::new_ext(&clean, options()).into_offset_iter() {
        if let Some((is_mermaid, body)) = block.as_mut() {
            match event {
                Event::Text(t) => body.push_str(&t),
                Event::End(TagEnd::CodeBlock) => {
                    let body = std::mem::take(body);
                    specials.push(if *is_mermaid {
                        Special::Mermaid(body)
                    } else {
                        Special::Svg(body)
                    });
                    events.push(marker(specials.len() - 1));
                    block = None;
                }
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(ref lang)))
                if matches!(fence_language(lang), "mermaid" | "svg") =>
            {
                block = Some((fence_language(lang) == "mermaid", String::new()));
            }
            Event::Html(raw) | Event::InlineHtml(raw) => events.push(Event::Text(raw)),
            Event::TaskListMarker(checked) => {
                specials.push(Special::Task {
                    line: line_of(&clean, range.start),
                    checked,
                });
                events.push(marker(specials.len() - 1));
            }
            other => events.push(other),
        }
    }

    let mut raw = String::new();
    html::push_html(&mut raw, events.into_iter());
    let safe = ammonia::Builder::default().clean(&raw).to_string();

    let mut out = Rendered {
        html: String::with_capacity(safe.len()),
        has_diagram: false,
    };
    let mut rest = safe.as_str();
    while let Some(start) = rest.find(OPEN) {
        out.html.push_str(&rest[..start]);
        let after = &rest[start + OPEN.len_utf8()..];
        let Some(end) = after.find(CLOSE) else {
            rest = after;
            continue;
        };
        if let Some(special) = after[..end]
            .parse::<usize>()
            .ok()
            .and_then(|i| specials.get(i))
        {
            match special {
                Special::Task { line, checked } => {
                    let version = line_version(clean.split('\n').nth(*line).unwrap_or_default());
                    out.html
                        .push_str(&checkbox(ticks, *line, &version, *checked));
                }
                Special::Mermaid(body) => {
                    out.has_diagram = true;
                    let _ = write!(out.html, "<pre class=\"mermaid\">{}</pre>", escape(body));
                }
                Special::Svg(body) => out.html.push_str(&svg_picture(body)),
            }
        }
        rest = &after[end + CLOSE.len_utf8()..];
    }
    out.html.push_str(rest);
    out
}

fn fence_language(info: &str) -> &str {
    info.split_whitespace().next().unwrap_or_default()
}

fn marker(index: usize) -> Event<'static> {
    Event::Text(format!("{OPEN}{index}{CLOSE}").into())
}

/// Escapes text for HTML content and attribute values.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// A checklist box. With `ticks`, changing it posts the line and its version with HTMX and
/// swaps in the box the server sends back.
pub fn checkbox(ticks: Option<Ticks<'_>>, line: usize, version: &str, checked: bool) -> String {
    let checked = if checked { " checked" } else { "" };
    match ticks {
        None => format!("<input type=\"checkbox\" disabled{checked}> "),
        Some(ticks) => {
            let vals = serde_json::json!({
                "line": line.to_string(),
                "version": version,
                "csrf_token": ticks.csrf_token,
            });
            format!(
                "<input type=\"checkbox\" aria-label=\"Done\" hx-post=\"{}\" hx-vals=\"{}\" \
                 hx-swap=\"outerHTML\"{checked}> ",
                escape(ticks.url),
                escape(&vals.to_string()),
            )
        }
    }
}

/// An SVG drawing as a picture, or as its text when it isn't a well-formed, small SVG.
fn svg_picture(body: &str) -> String {
    match checked_svg(body) {
        Some((svg, alt)) => format!(
            "<img src=\"data:image/svg+xml;base64,{}\" alt=\"{}\">",
            base64::engine::general_purpose::STANDARD.encode(svg),
            escape(&alt)
        ),
        None => format!("<pre><code>{}</code></pre>", escape(body)),
    }
}

/// The SVG to show and its alt text: it must parse as XML without a DTD, have an `<svg>` root
/// and be at most [`MAX_SVG_BYTES`]. An SVG without the SVG namespace gets it, since browsers
/// draw nothing for an image without one.
fn checked_svg(body: &str) -> Option<(String, String)> {
    if body.len() > MAX_SVG_BYTES {
        return None;
    }
    let doc = roxmltree::Document::parse_with_options(
        body,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            ..Default::default()
        },
    )
    .ok()?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return None;
    }
    let alt = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "title")
        .and_then(|t| t.text())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or("Drawing")
        .to_string();
    let svg = match root.tag_name().namespace() {
        Some("http://www.w3.org/2000/svg") => body.to_string(),
        Some(_) => return None,
        None => {
            let at = root.range().start + "<svg".len();
            format!(
                "{} xmlns=\"http://www.w3.org/2000/svg\"{}",
                &body[..at],
                &body[at..]
            )
        }
    };
    Some((svg, alt))
}

/// A short fingerprint of one line, so a tick is refused if the line changed meanwhile.
pub fn line_version(line: &str) -> String {
    Sha256::digest(line.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Why a tick was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TickError {
    /// That line isn't a checklist item.
    NotATask,
    /// Someone changed the line since the page was drawn.
    Changed,
}

/// Flips `[ ]` and `[x]` on checklist line `line` (counted from 0). Returns the new text and
/// whether the item is now ticked.
pub fn toggle_task(text: &str, line: usize, version: &str) -> Result<(String, bool), TickError> {
    let clean = without_markers(text);
    let is_task = Parser::new_ext(&clean, options())
        .into_offset_iter()
        .any(|(event, range)| {
            matches!(event, Event::TaskListMarker(_)) && line_of(&clean, range.start) == line
        });
    if !is_task {
        return Err(TickError::NotATask);
    }
    let mut lines: Vec<&str> = text.split('\n').collect();
    let current = *lines.get(line).ok_or(TickError::NotATask)?;
    if line_version(&without_markers(current)) != version {
        return Err(TickError::Changed);
    }
    let open = current.find('[').ok_or(TickError::NotATask)?;
    let mark = current.as_bytes().get(open + 1).copied();
    let (replacement, now_checked) = match mark {
        Some(b' ') => ("[x]", true),
        Some(b'x' | b'X') => ("[ ]", false),
        _ => return Err(TickError::NotATask),
    };
    let flipped = format!(
        "{}{}{}",
        &current[..open],
        replacement,
        &current[open + 3..]
    );
    lines[line] = &flipped;
    Ok((lines.join("\n"), now_checked))
}

/// The version of line `line` (counted from 0), as `markdown()` puts on its checkbox.
pub fn version_of_line(text: &str, line: usize) -> String {
    line_version(&without_markers(
        text.split('\n').nth(line).unwrap_or_default(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn html(text: &str) -> String {
        markdown(text, None).html
    }

    #[test]
    fn plain_markdown_becomes_html() {
        let out = html("# Title\n\nSome **bold** and a [link](https://example.com).");
        assert!(out.contains("<h1>Title</h1>"));
        assert!(out.contains("<strong>bold</strong>"));
        assert!(out.contains("href=\"https://example.com\""));
        assert!(out.contains("rel=\"noopener noreferrer\""));
    }

    #[test]
    fn tables_and_strikethrough_work() {
        let out = html("| a | b |\n|---|---|\n| 1 | 2 |\n\n~~gone~~");
        assert!(out.contains("<table>"));
        assert!(out.contains("<td>1</td>"));
        assert!(out.contains("<del>gone</del>"));
    }

    #[test]
    fn raw_html_shows_as_text() {
        let out = html("<script>alert(1)</script>\n\nhi <b onclick=\"x()\">there</b>");
        assert!(!out.contains("<script"));
        assert!(!out.contains("<b "));
        assert!(out.contains("&lt;script&gt;"));
        assert!(out.contains("&lt;b onclick"));
    }

    #[test]
    fn javascript_links_are_dropped() {
        let out = html("[click](javascript:alert(1)) and ![x](javascript:alert(2))");
        assert!(!out.contains("javascript:"));
    }

    #[test]
    fn data_urls_typed_in_the_text_never_reach_the_page() {
        let out = html("![x](data:image/svg+xml;base64,PHN2Zz4=)");
        assert!(!out.contains("data:"));
    }

    #[test]
    fn checklists_show_disabled_boxes_without_ticks() {
        let out = html("- [ ] buy rice\n- [x] book room");
        assert_eq!(out.matches("<input type=\"checkbox\" disabled>").count(), 1);
        assert_eq!(
            out.matches("<input type=\"checkbox\" disabled checked>")
                .count(),
            1
        );
        assert!(out.contains("buy rice"));
    }

    #[test]
    fn checklists_with_ticks_post_the_line_and_its_version() {
        let text = "Intro\n\n- [ ] buy rice\n- [x] book room";
        let out = markdown(
            text,
            Some(Ticks {
                url: "/admin/roles/1/tick",
                csrf_token: "tok",
            }),
        )
        .html;
        assert!(out.contains("hx-post=\"/admin/roles/1/tick\""));
        assert!(out.contains(&format!(
            "&quot;version&quot;:&quot;{}&quot;",
            version_of_line(text, 2)
        )));
        assert!(out.contains("&quot;line&quot;:&quot;2&quot;"));
        assert!(out.contains("&quot;line&quot;:&quot;3&quot;"));
        assert!(out.contains("&quot;csrf_token&quot;:&quot;tok&quot;"));
    }

    #[test]
    fn markers_typed_in_the_text_do_nothing() {
        let out = markdown("a \u{E000}0\u{E001} b\n\n```mermaid\ngraph TD\n```", None);
        assert!(!out.html.contains('\u{E000}'));
        assert_eq!(out.html.matches("class=\"mermaid\"").count(), 1);
    }

    #[test]
    fn mermaid_blocks_become_escaped_diagram_text() {
        let out = markdown(
            "```mermaid\ngraph TD\n  A[\"<img src=x onerror=alert(1)>\"] --> B\n```",
            None,
        );
        assert!(out.has_diagram);
        assert!(out.html.starts_with("<pre class=\"mermaid\">graph TD"));
        assert!(out.html.contains("&lt;img src=x onerror=alert(1)&gt;"));
        assert!(!out.html.contains("<img"));
    }

    #[test]
    fn text_without_a_diagram_says_so() {
        assert!(!markdown("```rust\nfn main() {}\n```", None).has_diagram);
    }

    #[test]
    fn a_class_typed_in_the_text_is_stripped() {
        let out = html("```mermaid-ish\nx\n```\n\n<pre class=\"mermaid\">x</pre>");
        assert!(!out.contains("<pre class"));
        assert!(out.contains("&lt;pre class"));
    }

    #[test]
    fn svg_blocks_become_pictures_with_alt_text() {
        let out = html("```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\"><title>Floor plan</title><rect width=\"5\" height=\"5\"/></svg>\n```");
        assert!(out.starts_with("<img src=\"data:image/svg+xml;base64,"));
        assert!(out.contains("alt=\"Floor plan\""));
        assert!(!out.contains("<svg"));
    }

    #[test]
    fn an_svg_without_its_namespace_gets_one() {
        let (svg, alt) = checked_svg("<svg width=\"2\"><circle r=\"1\"/></svg>").unwrap();
        assert_eq!(
            svg,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"2\"><circle r=\"1\"/></svg>"
        );
        assert_eq!(alt, "Drawing");
    }

    #[test]
    fn an_svg_with_a_script_is_still_only_a_picture() {
        let out = html("```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>\n```");
        assert!(out.starts_with("<img src=\"data:image/svg+xml;base64,"));
        assert!(!out.contains("<script"));
    }

    #[test]
    fn bad_svg_shows_as_code() {
        for bad in [
            "<svg><unclosed></svg>",
            "<html><body/></html>",
            "<!DOCTYPE svg [<!ENTITY x \"y\">]><svg>&x;</svg>",
            "<svg xmlns=\"http://example.com/not-svg\"/>",
        ] {
            let out = html(&format!("```svg\n{bad}\n```"));
            assert!(out.starts_with("<pre><code>"), "{bad} -> {out}");
            assert!(!out.contains("<img"));
        }
    }

    #[test]
    fn huge_svg_shows_as_code() {
        let big = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\"><desc>{}</desc></svg>",
            "a".repeat(MAX_SVG_BYTES)
        );
        assert!(checked_svg(&big).is_none());
    }

    #[test]
    fn alt_text_is_escaped() {
        let out = html(
            "```svg\n<svg xmlns=\"http://www.w3.org/2000/svg\"><title>a\"b&lt;c</title></svg>\n```",
        );
        assert!(out.contains("alt=\"a&quot;b&lt;c\""));
    }

    #[test]
    fn toggle_ticks_and_unticks_one_line() {
        let text = "Shopping\n\n- [ ] rice\n- [x] beans\n  * [ ] nested";
        let (ticked, now) = toggle_task(text, 2, &version_of_line(text, 2)).unwrap();
        assert!(now);
        assert_eq!(
            ticked,
            "Shopping\n\n- [x] rice\n- [x] beans\n  * [ ] nested"
        );
        let (unticked, now) = toggle_task(&ticked, 3, &version_of_line(&ticked, 3)).unwrap();
        assert!(!now);
        assert_eq!(
            unticked,
            "Shopping\n\n- [x] rice\n- [ ] beans\n  * [ ] nested"
        );
        let (nested, now) = toggle_task(text, 4, &version_of_line(text, 4)).unwrap();
        assert!(now);
        assert!(nested.ends_with("  * [x] nested"));
    }

    #[test]
    fn toggle_keeps_windows_line_endings() {
        let text = "- [ ] a\r\n- [ ] b\r\n";
        let (out, _) = toggle_task(text, 1, &version_of_line(text, 1)).unwrap();
        assert_eq!(out, "- [ ] a\r\n- [x] b\r\n");
    }

    #[test]
    fn toggle_refuses_a_changed_line() {
        let text = "- [ ] rice";
        assert_eq!(
            toggle_task(text, 0, &line_version("- [ ] beans")),
            Err(TickError::Changed)
        );
    }

    #[test]
    fn toggle_refuses_lines_that_are_not_tasks() {
        let text = "Title [ ] not a task\n\n```\n- [ ] in code\n```\n- plain item";
        for line in 0..6 {
            assert_eq!(
                toggle_task(text, line, &version_of_line(text, line)),
                Err(TickError::NotATask),
                "line {line}"
            );
        }
        assert_eq!(toggle_task(text, 99, "x"), Err(TickError::NotATask));
    }
}

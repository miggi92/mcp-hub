//! Release notes as data the WebView can show (ADR-0059).
//!
//! An update's notes come from its release, which is not signed: they are
//! text from the network. They are parsed here into a tree of a few allowed
//! elements, as the help is at build time (ADR-0054), and the WebView makes a
//! Vue element of each node, never HTML. Raw HTML, images and any link but an
//! `https` one do not survive: HTML and images are dropped, and the text of
//! such a link stays as text.

use std::collections::BTreeMap;

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::Serialize;

/// How much of the notes is parsed. A release body is a few KiB; more is cut
/// at a character boundary, so a large body cannot stall the WebView.
pub const MAX_BYTES: usize = 64 * 1024;

/// A node: text, or an allowed element with its attributes and children.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Node {
    Text(String),
    Element(Element),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Element {
    /// One of the tags the WebView's renderer allows.
    pub tag: &'static str,
    /// Only `href` on `a`, `start` on `ol` and `align` on table cells.
    pub attrs: BTreeMap<String, String>,
    pub children: Vec<Node>,
}

impl Element {
    fn new(tag: &'static str) -> Self {
        Self {
            tag,
            attrs: BTreeMap::new(),
            children: Vec::new(),
        }
    }
}

/// Parse `markdown` into nodes. Headings are lowered so the notes sit under
/// the card's own title: `#` and `##` become `h3`, the rest `h4`.
pub fn nodes(markdown: &str) -> Vec<Node> {
    let mut text = markdown;
    if text.len() > MAX_BYTES {
        let mut end = MAX_BYTES;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text = &text[..end];
    }
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let mut tree = Tree::default();
    for event in Parser::new_ext(text, options) {
        tree.event(event);
    }
    tree.finish()
}

/// The elements being built, innermost last. `None` stands for a dropped
/// element whose children go to its parent: a link that is not `https`, an
/// image's alt text, a tag the renderer does not know.
#[derive(Default)]
struct Tree {
    root: Vec<Node>,
    open: Vec<Option<Element>>,
    table_head: bool,
    alignments: Vec<pulldown_cmark::Alignment>,
    cell: usize,
}

impl Tree {
    fn push(&mut self, node: Node) {
        let target = self
            .open
            .iter_mut()
            .rev()
            .find_map(Option::as_mut)
            .map_or(&mut self.root, |e| &mut e.children);
        // Adjacent text is one string, as the renderer expects.
        if let (Node::Text(new), Some(Node::Text(last))) = (&node, target.last_mut()) {
            last.push_str(new);
            return;
        }
        target.push(node);
    }

    fn open(&mut self, element: Option<Element>) {
        self.open.push(element);
    }

    fn close(&mut self) {
        if let Some(Some(element)) = self.open.pop() {
            self.push(Node::Element(element));
        }
    }

    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => {
                let element = self.start(tag);
                self.open(element);
            }
            Event::End(TagEnd::TableHead) => {
                self.table_head = false;
                // The header row, which pulldown-cmark gives without a `tr`,
                // and the `thead` around it.
                self.close();
                self.close();
            }
            Event::End(TagEnd::CodeBlock) => {
                // `code`, and the `pre` around it.
                self.close();
                self.close();
            }
            Event::End(_) => self.close(),
            Event::Text(text) => self.push(Node::Text(text.into_string())),
            Event::Code(code) => {
                let mut element = Element::new("code");
                element.children.push(Node::Text(code.into_string()));
                self.push(Node::Element(element));
            }
            Event::SoftBreak => self.push(Node::Text(" ".to_owned())),
            Event::HardBreak => self.push(Node::Element(Element::new("br"))),
            Event::Rule => self.push(Node::Element(Element::new("hr"))),
            // Raw HTML is never shown, not even as text: it is markup the
            // notes did not mean the reader to see.
            Event::Html(_) | Event::InlineHtml(_) => {}
            Event::FootnoteReference(_)
            | Event::TaskListMarker(_)
            | Event::InlineMath(_)
            | Event::DisplayMath(_) => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) -> Option<Element> {
        let element = match tag {
            Tag::Paragraph => Element::new("p"),
            Tag::Heading { level, .. } => Element::new(match level {
                HeadingLevel::H1 | HeadingLevel::H2 => "h3",
                _ => "h4",
            }),
            Tag::BlockQuote(_) => Element::new("blockquote"),
            Tag::CodeBlock(_) => {
                // pre > code, as the help has it; the language is not used.
                self.open(Some(Element::new("pre")));
                Element::new("code")
            }
            Tag::List(Some(start)) => {
                let mut list = Element::new("ol");
                if start != 1 {
                    list.attrs.insert("start".to_owned(), start.to_string());
                }
                list
            }
            Tag::List(None) => Element::new("ul"),
            Tag::Item => Element::new("li"),
            Tag::Emphasis => Element::new("em"),
            Tag::Strong => Element::new("strong"),
            Tag::Strikethrough => Element::new("del"),
            Tag::Link { dest_url, .. } => {
                if !is_https(&dest_url) {
                    return None;
                }
                let mut link = Element::new("a");
                link.attrs.insert("href".to_owned(), dest_url.into_string());
                link
            }
            Tag::Table(alignments) => {
                self.alignments = alignments;
                Element::new("table")
            }
            Tag::TableHead => {
                self.table_head = true;
                self.cell = 0;
                self.open(Some(Element::new("thead")));
                Element::new("tr")
            }
            Tag::TableRow => {
                self.cell = 0;
                Element::new("tr")
            }
            Tag::TableCell => {
                let mut cell = Element::new(if self.table_head { "th" } else { "td" });
                let align = match self.alignments.get(self.cell) {
                    Some(pulldown_cmark::Alignment::Left) => Some("left"),
                    Some(pulldown_cmark::Alignment::Center) => Some("center"),
                    Some(pulldown_cmark::Alignment::Right) => Some("right"),
                    _ => None,
                };
                if let Some(align) = align {
                    cell.attrs.insert("align".to_owned(), align.to_owned());
                }
                self.cell += 1;
                cell
            }
            // An image shows its alt text; anything else keeps its text only.
            _ => return None,
        };
        Some(element)
    }

    fn finish(mut self) -> Vec<Node> {
        while !self.open.is_empty() {
            self.close();
        }
        self.root
    }
}

fn is_https(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| u.scheme() == "https" && u.host().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Node {
        Node::Text(s.to_owned())
    }

    fn el(tag: &'static str, children: Vec<Node>) -> Node {
        Node::Element(Element {
            tag,
            attrs: BTreeMap::new(),
            children,
        })
    }

    #[test]
    fn headings_paragraphs_lists_and_emphasis() {
        let parsed = nodes("## Safer\nA **bold** and *soft*\nline.\n\n- one\n- `two`\n");
        assert_eq!(
            parsed,
            vec![
                el("h3", vec![text("Safer")]),
                el(
                    "p",
                    vec![
                        text("A "),
                        el("strong", vec![text("bold")]),
                        text(" and "),
                        el("em", vec![text("soft")]),
                        text(" line."),
                    ]
                ),
                el(
                    "ul",
                    vec![
                        el("li", vec![text("one")]),
                        el("li", vec![el("code", vec![text("two")])]),
                    ]
                ),
            ]
        );
    }

    #[test]
    fn html_images_and_links_that_are_not_https_do_not_survive() {
        let parsed = nodes(
            "<script>alert(1)</script>\n\nSee <b>this</b> [page](javascript:alert(1)), \
             [plain](http://example.com) and ![a picture](https://example.com/x.png) \
             and [the release](https://github.com/miggi92/mcp-hub/releases).",
        );
        let shown = serde_json::to_string(&parsed).unwrap();
        assert!(
            !shown.contains("script") && !shown.contains("alert"),
            "{shown}"
        );
        assert!(
            !shown.contains("javascript") && !shown.contains("http://"),
            "{shown}"
        );
        assert!(
            !shown.contains("x.png") && !shown.contains("\"b\""),
            "{shown}"
        );
        assert!(
            shown.contains("page") && shown.contains("plain") && shown.contains("a picture"),
            "{shown}"
        );
        assert!(
            shown.contains(r#""href":"https://github.com/miggi92/mcp-hub/releases""#),
            "{shown}"
        );
    }

    #[test]
    fn code_blocks_tables_and_ordered_lists() {
        let parsed =
            nodes("```sh\nrun it\n```\n\n3. three\n4. four\n\n| a | b |\n|:-|-:|\n| 1 | 2 |\n");
        let shown = serde_json::to_string(&parsed).unwrap();
        assert!(
            shown.starts_with(r#"[{"tag":"pre","attrs":{},"children":[{"tag":"code""#),
            "{shown}"
        );
        assert!(
            shown.contains(r#"{"tag":"ol","attrs":{"start":"3"}"#),
            "{shown}"
        );
        assert!(
            shown.contains(r#"{"tag":"thead","attrs":{},"children":[{"tag":"tr""#),
            "{shown}"
        );
        assert!(
            shown.contains(r#"{"tag":"th","attrs":{"align":"left"},"children":["a"]}"#),
            "{shown}"
        );
        assert!(
            shown.contains(r#"{"tag":"td","attrs":{"align":"right"},"children":["2"]}"#),
            "{shown}"
        );
    }

    #[test]
    fn long_notes_are_cut_at_a_character_boundary() {
        let long = "ä".repeat(MAX_BYTES);
        let parsed = nodes(&long);
        let Node::Element(p) = &parsed[0] else {
            panic!()
        };
        let Node::Text(t) = &p.children[0] else {
            panic!()
        };
        assert_eq!(t.len(), MAX_BYTES);
    }
}

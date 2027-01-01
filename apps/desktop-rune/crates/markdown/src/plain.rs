//! A message without its looks: as plain text for the clipboard, or only what it links to.

use rune_kit::markdown::{Block, Inline, parse};

use crate::document::{Doc, Part};
use crate::formats;
use crate::inline::Rules;
use crate::links::{self, Target};

/// The words of `markdown` without its marks: links keep their text, lists their bullets, code
/// and diagrams their source, and tables their columns.
pub fn plain_text(markdown: &str) -> String {
    plain(markdown, None)
}

/// Read the first paragraph with the same rules for code and emoji as an expanded comment.
pub fn comment_preview(markdown: &str, provider: &str) -> String {
    let first = markdown.trim_start_matches(['\n', '\r']).split("\n\n").next().unwrap_or_default();
    let page = crate::Page::new(provider, "", "");
    plain(first, Some(page)).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn read(markdown: &str, page: Option<crate::Page<'_>>) -> Doc {
    let mut doc = Doc::default();
    let rules = Rules {
        math: false,
        files: false,
        root: None,
        folder: None,
        threads: &|_| None,
        page,
        ahead: "",
    };
    doc.update(markdown, false, &rules, 0);
    doc
}

fn plain(markdown: &str, page: Option<crate::Page<'_>>) -> String {
    let doc = read(markdown, page);
    let mut out = Vec::new();
    parts(&doc.parts, &mut out);
    for (number, name) in (1..).zip(&doc.found.notes) {
        if let Some((_, note)) = doc.notes.iter().find(|(note, _)| note == name) {
            out.push(format!("{number}. {}", blocks(parse(note.as_str()))));
        }
    }
    out.join("\n\n")
}

fn parts(parts_of: &[Part], out: &mut Vec<String>) {
    for part in parts_of {
        match part {
            Part::Text(piece) => out.push(blocks(parse(piece.text.as_str()))),
            Part::Details(details) => {
                out.push(blocks(parse(details.summary.as_str())));
                parts(&details.body, out);
            }
            Part::Alert(alert) => parts(&alert.body, out),
            Part::Attached(attached) => out.push(attached.url.clone()),
        }
    }
    out.retain(|text| !text.is_empty());
}

fn blocks(all: Vec<Block>) -> String {
    all.into_iter().map(block).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n\n")
}

fn words(inline: &Inline) -> String {
    formats::written(inline, 0..inline.text.len()).trim().to_owned()
}

fn block(block: Block) -> String {
    match block {
        Block::Para(inline) | Block::Heading(_, inline) => words(&inline),
        Block::Code(code) | Block::Diff(code) | Block::Mermaid(code) => code.trim_end().to_owned(),
        Block::List { start, items } => {
            let mark = |index: usize| match start {
                Some(first) => format!("{}. ", first as usize + index),
                None => "- ".to_owned(),
            };
            let item = |(index, item): (usize, Vec<Block>)| {
                let mark = mark(index);
                let inner = item.into_iter().map(self::block).collect::<Vec<_>>().join("\n");
                format!("{mark}{}", inner.replace('\n', &format!("\n{}", " ".repeat(mark.len()))))
            };
            items.into_iter().enumerate().map(item).collect::<Vec<_>>().join("\n")
        }
        Block::Quote(inner) => blocks(inner),
        Block::Rule => "---".to_owned(),
        Block::Table(table) => formats::plain(&table),
        Block::Image { alt, .. } => alt,
    }
}

/// A web address a message links to, and the words it is under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebLink {
    pub url: String,
    pub words: String,
}

/// The web pages a message links to, in reading order. Addresses in code and those of the pictures
/// it shows are not links.
pub fn web_links(markdown: &str) -> Vec<WebLink> {
    // Reading a message costs far more than this, and most have no address. One can also be written
    // in character codes, as `https:&#47;&#47;`.
    if !["://", "www.", "&#"].iter().any(|sign| markdown.contains(sign)) {
        return Vec::new();
    }
    let doc = read(markdown, None);
    let mut found = Vec::new();
    part_links(&doc, &doc.parts, &mut found);
    for name in &doc.found.notes {
        if let Some((_, note)) = doc.notes.iter().find(|(note, _)| note == name) {
            block_links(&doc, &parse(note.as_str()), &mut found);
        }
    }
    found
}

fn part_links(doc: &Doc, parts: &[Part], out: &mut Vec<WebLink>) {
    for part in parts {
        match part {
            Part::Text(piece) => block_links(doc, &parse(piece.text.as_str()), out),
            Part::Details(details) => {
                block_links(doc, &parse(details.summary.as_str()), out);
                part_links(doc, &details.body, out);
            }
            Part::Alert(alert) => part_links(doc, &alert.body, out),
            Part::Attached(_) => {}
        }
    }
}

fn block_links(doc: &Doc, blocks: &[Block], out: &mut Vec<WebLink>) {
    for block in blocks {
        match block {
            Block::Para(inline) | Block::Heading(_, inline) => inline_links(doc, inline, out),
            Block::List { items, .. } => items.iter().for_each(|item| block_links(doc, item, out)),
            Block::Quote(inner) => block_links(doc, inner, out),
            Block::Table(table) => {
                let cells = table.head.iter().chain(table.rows.iter().flatten());
                cells.for_each(|cell| inline_links(doc, cell, out));
            }
            Block::Image { src, alt, .. } => picture_link(doc, src, alt, out),
            Block::Code(_) | Block::Diff(_) | Block::Mermaid(_) | Block::Rule => {}
        }
    }
}

fn inline_links(doc: &Doc, inline: &Inline, out: &mut Vec<WebLink>) {
    for (start, end, href) in &inline.links {
        let words = formats::written(inline, *start..*end);
        match links::target(href) {
            Target::Web(url) => push_web(url, words, out),
            Target::Image(source) => picture_link(doc, &source, &words, out),
            _ => {}
        }
    }
}

/// A picture counts only for the page it is a link to.
fn picture_link(doc: &Doc, source: &str, alt: &str, out: &mut Vec<WebLink>) {
    let href = doc.found.image_links.get(source).and_then(|href| links::destination(href));
    if let Some(href) = href {
        push_web(href, alt.to_owned(), out);
    }
}

fn push_web(url: String, words: String, out: &mut Vec<WebLink>) {
    if links::web_host(&url).is_some() {
        out.push(WebLink { url, words });
    }
}

#[cfg(test)]
mod tests {
    use super::{WebLink, plain_text, web_links};

    #[test]
    fn only_what_chat_renders_as_a_web_link_counts() {
        let source = "Read [the **report**](https://a.dev/r) or https://b.dev/x, not \
                      `https://code.dev` or [a file](src/main.rs) or [mail](mailto:a@b.dev).\n\n\
                      ```sh\ncurl https://fence.dev\n```\n\n\
                      ![shot](https://img.dev/a.png)\n\n\
                      [![badge](https://img.dev/b.png)](https://linked.dev)\n\n\
                      - > [nested](http://c.dev)\n\n\
                      | page |\n|---|\n| [cell](https://d.dev) |\n";
        let found: Vec<_> = web_links(source).into_iter().map(|it| (it.url, it.words)).collect();
        let expected = [
            ("https://a.dev/r", "the report"),
            ("https://b.dev/x", "https://b.dev/x"),
            ("https://linked.dev", "badge"),
            ("http://c.dev", "nested"),
            ("https://d.dev", "cell"),
        ];
        assert_eq!(found, expected.map(|(url, words)| (url.to_owned(), words.to_owned())));
        for (source, url) in [
            ("[Docs](HTTPS://a.dev/Path)", "HTTPS://a.dev/Path"),
            ("<a href=\"https:&#47;&#47;a.dev\">Docs</a>", "https://a.dev"),
        ] {
            assert_eq!(web_links(source), [WebLink { url: url.into(), words: "Docs".into() }]);
        }
    }

    #[test]
    fn marks_go_and_structure_stays() {
        let source = "# Title\n\nSee [docs](https://a.dev) and `src/main.rs:4`, **now**.\n\n\
                      - one\n  - two\n- three\n\n```rs\nlet a = 1;\n```\n\n| a | b |\n|---|--:|\n| 1 | 22 |\n";
        let expected = "Title\n\nSee docs and src/main.rs:4, now.\n\n- one\n  - two\n- three\n\n\
                        let a = 1;\n\na   b\n-  --\n1  22";
        assert_eq!(plain_text(source), expected);
    }
}

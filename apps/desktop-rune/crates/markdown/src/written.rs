//! The pictures and videos of a message, without drawing it.

use rune_kit::markdown::{Block, Inline, parse};
use t3_core::intent::PictureSource;
use t3_core::{App, ThreadRef};

use crate::document::{Doc, Part};
use crate::inline::Rules;
use crate::links::{self, Target};
use crate::open;

/// A picture drawn in a message, or a picture or video it links to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrittenMedia {
    pub from: PictureSource,
    pub name: String,
    pub video: bool,
}

/// What of `text` a press opens over the whole window, in reading order.
pub fn written_media(app: &App, thread: &ThreadRef, text: &str) -> Vec<WrittenMedia> {
    let lower = text.to_ascii_lowercase();
    // Most messages have neither, and reading every one would be slow in a long thread.
    let mut marks = ["![", "<img"].iter().chain(&links::VIDEOS).chain(&links::IMAGES);
    if !marks.any(|mark| lower.contains(mark)) {
        return Vec::new();
    }
    let root = open::root(app, Some(thread));
    let root = root.as_deref();
    let rules = Rules {
        math: false,
        files: true,
        root,
        folder: None,
        threads: &|_| None,
        page: None,
        ahead: "",
    };
    let mut doc = Doc::default();
    doc.update(text, false, &rules, 0);
    let mut reader = Reader { app, thread, root, doc: &doc, shown: Vec::new() };
    reader.parts(&doc.parts);
    reader.shown
}

struct Reader<'a> {
    app: &'a App,
    thread: &'a ThreadRef,
    root: Option<&'a str>,
    doc: &'a Doc,
    shown: Vec<WrittenMedia>,
}

impl Reader<'_> {
    fn parts(&mut self, parts: &[Part]) {
        for part in parts {
            match part {
                Part::Text(piece) => self.blocks(&parse(piece.text.as_str())),
                Part::Details(details) => self.parts(&details.body),
                Part::Alert(alert) => self.parts(&alert.body),
                Part::Attached(_) => {}
            }
        }
    }

    fn blocks(&mut self, blocks: &[Block]) {
        for block in blocks {
            match block {
                Block::Para(line) | Block::Heading(_, line) => self.links(line),
                Block::List { items, .. } => items.iter().for_each(|item| self.blocks(item)),
                Block::Quote(inner) => self.blocks(inner),
                Block::Table(table) => {
                    let cells = table.head.iter().chain(table.rows.iter().flatten());
                    cells.for_each(|cell| self.links(cell));
                }
                Block::Image { src, alt, .. } => {
                    // A still that links to its video, or to a larger picture, opens that.
                    let link = self.doc.found.image_links.get(src);
                    let link = link.and_then(|href| links::destination(href));
                    if !link.is_some_and(|href| self.linked(&href)) {
                        self.picture(src, alt);
                    }
                }
                Block::Code(_) | Block::Diff(_) | Block::Mermaid(_) | Block::Rule => {}
            }
        }
    }

    fn links(&mut self, line: &Inline) {
        for (.., href) in &line.links {
            if let Target::Image(source) = links::target(href) {
                self.picture(&source, "");
            } else {
                self.linked(href);
            }
        }
    }

    fn picture(&mut self, source: &str, alt: &str) {
        if let Some(from) = links::image_source(source, self.root) {
            let name = open::picture_name(&from, alt);
            self.shown.push(WrittenMedia { from, name, video: false });
        }
    }

    /// False for a link that leads to anything but a picture or video.
    fn linked(&mut self, href: &str) -> bool {
        let found = match links::target(href) {
            // `/tmp/*.mp4` reads as a path but is no file.
            Target::File(file) | Target::NamedFile(file) if !file.path.contains('*') => {
                open::media_file(&file.path, self.root)
            }
            Target::Web(url) => {
                open::web_video(self.app, Some(self.thread), &url).map(|from| (from, true))
            }
            _ => None,
        };
        let Some((from, video)) = found else { return false };
        self.shown.push(WrittenMedia { name: from.file_name(), from, video });
        true
    }
}

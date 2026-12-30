//! Draws a message.

use std::cell::{Cell, OnceCell};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::ops::Range;
use std::rc::Rc;

use rune::{
    Color, Cx, El, GrowthSpec, LinkPaint, PointerPress, Span, Spring, TextStyle, Transition, Tx,
    col, el, growth, row, text,
};
use rune_kit::markdown::{
    Dialect, Highlight, Markdown, MarkdownStyle, MissingImage, StreamSourceKey,
};
use rune_kit::{ScrollBar, ScrollBarStyle};
use t3_core::theme::Colors;
use t3_core::{App, ThreadRef, motion};
use t3_prefs::client::settings;
use t3_prefs::t;
use t3_thread_find::Marks;
use t3_ui::{Icon, font};

use crate::attached::{self, Attached, Video, VideoPlayer};
use crate::document::{self, Alert, AlertKind, Details, Doc, Part, Piece};
use crate::inline::{Rules, escape};
use crate::links::{self, Target, ThreadLink};
use crate::media::{Media, icon_key, want};
use crate::page::Page;
use crate::state::{Choices, Message, State, TableMenu, choose};
use crate::style::{BODY, GAP, HEADING_ROOM, NOTE, style};
use crate::{chips, code, open, table};

/// Footnotes are numbered from here, past any run of Markdown.
pub const NOTES: usize = 1 << 19;
/// A picture on its own has no code or tables to number.
const PICTURE: usize = NOTES - 1;
/// Past this many parts, the ones off screen are left out of layout.
const LONG: usize = 8;

type Found = Vec<(Vec<Range<usize>>, Highlight)>;

/// What the parts of a message that outlive the call to draw it need.
pub struct Look {
    pub key: Rc<str>,
    pub colors: Colors,
    pub thread: Option<ThreadRef>,
    pub can_run: bool,
    pub message: bool,
    pub choices: Rc<Choices>,
    pub media: Rc<Media>,
    picture_prefix: String,
    /// Links that show without an icon.
    pub references: Rc<HashSet<String>>,
    pub words: Rc<Words>,
    /// Changes with anything here that shows.
    version: u64,
}

#[derive(Hash)]
pub struct Words {
    pub run: String,
    pub wrap: String,
    pub unwrap: String,
    pub copy: String,
    pub copied: String,
    pub picture: String,
    pub fold: String,
    pub unfold: String,
    pub code: String,
    pub diagram: String,
    pub enlarge: String,
    pub table: String,
}

impl Words {
    pub(crate) fn new(app: &App) -> Self {
        Self {
            run: t!(app, "Run in terminal"),
            wrap: t!(app, "Wrap lines"),
            unwrap: t!(app, "Disable line wrap"),
            copy: t!(app, "Copy code"),
            copied: t!(app, "Copied"),
            picture: t!(app, "Copy as PNG"),
            fold: t!(app, "Collapse"),
            unfold: t!(app, "Expand"),
            code: t!(app, "Show code"),
            diagram: t!(app, "Show diagram"),
            enlarge: t!(app, "Mermaid diagram"),
            table: t!(app, "Copy table"),
        }
    }
}

impl Look {
    pub fn picture_key(&self, source: &str) -> String {
        format!("{}{source}", self.picture_prefix)
    }
}

pub(crate) fn hash(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn picture_prefix(page: Option<Page<'_>>, thread: Option<&ThreadRef>) -> String {
    // A signed picture is private to its page, even if a chat uses the same URL.
    match (page, thread) {
        (Some(page), _) => page.picture_prefix(),
        (_, Some(thread)) => format!("{} {} ", thread.environment, thread.thread),
        _ => String::new(),
    }
}

fn format_memo_id(buf: &mut [u8; 48], id: u64, number: usize) -> &str {
    let mut cur = std::io::Cursor::new(&mut buf[..]);
    let _ = write!(cur, "{id}-{number}");
    let len = cur.position() as usize;
    std::str::from_utf8(&buf[..len]).unwrap_or_default()
}

/// Finds a thread for a link: where the link says, else beside this one, else wherever only one
/// server has it.
fn find_thread(
    app: &App,
    own: Option<&ThreadRef>,
    link: &ThreadLink,
) -> Option<(ThreadRef, String)> {
    let store = app.try_get::<t3_store::Store>()?;
    let at = |environment: &str| ThreadRef {
        environment: environment.into(),
        thread: link.thread.as_str().into(),
    };
    let title = |thread: ThreadRef| {
        let title = store.thread(&thread)?.title.to_string();
        Some((thread, title))
    };
    if let Some(environment) = &link.environment {
        return title(at(environment));
    }
    if let Some(found) = own.and_then(|own| title(at(&own.environment))) {
        return Some(found);
    }
    let mut found = app.environments.keys().filter_map(|environment| title(at(environment)));
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

fn media_state(
    app: &App,
    state: &State,
    doc: &Doc,
    root: Option<&str>,
    thread: Option<&ThreadRef>,
    page: Option<Page<'_>>,
) -> (u64, Option<String>) {
    let mut media_hash = DefaultHasher::new();
    let mut has_media = false;
    for host in &doc.found.hosts {
        if links::code_host(host).is_none() {
            has_media = true;
            state.media.want_icon(host);
            state.media.key_state(&icon_key(host)).hash(&mut media_hash);
        }
    }
    let prefix = (!doc.found.images.is_empty()).then(|| picture_prefix(page, thread));
    if let Some(prefix) = &prefix {
        has_media = true;
        for source in &doc.found.images {
            let picture_key = format!("{prefix}{source}");
            want(app, picture_key.clone(), source, root, thread, page.as_ref());
            state.media.key_state(&picture_key).hash(&mut media_hash);
        }
    }
    (if has_media { media_hash.finish() } else { 0 }, prefix)
}

fn around_key(version: u64, doc: &Doc, state: &State, width: Option<f32>) -> u64 {
    let formulas = if doc.found.has_math { state.formulas } else { 0 };
    hash((version, formulas, width.map(f32::to_bits)))
}

pub enum Source<'a> {
    Message,
    Reply,
    Reading { paragraph: &'a Range<usize>, word: &'a Range<usize> },
    File { folder: &'a str, dialog: bool, tasks: Option<crate::TaskChange> },
    Page(&'a Page<'a>),
    Preview(&'a Page<'a>, Option<crate::TaskChange>),
}

pub fn draw(
    app: &App,
    cx: &mut Cx<App>,
    key: &str,
    source: &str,
    streaming: bool,
    (thread, origin): (Option<&ThreadRef>, Source<'_>),
    marks: Option<&Marks>,
) -> El {
    let folder = match origin {
        Source::File { folder, .. } => Some(folder),
        _ => None,
    };
    let page = match origin {
        Source::Page(page) | Source::Preview(page, _) => Some(*page),
        _ => None,
    };
    let state = app.get::<State>();
    let message = state.message(key);
    let prefs = settings(app);
    let root = open::root(app, thread);
    let math = prefs.math_rendering_enabled;
    {
        let threads = |link: &ThreadLink| find_thread(app, thread, link);
        // A path in a pull request is about its code, not about a file in this thread's folder.
        let files = thread.is_some() && page.is_none();
        let rules = Rules { math, files, root, folder, threads: &threads, page, ahead: "" };
        message.doc.borrow_mut().update(
            source,
            streaming,
            &rules,
            hash((math, files, root, folder, page)),
        );
    }
    let doc = message.doc.borrow();
    let (media_state, prefix) = media_state(app, state, &doc, root, thread, page);
    let choices = Rc::clone(state.choices(key));
    let (locale, words) = state.words(app);
    let can_run = matches!(origin, Source::Reply | Source::Reading { .. }) && !streaming;
    let version = hash((
        message.id,
        choices.revision,
        prefs.word_wrap,
        media_state,
        locale,
        page,
        can_run,
        thread,
    ));
    // Only the width, or every scrolled pixel would build the view again.
    let width =
        if doc.found.has_mermaid { cx.layout_with(key, |[_, _, width, _]| width) } else { None };
    let around = around_key(version, &doc, state, width);
    let painter = Painter {
        app,
        state,
        key,
        thread,
        choices,
        words,
        picture_prefix: prefix,
        can_run,
        in_message: matches!(
            origin,
            Source::Message
                | Source::Reply
                | Source::Reading { .. }
                | Source::File { dialog: true, .. }
        ),
        version,
        width,
        message: &message,
        doc: &doc,
        look: OnceCell::new(),
        prose: OnceCell::new(),
        marks,
        reading: match origin {
            Source::Reading { paragraph, word } => {
                Some(Reading { source, cursor: Cell::new(0), paragraph, word })
            }
            _ => None,
        },
        page,
        streaming,
        preview: matches!(origin, Source::Preview(..)),
        tasks: match origin {
            Source::Preview(_, tasks) | Source::File { tasks, .. } => tasks,
            _ => None,
        },
        dialect: Dialect::new().hard_breaks(page.is_some_and(|page| page.breaks)),
        wrap: prefs.word_wrap,
        around,
        next: Cell::new(0),
    };
    painter.message().key(key)
}

/// How links look: their colours, and the icons and pictures in front of them.
pub fn dress(markdown: Markdown, look: &Rc<Look>) -> Markdown {
    let (chips, ink) = (look.clone(), look.colors.text_strong);
    markdown
        .link_style(move |href| match links::target(href) {
            Target::File(_) | Target::NamedFile(_) | Target::Thread(_) => {
                Some((Span::new(0, 0).color(ink), LinkPaint::new().color(ink)))
            }
            _ => None,
        })
        .on_inline_text(move |ctx, words| chips::decorate(&chips, ctx, words))
}

struct Reading<'a> {
    source: &'a str,
    cursor: Cell<usize>,
    paragraph: &'a Range<usize>,
    word: &'a Range<usize>,
}

impl Reading<'_> {
    // Each rendered part has its own offsets. The document can add blank lines,
    // split long replies and put attachments in separate parts.
    fn ranges(
        &self,
        words: &str,
        targets: &[Range<usize>],
        hits: &mut Found,
    ) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
        let mut paragraph = Vec::new();
        let mut word = Vec::new();
        let mut offset = 0;
        for raw in words.split_inclusive('\n') {
            let line = raw.trim_end();
            let base = offset;
            offset += raw.len();
            if line.is_empty() {
                continue;
            }
            let cursor = self.cursor.get();
            let Some(start) = self.source[cursor..].find(line) else { continue };
            let start = cursor + start;
            self.cursor.set(start + line.len());
            let local = |range: &Range<usize>| {
                let at = |n: usize| base + n.saturating_sub(start).min(line.len());
                let range = at(range.start)..at(range.end);
                (!range.is_empty()).then_some(range)
            };
            paragraph.extend(local(self.paragraph));
            word.extend(local(self.word));
            let first = targets.partition_point(|range| range.end <= start);
            for (i, target) in targets.iter().enumerate().skip(first) {
                if target.start >= self.cursor.get() {
                    break;
                }
                if let Some(range) = local(target) {
                    let hit = Highlight::new().key(format!("read-at-{i}")).bg(Color::TRANSPARENT);
                    hits.push((std::iter::once(range).collect(), hit));
                }
            }
        }
        (paragraph, word)
    }
}

#[test]
fn reading_marks_the_right_occurrence_across_parts() {
    let reading = Reading {
        source: "Read this.\n\nRead this.",
        cursor: Cell::new(0),
        paragraph: &(12..22),
        word: &(17..21),
    };
    assert_eq!(reading.ranges("Read this.\n", &[], &mut vec![]), (vec![], vec![]));
    let (paragraph, word) = reading.ranges("\nRead this.\n", &[], &mut vec![]);
    assert_eq!(paragraph.first(), Some(&(1..11)));
    assert_eq!(word.first(), Some(&(6..10)));
}

struct Painter<'a> {
    app: &'a App,
    state: &'a State,
    key: &'a str,
    thread: Option<&'a ThreadRef>,
    choices: Rc<Choices>,
    words: Rc<Words>,
    picture_prefix: Option<String>,
    can_run: bool,
    in_message: bool,
    version: u64,
    width: Option<f32>,
    message: &'a Message,
    doc: &'a Doc,
    look: OnceCell<Rc<Look>>,
    prose: OnceCell<MarkdownStyle>,
    marks: Option<&'a Marks>,
    reading: Option<Reading<'a>>,
    page: Option<Page<'a>>,
    streaming: bool,
    preview: bool,
    tasks: Option<crate::TaskChange>,
    dialect: Dialect,
    wrap: bool,
    /// Changes with anything but its own text that a run of Markdown shows.
    around: u64,
    next: Cell<usize>,
}

impl Painter<'_> {
    fn look(&self) -> &Rc<Look> {
        self.look.get_or_init(|| {
            Rc::new(Look {
                key: self.key.into(),
                colors: self.app.colors,
                thread: self.thread.cloned(),
                can_run: self.can_run,
                message: self.in_message,
                choices: Rc::clone(&self.choices),
                media: self.state.media.clone(),
                picture_prefix: self
                    .picture_prefix
                    .clone()
                    .unwrap_or_else(|| picture_prefix(self.page, self.thread)),
                references: Rc::clone(&self.doc.found.references),
                words: Rc::clone(&self.words),
                version: self.version,
            })
        })
    }

    fn prose(&self) -> &MarkdownStyle {
        self.prose.get_or_init(|| {
            let mut prose = style(self.app, BODY, self.app.colors.text_prose);
            if let Some(width) = self.width {
                prose = prose.diagram_max_width(width - 26.0);
            }
            prose
        })
    }

    fn message(&self) -> El {
        let body = self.parts(&self.doc.parts, self.streaming);
        let written = |note| self.doc.notes.iter().any(|(name, _)| name == note);
        if self.doc.found.notes.iter().any(written) { body.child(self.notes()) } else { body }
    }

    /// `growing` when the last of `parts` is where new text lands.
    fn parts(&self, parts: &[Part], growing: bool) -> El {
        let last = parts.len().saturating_sub(1);
        let mut column = col().w_full().min_w(0.0).gap(GAP);
        if parts.len() >= LONG {
            let still = GrowthSpec { spring: Spring::NONE, edge: growth::edge::NO_MASK };
            column = column.growth(still).virtualize(300.0);
        }
        for (index, part) in parts.iter().enumerate() {
            let growing = growing && index == last;
            let shown = match part {
                Part::Text(piece) => {
                    let number = self.next.get();
                    self.next.set(number + 1);
                    if piece.text.is_empty() {
                        continue;
                    }
                    // Inside a run the renderer gives a heading its own room, but not at the start.
                    let room = if index > 0 && piece.text.starts_with('#') {
                        HEADING_ROOM - GAP
                    } else {
                        0.0
                    };
                    // The run that grows is new every frame, so keeping it would only cost.
                    let shown = if growing {
                        self.piece(piece, number, true, self.found(document::drawable(&piece.text)))
                    } else if self.preview || (self.tasks.is_some() && !piece.tasks.is_empty()) {
                        self.piece(piece, number, false, self.found(&piece.text))
                    } else {
                        let found = self.found(&piece.text);
                        let version = (self.around, piece.epoch, piece.text.len(), hash(&found));
                        let mut id_buf = [0u8; 48];
                        let id = format_memo_id(&mut id_buf, self.message.id, number);
                        rune::memo(id, version, || self.piece(piece, number, false, found))
                    };
                    el().w_full().pt(room).child(shown)
                }
                Part::Details(details) => self.details(details, growing),
                Part::Alert(alert) => self.alert(alert, growing),
                Part::Attached(attached) => self.attached(attached),
            };
            let shown = shown.key(format!("part-{index}"));
            column = column.child(if self.streaming {
                shown.transition(Transition::opacity())
            } else {
                shown
            });
        }
        column
    }

    /// What find marks in the next run of Markdown. Called in reading order, as it counts.
    fn found(&self, words: &str) -> Found {
        let Some(reading) = &self.reading else {
            return self.marks.map(|marks| marks.markdown(words, self.dialect)).unwrap_or_default();
        };
        let mut found = vec![];
        let (paragraph, current) =
            reading.ranges(words, &self.message.hit_test.borrow(), &mut found);
        if paragraph.is_empty() {
            return found;
        }
        let colors = &self.app.colors;
        found.push((paragraph, Highlight::new().bg(colors.accent.alpha(0.12))));
        if !current.is_empty() {
            found.push((
                current,
                Highlight::new().bg(colors.accent).fg(colors.canvas).key(crate::CURRENT_WORD),
            ));
        }
        found
    }

    fn piece(&self, piece: &Piece, number: usize, growing: bool, found: Found) -> El {
        let words = if growing { document::drawable(&piece.text) } else { &piece.text };
        let source = StreamSourceKey::new(self.source(number), piece.epoch, words.len());
        let look = self.look().clone();
        let fences = piece.fences.clone();
        let shells = piece.shells.clone();
        let markdown = Markdown::for_stream(source).code_frame(move |card, frame| {
            let title = document::title(&fences, frame.index, frame.language, frame.source);
            code::code(&look, number, title, card, frame, shells.contains(&frame.index))
        });
        let markdown = if let Some(change) = &self.tasks
            && !piece.tasks.is_empty()
        {
            let tasks = piece.tasks.clone();
            let change = change.clone();
            markdown.on_task_tx(move |app: &mut App, _, offset, checked, tx| {
                if let Some((_, source)) = tasks.iter().find(|(at, _)| *at == offset) {
                    change(app, tx, *source, checked);
                }
            })
        } else {
            markdown
        };
        self.wire(markdown.streaming(growing), number)
            .highlights(found)
            .style(self.prose().clone())
            .build_str(&self.app.kit, words)
    }

    /// The renderer keeps what it read under this, so no two runs may share it.
    fn source(&self, number: usize) -> u64 {
        self.message.id << 20 | number as u64
    }

    /// Everything but the text: frames, links, chips and pictures.
    fn wire(&self, markdown: Markdown, number: usize) -> Markdown {
        let look = self.look();
        let version = hash((look.version, number));
        let (wrap, choices) = (self.wrap, look.choices.clone());
        let (diagrams, diffs, tables) = (look.clone(), look.clone(), look.clone());
        let (follow, menu) = (look.clone(), look.clone());
        let thread = look.thread.clone();
        let previews = thread.is_some();
        let (pictures, frames) = (look.clone(), look.clone());
        let image_links = Rc::clone(&self.doc.found.image_links);
        dress(markdown.dialect(self.dialect), look)
            .on_inline_text_key(version)
            .stable_block_paths(true)
            .selectable(true)
            .copy_html(true)
            .scroll_wide(true)
            // A long address would run out of a narrow chat.
            .wrap_anywhere(true)
            .code_frame_key(version)
            .code_wrap(move |index, _| *choices.wrap.get(&(number, index)).unwrap_or(&wrap))
            .code_wrap_key(version)
            .diagram_frame(move |card, frame| code::diagram(&diagrams, number, card, frame))
            .diagram_frame_key(version)
            .diff_frame(move |card, frame| code::diff(&diffs, number, card, frame))
            .table_frame(move |card, frame| {
                let at = table::place(frame);
                let copied = tables.choices.copied == Some(table::mark(number, at));
                let place = format!("{number}-{}-{}", frame.key, frame.sub_index);
                let button = format!("{}-table-{place}", tables.key);
                let words = &tables.words;
                let (which, label) =
                    if copied { (Icon::Check, &words.copied) } else { (Icon::Copy, &words.table) };
                let (anchor, look) = (button.clone(), tables.clone());
                let copy = code::tool(&tables, &button, which, label, copied, move |app, _, tx| {
                    let (button, look) = (anchor.clone(), look.clone());
                    table::open(app, tx, TableMenu { button, look, piece: number, place: at });
                });
                // Its button hangs into the gap below the table, which keeps the rhythm of the text.
                let group = format!("{button}-group");
                let copy = t3_ui::motion::reveal_on_hover(copy, group.clone());
                let under = row().w_full().h(12.0).child(el().grow(1.0)).child(copy);
                let c = &tables.colors;
                let bar = ScrollBarStyle::table_overlay(c.text_faint, c.text_muted).horizontal();
                let card = card.scroll_bar_styled(bar);
                col().key(group).w_full().hover_group().child(card).child(under)
            })
            .table_frame_key(version)
            .link_menu(false)
            .link_help(move |href| match links::target(href) {
                Target::File(file) | Target::NamedFile(file) => Some(match file.position() {
                    Some(position) => format!("{} · {position}", file.path),
                    None => file.path,
                }),
                Target::Web(url) if previews && links::change(&url).is_some() => None,
                Target::Web(url) => Some(url),
                _ => None,
            })
            .link_help_key(version)
            .on_link_hover(move |app: &mut App, url, rect, tx| {
                crate::preview::over(app, tx, thread.as_ref(), url, rect)
            })
            .on_link_hover_key(version)
            .on_link_tx(move |app: &mut App, href, tx: &mut Tx| {
                crate::preview::clear(app);
                if follow.references.contains(href) {
                    open::reference(app, tx, follow.thread.as_ref(), href);
                } else {
                    open::follow(app, tx, &follow, href);
                }
            })
            .on_link_key(version)
            .on_link_secondary(move |app: &mut App, href, at: PointerPress, tx: &mut Tx| {
                open::link_menu(app, tx, menu.thread.as_ref(), &menu.key, href, [at.x, at.y]);
            })
            .on_link_secondary_key(version)
            .images(move |source| pictures.media.get(&pictures.picture_key(source)))
            .missing_image(MissingImage::AltText)
            .image_frame(move |picture, frame| {
                let look = frames.clone();
                let link = image_links.get(frame.src).and_then(|href| links::destination(href));
                let (source, alt) = (frame.src.to_owned(), frame.alt.to_owned());
                // The renderer goes by decoded pixels, which for a drawing are twice its own size.
                let mut picture = picture.radius(8.0);
                if let Some([width, _]) = frame.image.intrinsic_size() {
                    picture = picture.max_w(width);
                }
                if link.as_deref().and_then(links::web_host).is_some() {
                    picture = picture.pointer_buttons([rune::PointerButton::Middle]);
                }
                picture.on_press(move |app: &mut App, tx: &mut Tx| match &link {
                    Some(href) => open::follow(app, tx, &look, href),
                    None => open::enlarge(app, tx, &look, &source, &alt),
                })
            })
    }

    /// A line of Markdown that never holds a block, such as a summary.
    fn line(&self, words: &str, font: TextStyle, ink: Color) -> El {
        let style = style(self.app, font, ink);
        Markdown::new(words)
            .highlights(self.found(words))
            .selectable(false)
            .style(style)
            .build(&self.app.kit)
    }

    fn details(&self, details: &Details, growing: bool) -> El {
        let c = &self.app.colors;
        let look = self.look();
        let open = look.choices.details.get(&details.id).copied().unwrap_or(details.open)
            || self.marks.is_some()
            || self.reading.is_some();
        let (key, id) = (look.key.clone(), details.id);
        let summary = match details.summary.trim() {
            "" => t!(self.app, "Details"),
            summary => summary.to_owned(),
        };
        let summary = self.line(&summary, TextStyle { weight: 500.0, ..BODY }, c.text_strong);
        let head = row()
            .key("summary")
            .w_full()
            .min_h(28.0)
            .gap(6.0)
            .items_center()
            .role("button")
            .expanded(open)
            .focusable(true)
            .press_on_return()
            .radius(4.0)
            .focus_ring(1.5, 0.0, c.focus)
            .child(t3_ui::disclosure_chevron(self.app, open, 12.0))
            .child(summary.shrink())
            .on_press(move |app: &mut App, _: &mut Tx| {
                choose(app, &key, |choices| {
                    choices.details.insert(id, !open);
                });
            });
        let body = col().w_full().pl(18.0).py(4.0).child(self.parts(&details.body, growing));
        col().w_full().child(head).child(t3_ui::motion::expand("body", open, body))
    }

    /// A picture or a video, or a link to it while nobody knows which it is.
    fn attached(&self, attached: &Attached) -> El {
        let Attached { url, label, is_video } = attached;
        let look = self.look();
        let (app, key) = (self.app, look.picture_key(url));
        if let Some(player) = app.try_get::<VideoPlayer>()
            && (*is_video || look.media.is_video(&key))
        {
            let signed = self.page.as_ref().and_then(|page| {
                let (resource, _) = attached::asked(page, url)?;
                Some((page.environment.into(), resource))
            });
            return (player.0)(app, &Video { name: label, url, signed });
        }
        if look.media.get(&key).is_some() {
            let picture = format!("![{}](<{url}>)", escape(label));
            return self
                .wire(Markdown::new(picture), PICTURE)
                .style(self.prose().clone())
                .build(&app.kit);
        }
        let c = &app.colors;
        let host = links::web_host(url).unwrap_or_default();
        let host = if host == "github.com" { "GitHub" } else { host };
        let words = match label.as_str() {
            "" => format!("{} {host}", t!(app, "Open attachment on")),
            label => label.to_owned(),
        };
        let (url, thread) = (url.clone(), look.thread.clone());
        row()
            .w_full()
            .gap(8.0)
            .px(12.0)
            .py(8.0)
            .items_center()
            .radius(8.0)
            .fill(c.surface)
            .hover_fill(c.row_highlight)
            .role("link")
            .label(words.clone())
            .focusable(true)
            .press_on_return()
            .focus_ring(1.5, 0.0, c.focus)
            .pointer_buttons([rune::PointerButton::Middle])
            .on_press(move |app: &mut App, tx: &mut Tx| open::web(app, tx, thread.as_ref(), &url))
            .child(t3_ui::icon(Icon::Paperclip, 14.0).color(c.text_muted))
            .child(text(words).font(font::BODY).color(c.text).truncate().grow(1.0).w(0.0))
            .child(t3_ui::icon(Icon::ExternalLink, 12.0).color(c.text_muted))
    }

    fn alert(&self, alert: &Alert, growing: bool) -> El {
        let c = &self.app.colors;
        let purple = t3_ui::palette_color("purple").unwrap_or(c.accent);
        let (which, label, color) = match alert.kind {
            AlertKind::Note => (Icon::Info, t!(self.app, "Note"), c.link),
            AlertKind::Tip => (Icon::Lightbulb, t!(self.app, "Tip"), c.success),
            AlertKind::Important => (Icon::MessageSquareWarning, t!(self.app, "Important"), purple),
            AlertKind::Warning => (Icon::TriangleAlert, t!(self.app, "Warning"), c.attention),
            AlertKind::Caution => (Icon::OctagonAlert, t!(self.app, "Caution"), c.error),
            AlertKind::Insight => (Icon::Star, t!(self.app, "Insight"), c.link),
        };
        let head = row()
            .gap(6.0)
            .items_center()
            .child(t3_ui::icon(which, 14.0).color(color))
            .child(text(label).font(font::ROW_MEDIUM).color(color));
        col()
            .w_full()
            .pl(13.0)
            .py(2.0)
            .gap(4.0)
            .border_sides([0.0, 0.0, 0.0, 2.0], color)
            .child(head)
            .child(self.parts(&alert.body, growing))
    }

    fn notes(&self) -> El {
        let c = &self.app.colors;
        let style = style(self.app, NOTE, c.text_muted);
        let mut section = col()
            .key("notes")
            .w_full()
            .mt(GAP)
            .pt(12.0)
            .gap(4.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], c.hairline);
        for (index, name) in self.doc.found.notes.iter().enumerate() {
            let place_of = self.doc.notes.iter().position(|(note, _)| note == name);
            let Some(place_of) = place_of else { continue };
            let words = &self.doc.notes[place_of].1;
            let number = NOTES + place_of;
            let look = self.look().clone();
            let markdown = Markdown::new(words.as_str())
                .highlights(self.found(words))
                .streaming(self.streaming)
                .code_frame(move |card, frame| code::code(&look, number, None, card, frame, false));
            let body = self.wire(markdown, number).style(style.clone()).build(&self.app.kit);
            let mark = text(format!("{}.", index + 1)).font(NOTE).color(c.text_muted);
            section = section.child(
                row()
                    .key(open::place(&self.look().key, &format!("fn-{}", index + 1)))
                    .w_full()
                    .child(mark.w(20.0))
                    .child(col().grow(1.0).min_w(0.0).child(body)),
            );
        }
        section.transition(motion::rise())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message_memo_around(app: &App, key: &str, source: &str, math: bool) -> u64 {
        let state = app.get::<State>();
        let message = state.message(key);
        let prefs = settings(app);
        let threads = |_: &ThreadLink| None;
        let rules = Rules {
            math,
            files: false,
            root: None,
            folder: None,
            threads: &threads,
            page: None,
            ahead: "",
        };
        message.doc.borrow_mut().update(source, false, &rules, hash((math, false)));
        let doc = message.doc.borrow();
        let (media_state, _) = media_state(app, state, &doc, None, None, None);
        let choices = Rc::clone(state.choices(key));
        let (locale, _) = state.words(app);
        let version = hash((
            message.id,
            choices.revision,
            prefs.word_wrap,
            media_state,
            locale,
            None::<Page<'_>>,
        ));
        around_key(version, &doc, state, None)
    }

    #[test]
    fn formulas_and_unrelated_media_do_not_bust_plain_message_memos() {
        let mut app = App::default();
        crate::register(&mut app);

        let plain_before = message_memo_around(&app, "plain", "Hello world", true);
        let math_before = message_memo_around(&app, "math", "Inline $a + b$", true);
        let math_off_before = message_memo_around(&app, "math-off", "Inline $a + b$", false);

        // Formula arrival bumps only messages containing enabled math.
        assert_eq!(crate::formulas_revision(&app), 0);
        app.get_mut::<State>().formulas += 1;
        assert_eq!(crate::formulas_revision(&app), 1);
        assert_eq!(message_memo_around(&app, "plain", "Hello world", true), plain_before);
        assert_ne!(message_memo_around(&app, "math", "Inline $a + b$", true), math_before);
        assert_eq!(message_memo_around(&app, "math-off", "Inline $a + b$", false), math_off_before);

        // Unrelated media arrival bumps neither plain messages nor other icons.
        let plain_before = message_memo_around(&app, "plain", "Hello world", true);
        let linked_before =
            message_memo_around(&app, "linked", "See https://example.com/docs", true);
        app.get::<State>().media.arrived.set(app.get::<State>().media.arrived.get() + 1);
        assert_eq!(message_memo_around(&app, "plain", "Hello world", true), plain_before);
        assert_eq!(
            message_memo_around(&app, "linked", "See https://example.com/docs", true),
            linked_before
        );

        // Transitioning the linked host's own icon state invalidates only that message.
        app.get::<State>().media.mark_failed(icon_key("example.com"));
        assert_eq!(message_memo_around(&app, "plain", "Hello world", true), plain_before);
        assert_ne!(
            message_memo_around(&app, "linked", "See https://example.com/docs", true),
            linked_before
        );
    }
}

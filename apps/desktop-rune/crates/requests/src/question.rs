//! Questions: one page each, answered by options, by words, or by both.

use std::sync::Arc;
use std::time::Duration;

use rune::{
    ClipboardContent, Color, Cursor, El, Key, KeyEvent, ScrollSpec, Spring, SpringPair, Transition,
    Tx, col, el, row, text,
};
use rune_kit::Markdown;
use t3_core::{App, ThreadRef};
use t3_prefs::{t, t_in};
use t3_store::{Item, PendingQuestion, Question, QuestionOption, Store};
use t3_ui::{Button, ButtonKind, ButtonSize, Toast, after, font, motion, toast};
use t3_ui::{Icon, icon};

use crate::answer::{Asking, Step, takes_text, value};
use crate::approval::{problem, stop_button};
use crate::state::{Answered, Key as RequestKey, Requests};
use crate::{send, words};

/// Long enough to see the choice land before the page moves on.
const SETTLE: Duration = Duration::from_millis(200);
const SLIDE: f32 = 48.0;

/// The set of questions a thread waits on, with what its answer needs.
#[derive(Clone)]
pub struct Ask {
    pub key: RequestKey,
    pub item: Arc<Item>,
}

impl Ask {
    fn new(thread: &ThreadRef, pending: &PendingQuestion) -> Self {
        Self { key: (thread.clone(), pending.id.clone()), item: pending.item.clone() }
    }

    fn state<'a>(&self, app: &'a mut App) -> &'a mut Answered {
        let answered = &mut app.get_mut::<Requests>().answered;
        answered.entry(self.key.clone()).or_insert_with(|| Answered::new(&self.item))
    }

    fn is_sent(&self, app: &App) -> bool {
        app.get::<Requests>().outbox.contains(&self.key)
    }
}

pub fn is_answerable(app: &App, ask: &Ask) -> bool {
    let request = app.get::<Store>().detail(&ask.key.0).and_then(|it| it.request(&ask.key.1));
    request.is_some_and(|request| &*request.response_capability.kind != "not_resumable")
}

fn section_key(id: &str) -> String {
    format!("questions-{id}")
}

pub fn pick(app: &mut App, tx: &mut Tx, ask: &Ask, index: usize) {
    if ask.is_sent(app) || !is_answerable(app, ask) {
        return;
    }
    let answered = ask.state(app);
    let questions = answered.questions().to_vec();
    let Some(question) = answered.asking.current(&questions) else { return };
    let Some(option) = question.options.get(index) else { return };
    // Left behind, the files would go out with the option.
    let place = words::place(&ask.key, question);
    if !t3_attachments::set_aside(app, tx, &place) {
        let title = t(app, "The attachment limit has been reached.", &[]);
        return toast(app, tx, Toast::error(title).thread(ask.key.0.clone()));
    }
    let answered = ask.state(app);
    let Some(picked) = answered.asking.pick(question, option) else { return };
    let turn = answered.asking.turn;
    if let Some(aside) = picked.set_aside {
        answered.set_aside(aside);
        let title = t(app, "Your typed text was set aside", &[]);
        let words = "It will be back in the composer once the question is answered.";
        let notice = Toast::info(title).description(t(app, words, &[]));
        toast(app, tx, notice.key("answer-set-aside").thread(ask.key.0.clone()));
    }
    if picked.settles {
        let ask = ask.clone();
        after(app, SETTLE, move |app, tx| {
            let state = app.get::<Requests>().answered.get(&ask.key);
            if state.is_some_and(|it| it.asking.turn == turn && !it.asking.collapsed) {
                tx.animated();
                advance(app, tx, &ask);
            }
        });
    }
}

fn advance(app: &mut App, tx: &mut Tx, ask: &Ask) {
    if ask.is_sent(app) || !is_answerable(app, ask) {
        return;
    }
    let answered = ask.state(app);
    let questions = answered.questions().to_vec();
    let waited_for = waited_for(&answered.asking, &questions);
    if words::unready(app, &ask.key, waited_for).is_some() {
        return;
    }
    let with_files: Vec<_> = questions
        .iter()
        .filter(|question| words::has_files(app, &ask.key, question))
        .map(|question| question.id.clone())
        .collect();
    let has_files = |question: &Question| with_files.contains(&question.id);
    match ask.state(app).asking.advance(&questions, &has_files) {
        Step::Stay => {}
        Step::Next => focus_page(app, tx, ask),
        Step::Submit(answers) => send::submit(app, tx, ask.key.clone(), &questions, answers),
    }
}

/// The questions whose files the next step waits for: the one on show, and all before they go.
fn waited_for<'a>(asking: &Asking, questions: &'a [Question]) -> &'a [Question] {
    let page = asking.page(questions);
    if asking.is_last(questions) { questions } else { &questions[page..=page] }
}

fn back(app: &mut App, tx: &mut Tx, ask: &Ask) {
    let answered = ask.state(app);
    let questions = answered.questions().to_vec();
    if answered.asking.back(&questions) {
        focus_page(app, tx, ask);
    }
}

/// The field or option that had focus leaves with its page.
fn focus_page(app: &mut App, tx: &mut Tx, ask: &Ask) {
    let answered = ask.state(app);
    match answered.asking.current(answered.questions()) {
        Some(question) if question.options.is_empty() => {
            tx.focus_when_shown(answer_key(question), false);
        }
        _ => tx.focus_when_shown(section_key(&ask.key.1), false),
    }
}

pub(crate) fn answer_key(question: &Question) -> String {
    format!("answer-{}", question.id)
}

fn collapse(app: &mut App, ask: &Ask, collapsed: bool) {
    let asking = &mut ask.state(app).asking;
    asking.collapsed = collapsed;
    asking.turn += 1;
}

pub fn first(app: &App, thread: &ThreadRef) -> Option<Ask> {
    let pending = app.get::<Store>().detail(thread)?.pending_questions();
    pending.first().map(|pending| Ask::new(thread, pending))
}

/// The number of an option key, from zero.
fn digit(event: &KeyEvent) -> Option<usize> {
    let Key::Text(typed) = &event.key else { return None };
    let digit = typed.parse::<usize>().ok().filter(|digit| typed.len() == 1 && *digit > 0)?;
    Some(digit - 1)
}

/// Focus the current answer field or the choices when moving to a waiting thread.
pub fn focus_question(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    if let Some(ask) = first(app, thread) {
        focus_page(app, tx, &ask);
    }
}

/// Whether the question as a whole has the focus, as it does when it comes. No control in it wants
/// the letters then.
pub fn has_focus(app: &App, tx: &Tx, thread: &ThreadRef) -> bool {
    first(app, thread).is_some_and(|ask| tx.focused() == Some(&*section_key(&ask.key.1)))
}

/// Types into the answer on show, but leaves the numbers of its options alone.
pub fn type_answer(app: &mut App, tx: &mut Tx, thread: &ThreadRef, typed: &str) -> bool {
    let picks = |question: &Question| {
        typed.parse().is_ok_and(|number: usize| (1..=question.options.len()).contains(&number))
    };
    let Some((ask, question)) = writable(app, thread).filter(|(_, it)| !picks(it)) else {
        return false;
    };
    append(app, tx, &ask, &question, typed);
    true
}

/// Pastes at the end of the answer on show.
pub fn paste_answer(app: &mut App, tx: &mut Tx, thread: &ThreadRef, content: &ClipboardContent) {
    let Some((ask, question)) = writable(app, thread) else { return };
    let edit = &mut ask.state(app).asking.draft_mut(&question).text;
    edit.set_caret(edit.text.len());
    let holds_keys = crate::pasted::holds_keys(app, thread);
    let hidden = holds_keys && ask.state(app).asking.paste(&question, content.text());
    let place = words::place(&ask.key, &question);
    let handled = hidden || words::paste(app, tx, &place, &question, content);
    append(app, tx, &ask, &question, if handled { "" } else { content.text() });
}

/// Names a folder at the end of the answer on show. `thread` can also be the answer's place. False
/// while no question takes words.
pub fn name_folder(app: &mut App, tx: &mut Tx, thread: &ThreadRef, link: &str) -> bool {
    let thread = t3_attachments::asked_in(thread).unwrap_or_else(|| thread.clone());
    let Some((ask, question)) = writable(app, &thread) else { return false };
    let text = &ask.state(app).asking.draft_mut(&question).text.text;
    let gap = if text.is_empty() || text.ends_with(char::is_whitespace) { "" } else { " " };
    let link = format!("{gap}{link} ");
    append(app, tx, &ask, &question, &link);
    true
}

/// Adds words at the end of an answer, and puts the cursor after them.
fn append(app: &mut App, tx: &mut Tx, ask: &Ask, question: &Question, words: &str) {
    let asking = &mut ask.state(app).asking;
    let edit = &mut asking.draft_mut(question).text;
    edit.set_caret(edit.text.len());
    if !words.is_empty() {
        edit.insert(words);
        asking.typed(question);
    }
    tx.focus_when_shown(answer_key(question), false);
    tx.animated();
}

/// The question on show, when words can answer it now.
fn writable(app: &mut App, thread: &ThreadRef) -> Option<(Ask, Question)> {
    let ask = first(app, thread)?;
    if ask.is_sent(app) || !is_answerable(app, &ask) {
        return None;
    }
    let answered = ask.state(app);
    let question = answered.asking.current(answered.questions())?.clone();
    (takes_text(&question) && !answered.asking.collapsed).then_some((ask, question))
}

/// Number keys, Return and Escape while no field has the focus.
pub fn keys(app: &mut App, tx: &mut Tx, thread: &ThreadRef, event: &KeyEvent) -> bool {
    let Some(ask) = first(app, thread) else { return false };
    // A terminal or a list elsewhere keeps its own keys.
    let mine = match tx.focused_path() {
        Some(_) => tx.focus_within(&section_key(&ask.key.1)),
        None => true,
    };
    let mods = event.mods;
    let plain = !(mods.cmd || mods.ctrl || mods.alt || mods.logo || mods.shift);
    let collapsed = ask.state(app).asking.collapsed;
    if !mine || !plain || tx.text_focused() || tx.key_repeat() || collapsed {
        return false;
    }
    if app.get_mut::<Requests>().still_typing() {
        return true;
    }
    match &event.key {
        Key::Enter => advance(app, tx, &ask),
        Key::Escape => collapse(app, &ask, true),
        _ => match digit(event) {
            Some(index) => pick(app, tx, &ask, index),
            None => return false,
        },
    }
    true
}

pub fn view(app: &App, thread: &ThreadRef, pending: &PendingQuestion, room: f32) -> El {
    let ask = Ask::new(thread, pending);
    let fresh = Answered::new(&pending.item);
    let answered = app.get::<Requests>().answered.get(&ask.key).unwrap_or(&fresh);
    let (questions, asking) = (answered.questions(), &answered.asking);
    let c = &app.colors;
    let came = ask.clone();
    let section = col()
        .key(section_key(&pending.id))
        .w_full()
        .role("group")
        .focusable(true)
        .no_focus_ring()
        .on_mount(move |app: &mut App, tx: &mut Tx| {
            if tx.focused_path().is_none() {
                focus_page(app, tx, &came);
            }
        });
    let Some(question) = asking.current(questions) else { return section };
    let off = ask.is_sent(app) || !is_answerable(app, &ask);

    let page = col()
        .key(format!("page-{}", question.id))
        .w_full()
        .px(8.0)
        .pb(10.0)
        .gap(8.0)
        .child(row().w_full().px(8.0).child(prose(app, &question.question, "question").shrink()))
        .children((!question.options.is_empty()).then(|| options(app, &ask, question, off)));
    // Keyed by page, so each question starts at its top.
    let scroller = col()
        .key(format!("scroll-{}", pending.id))
        .w_full()
        .max_h((room - 170.0).max(120.0))
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(16.0)
        .child(pages("pages", asking.backwards, page));
    let open = col()
        .w_full()
        .child(scroller)
        .children(
            takes_text(question)
                .then(|| pages("fields", asking.backwards, field(app, &ask, question, off, false))),
        )
        .children(problem(app, &ask.key).map(|line| row().w_full().px(16.0).pb(8.0).child(line)))
        .child(footer(app, &ask, answered, off));
    let line = question.question.split_whitespace().collect::<Vec<_>>().join(" ");
    let closed = text(line).font(font::ROW).color(c.text).truncate();
    section
        .child(header(app, &ask, answered, question, pending.dismissible))
        .child(motion::expand(
            "closed",
            asking.collapsed,
            row().w_full().px(16.0).pb(12.0).child(closed.shrink()),
        ))
        .child(motion::expand("open", !asking.collapsed, open))
}

/// A helper's question for a list that names the helper itself: one press on an option answers it.
/// What needs more than that, such as several questions, gets all of [`view`].
pub fn brief(app: &App, thread: &ThreadRef, pending: &PendingQuestion, room: f32) -> El {
    let ask = Ask::new(thread, pending);
    let fresh = Answered::new(&pending.item);
    let answered = app.get::<Requests>().answered.get(&ask.key).unwrap_or(&fresh);
    let question = match answered.questions() {
        [question] if fits_brief(question) => question,
        _ => return view(app, thread, pending, room),
    };
    let off = ask.is_sent(app) || !is_answerable(app, &ask);
    let asking = &answered.asking;
    let explained = question.options.iter().any(|option| {
        let words = option.description.trim();
        !words.is_empty() && words != option.label.trim()
    });
    let choices = (!question.options.is_empty()).then(|| {
        if explained {
            return row().w_full().px(8.0).child(options(app, &ask, question, off));
        }
        let buttons = question.options.iter().enumerate().map(|(index, option)| {
            let to = ask.clone();
            let kind = if asking.is_selected(question, option) {
                ButtonKind::Primary
            } else {
                ButtonKind::Secondary
            };
            Button::new(option.label.clone())
                .key(format!("option-{index}"))
                .kind(kind)
                .size(ButtonSize::Sm)
                .disabled(off)
                .on_press(move |app, tx| pick(app, tx, &to, index))
                .build(app)
        });
        row().w_full().px(16.0).gap(6.0).flex_wrap().justify_end().children(buttons)
    });
    let has_files = |question: &Question| words::has_files(app, &ask.key, question);
    let written = asking.draft(question).has_text() || has_files(question);
    let dismiss = pending.dismissible.then(|| {
        let key = ask.key.clone();
        Button::new(t(app, "Dismiss", &[]))
            .key("dismiss")
            .kind(ButtonKind::GhostMuted)
            .size(ButtonSize::Sm)
            .disabled(off)
            .on_press(move |app, tx| send::dismiss(app, tx, key.clone()))
            .build(app)
    });
    let send = (takes_text(question) && written).then(|| {
        let to = ask.clone();
        let wait = words::unready(app, &ask.key, answered.questions()).is_some();
        let label = if ask.is_sent(app) { "Submitting..." } else { "Submit answer" };
        let button = Button::new(t(app, label, &[]))
            .key("next")
            .primary()
            .size(ButtonSize::Sm)
            .disabled(off || wait || !asking.can_advance(answered.questions(), &has_files))
            .on_press(move |app, tx| advance(app, tx, &to));
        button.build(app)
    });
    let ends: Vec<El> = dismiss.into_iter().chain(send).collect();
    let ends =
        (!ends.is_empty()).then(|| row().w_full().px(16.0).gap(8.0).justify_end().children(ends));
    // The field brings its own margins, those of the card it was made for.
    let field = takes_text(question).then(|| {
        row().w_full().mb(-10.0).child(field(app, &ask, question, off, true).w(0.0).grow(1.0))
    });
    col()
        .key(section_key(&pending.id))
        .role("group")
        .w_full()
        .gap(8.0)
        .child(row().w_full().px(16.0).child(prose(app, &question.question, "question").shrink()))
        .children(choices)
        .children(field)
        .children(problem(app, &ask.key).map(|line| row().w_full().px(16.0).child(line)))
        .children(ends)
}

fn fits_brief(question: &Question) -> bool {
    let plain = |option: &QuestionOption| option.preview.is_none();
    !question.multi_select && question.options.iter().all(plain)
}

/// Holds the page on show. The next one comes in from the side it is on, and this one leaves by
/// the other. The first is there with the card: its options must not slide away from a pointer on
/// its way to them.
fn pages(key: &str, backwards: bool, page: El) -> El {
    let way = if backwards { -SLIDE } else { SLIDE };
    // The old words are gone before the new ones show, as both stand in the same place.
    let springs = SpringPair::new(motion::PANEL.enter, Spring::new(0.12, 0.0));
    let slide =
        |from: f32| Transition::opacity().combined(Transition::offset(from, 0.0)).springs(springs);
    let page = page.transition(slide(way)).enter_delay(0.08);
    col().key(key).w_full().mount_whole().clip_x().child_exit(slide(-way)).child(page)
}

fn prose(app: &App, words: &str, key: &str) -> El {
    Markdown::new(words)
        .key(key)
        .on_link_tx(|app: &mut App, url, tx| t3_ui::open_link(app, tx, url))
        .build(&app.kit)
        .w_full()
}

fn header(app: &App, ask: &Ask, answered: &Answered, question: &Question, dismissible: bool) -> El {
    let c = &app.colors;
    let (questions, asking) = (answered.questions(), &answered.asking);
    let count = (questions.len() > 1)
        .then(|| format!("{}/{}", asking.page(questions) + 1, questions.len()));
    let label = if asking.collapsed {
        t(app, "Show the question and its options", &[])
    } else {
        t(app, "Hide the question and its options", &[])
    };
    let (fold, close) = (ask.clone(), ask.clone());
    let collapsed = asking.collapsed;
    let chevron = Button::icon(if collapsed { Icon::ChevronUp } else { Icon::ChevronDown }, label)
        .key("collapse")
        .kind(ButtonKind::GhostMuted)
        .size(ButtonSize::Xs)
        .expanded(!collapsed)
        .on_press(move |app, _| collapse(app, &fold, !collapsed));
    let dismiss = dismissible.then(|| {
        Button::icon(Icon::X, t(app, "Dismiss question without answering", &[]))
            .key("dismiss")
            .kind(ButtonKind::GhostMuted)
            .size(ButtonSize::Xs)
            .disabled(ask.is_sent(app))
            .on_press(move |app, tx| send::dismiss(app, tx, close.key.clone()))
            .build(app)
    });
    row()
        .w_full()
        .pl(16.0)
        .pr(8.0)
        .pt(10.0)
        .pb(6.0)
        .gap(8.0)
        .items_center()
        .child(icon(Icon::MessageCircleQuestion, 16.0).color(c.attention))
        .child(
            motion::label(question.header.clone(), font::SMALL_MEDIUM, c.text_muted)
                .shrink()
                .min_w(0.0),
        )
        .children(count.map(|count| motion::label(count, font::SMALL, c.text_faint).key("count")))
        .child(el().grow(1.0))
        .child(chevron.build(app))
        .children(dismiss)
}

fn options(app: &App, ask: &Ask, question: &Question, off: bool) -> El {
    let role = if question.multi_select { "group" } else { "radiogroup" };
    let rows = question.options.iter().enumerate();
    col()
        .key("options")
        .w_full()
        .gap(2.0)
        .role(role)
        .children(rows.map(|(index, it)| option(app, ask, question, it, index, off)))
}

fn option(
    app: &App,
    ask: &Ask,
    question: &Question,
    option: &QuestionOption,
    index: usize,
    off: bool,
) -> El {
    let c = &app.colors;
    let answered = app.get::<Requests>().answered.get(&ask.key);
    let on = answered.is_some_and(|it| it.asking.is_selected(question, option));
    let same = option.description.trim() == option.label.trim();
    let detail = Some(option.description.trim()).filter(|words| !words.is_empty() && !same);
    let words = col()
        .key("words")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(text(&option.label).font(font::BODY_MEDIUM).color(c.text).wrap())
        .children(detail.map(|it| text(it).font(font::ROW).color(c.text_muted).wrap()));
    let mark = mark(app, on, question.multi_select);
    let ask = ask.clone();
    // The one choice slides. Several stay where they are.
    let slides = on && !question.multi_select;
    let group = format!("answer-{}", question.id);
    let selection = slides.then(|| motion::selection(app, &group, 8.0));
    let still = if on && !slides { c.accent_soft() } else { Color::TRANSPARENT };
    let choice = row()
        .key(format!("option-{index}"))
        .w_full()
        .gap(10.0)
        .px(8.0)
        .py(7.0)
        .items_start()
        .radius(8.0)
        .fill(still)
        .hover_fill(if on { still } else { c.hover() })
        .focus_ring(1.5, -1.5, c.focus)
        .role(if question.multi_select { "checkbox" } else { "radio" })
        .label(option.label.clone())
        .checked(on)
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .disabled(off)
        .children(selection)
        // Named, so the fill arriving before them does not shift the mark into the words.
        .child(row().key("mark").h(20.0).center_y().child(mark))
        .child(words)
        .on_press(move |app: &mut App, tx: &mut Tx| pick(app, tx, &ask, index));
    let preview = option.preview.as_deref().filter(|it| !it.trim().is_empty()).map(|preview| {
        let key = format!("preview-{}", value(option));
        row().w_full().pl(34.0).pr(8.0).pb(6.0).child(prose(app, preview, &key).shrink())
    });
    col().key(format!("choice-{index}")).w_full().child(choice).children(preview)
}

/// A checkbox where several can be picked, and a radio button where one can.
fn mark(app: &App, on: bool, several: bool) -> El {
    let c = &app.colors;
    let off_edge = if several { c.overlay_border } else { c.text_faint };
    let (fill, edge) = if on { (c.accent, c.accent) } else { (c.raised, off_edge) };
    let inner = if several {
        icon(Icon::Check, 12.0).color(Color::WHITE)
    } else {
        el().size(6.0, 6.0).radius(3.0).fill(Color::WHITE)
    };
    el().size(16.0, 16.0)
        .radius(if several { 4.0 } else { 8.0 })
        .fill(fill)
        .border(1.0, edge)
        .center()
        .children(on.then(|| inner.key("on").transition(motion::pop())))
}

#[derive(Clone)]
struct Field {
    key: RequestKey,
    question: Arc<Question>,
}

impl crate::pasted::Target for Field {
    fn thread(&self) -> &ThreadRef {
        &self.key.0
    }

    fn draft<'a>(&self, app: &'a App) -> Option<(&'a crate::pasted::Keys, &'a rune::TextEdit)> {
        let answered = app.get::<Requests>().answered.get(&self.key)?;
        let draft = answered.asking.existing(&self.question)?;
        Some((&draft.keys, &draft.text))
    }

    fn keys_mut<'a>(&self, app: &'a mut App) -> Option<&'a mut crate::pasted::Keys> {
        let answered = app.get_mut::<Requests>().answered.get_mut(&self.key)?;
        Some(&mut answered.asking.draft_mut(&self.question).keys)
    }

    fn replace(&self, app: &mut App, tx: &mut Tx, range: std::ops::Range<usize>, text: &str) {
        let Some(answered) = app.get_mut::<Requests>().answered.get_mut(&self.key) else { return };
        let edit = &mut answered.asking.draft_mut(&self.question).text;
        edit.set_selection(range.start, range.end);
        edit.insert(text);
        answered.asking.typed(&self.question);
        tx.animated();
    }
}

fn field(app: &App, ask: &Ask, question: &Question, off: bool, brief: bool) -> El {
    let fresh = Answered::new(&ask.item);
    let answered = app.get::<Requests>().answered.get(&ask.key).unwrap_or(&fresh);
    let draft = answered.asking.draft(question);
    let placeholder = if question.options.is_empty() {
        t(app, "Type your answer", &[])
    } else if brief {
        t(app, "Type your own answer", &[])
    } else {
        t(app, "Type your own answer, or leave this blank to use the selected option", &[])
    };
    let question = Arc::new(question.clone());
    let (edited, typed, keyed) = (ask.clone(), ask.clone(), ask.clone());
    let changed = question.clone();
    let place = words::place(&ask.key, &question);
    let listed = place.clone();
    let keys = crate::pasted::row_of_keys(
        app,
        &Field { key: ask.key.clone(), question: question.clone() },
    );
    let (pasted, into) = (ask.clone(), question.clone());
    let area = t3_ui::text_area(&draft.text, placeholder.clone(), 1, 6)
        .placeholder(placeholder)
        .disabled(off)
        .on_edit({
            let question = question.clone();
            move |app: &mut App| &mut edited.state(app).asking.draft_mut(&question).text
        })
        .on_input_paste(move |app: &mut App, content: &rune::ClipboardContent, tx: &mut Tx| {
            let handled = crate::pasted::holds_keys(app, &pasted.key.0)
                && pasted.state(app).asking.paste(&into, content.text());
            if handled {
                tx.animated();
            }
            handled || words::paste(app, tx, &words::place(&pasted.key, &into), &into, content)
        })
        .on_change(move |app: &mut App, tx: &mut Tx| {
            typed.state(app).asking.typed(&changed);
            words::list(app, tx, &words::place(&typed.key, &changed), &changed);
        })
        .on_key_preview(move |app: &mut App, event: &KeyEvent, tx: &mut Tx| {
            if words::key(app, tx, &listed, event) {
                return true;
            }
            let mods = event.mods;
            if mods.alt
                && let Some(index) = digit(event)
            {
                if !tx.key_repeat() {
                    pick(app, tx, &keyed, index);
                }
                return true;
            }
            let send = event.key == Key::Enter && !mods.shift && !mods.alt;
            if send && !tx.key_repeat() && !app.get_mut::<Requests>().still_typing() {
                advance(app, tx, &keyed);
            }
            send
        });
    let (key, answer) = (format!("field-{}", question.id), answer_key(&question));
    let files = t3_attachments::answer_files(app, &place);
    let files = files.map(|files| row().key("files").w_full().px(16.0).pb(10.0).child(files));
    let shown = ask.clone();
    let area = row().w_full().px(16.0).pb(10.0).child(area.build(&app.kit).key(answer).grow(1.0));
    col()
        .key(key)
        .w_full()
        .on_mount(move |app: &mut App, tx: &mut Tx| {
            // Speech and files that arrive later look for it.
            shown.state(app).asking.draft_mut(&question);
            tx.live_only();
        })
        .children(files)
        .child(area)
        .child(keys)
}

fn footer(app: &App, ask: &Ask, answered: &Answered, off: bool) -> El {
    let (questions, asking) = (answered.questions(), &answered.asking);
    let page = asking.page(questions);
    let sending = ask.is_sent(app);
    let label = match (sending, asking.is_last(questions), page) {
        (true, ..) => t(app, "Submitting...", &[]),
        (_, false, _) => t(app, "Next question", &[]),
        (_, _, 0) => t(app, "Submit answer", &[]),
        _ => t(app, "Submit answers", &[]),
    };
    let (previous, next) = (ask.clone(), ask.clone());
    let previous = (page > 0).then(|| {
        let context = "button that goes to the previous question";
        Button::new(t_in(app, context, "Previous", &[]))
            .key("previous")
            .ghost()
            .size(ButtonSize::Sm)
            .disabled(sending)
            .on_press(move |app, tx| back(app, tx, &previous))
            .build(app)
    });
    let question = asking.current(questions).filter(|question| takes_text(question));
    let tools = question.map(|question| {
        let place = words::place(&ask.key, question);
        let voice = words::voice(app).filter(|_| !off && question.initial_answer.is_none());
        let voice = voice.and_then(|voice| (voice.button)(app, &place));
        let attach = t3_attachments::attach_button(app, &place, None);
        let attach = if off { attach.inert().opacity(0.5) } else { attach };
        row().key("tools").gap(2.0).items_center().child(attach).children(voice)
    });
    let has_files = |question: &Question| words::has_files(app, &ask.key, question);
    let unready = words::unready(app, &ask.key, waited_for(asking, questions));
    let off = off || unready.is_some() || !asking.can_advance(questions, &has_files);
    let mut forward = Button::new(label)
        .key("next")
        .primary()
        .size(ButtonSize::Sm)
        .disabled(off)
        .on_press(move |app, tx| advance(app, tx, &next));
    if let Some(reason) = unready.filter(|reason| !reason.is_empty()) {
        forward = forward.tooltip(reason);
    }
    let stop = stop_button(app, &ask.key.0);
    let stop = stop.map(|stop| stop.kind(ButtonKind::GhostMuted).size(ButtonSize::Sm).build(app));
    row()
        .w_full()
        .px(16.0)
        .pb(12.0)
        .gap(8.0)
        .items_center()
        .children(previous)
        .children(tools)
        .child(el().grow(1.0))
        .children(stop)
        .child(forward.build(app))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_appears_in_place_and_only_the_next_one_slides() {
        let size = (400.0, 200.0);
        let scene = rune::App::new(rune::AppSpec::new("Pages", size, App::default, |app, _| {
            let page = app.get::<Option<&'static str>>();
            let page = page.map(|key| el().key(key).w(100.0).h(20.0));
            col().w_full().h_full().children(page.map(|page| pages("pages", false, page)))
        }));
        let mut rt = scene.headless_runtime(size, rune::Env::default());
        rt.state.insert(None::<&'static str>);
        rt.frame(0.016);
        let mut show = |key: &'static str| {
            rt.update(move |app, tx| {
                *app.get_mut() = Some(key);
                tx.animated();
            });
            rt.frame(0.016);
            let first = rt.presented(key).expect("it is there").0[0];
            (0..60).for_each(|_| _ = rt.frame(0.016));
            (first, rt.presented(key).expect("it stays").0[0])
        };
        let (first, rest) = show("one");
        assert_eq!(first, rest);
        let (first, rest) = show("two");
        assert!(first > rest + SLIDE / 2.0, "from {first} to {rest}");
    }
}

//! Questions: one page each, answered by options, by words, or by both. The options are rows on the
//! message box, and the words are written in the box itself.

use std::sync::Arc;
use std::time::{Duration, Instant};

use rune::{
    Color, Cursor, Cx, El, ScrollSpec, Span, Spring, SpringPair, Transition, Tx, col, el, row, text,
};
use rune_kit::Markdown;
use t3_composer_layer::{Action, Item as Row, Order, cap};
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_store::{Item, PendingQuestion, Question, QuestionOption, Store};
use t3_ui::{Icon, icon};
use t3_ui::{Toast, Tone, after, font, motion, notice, toast};

use crate::answer::{Asking, Step, takes_text, value};
use crate::approval::{problem, stop_button};
use crate::state::{Answered, Key as RequestKey, Requests};
use crate::{send, words};

/// Long enough to see the choice land before the page moves on.
const SETTLE: Duration = Duration::from_millis(200);
const SLIDE: f32 = 48.0;
/// A question longer than this is read under its header, where it has room and formatting.
const TITLE_CHARS: usize = 90;

/// The set of questions a thread waits on, with what its answer needs.
#[derive(Clone)]
pub struct Ask {
    pub key: RequestKey,
    item: Arc<Item>,
}

impl Ask {
    fn new(thread: &ThreadRef, pending: &PendingQuestion) -> Self {
        Self { key: (thread.clone(), pending.id.clone()), item: pending.item.clone() }
    }

    pub fn state<'a>(&self, app: &'a mut App) -> &'a mut Answered {
        let answered = &mut app.get_mut::<Requests>().answered;
        answered.entry(self.key.clone()).or_insert_with(|| Answered::new(&self.item))
    }

    fn is_sent(&self, app: &App) -> bool {
        app.get::<Requests>().outbox.contains(&self.key)
    }

    /// Whether it is the open row, so that what the person does is about it.
    fn is_open(&self, app: &App) -> bool {
        t3_composer_layer::opened(app, &self.key.0) == Some(row_key(&self.key.1))
    }
}

fn is_answerable(app: &App, key: &RequestKey) -> bool {
    let request = app.get::<Store>().detail(&key.0).and_then(|it| it.request(&key.1));
    request.is_some_and(|request| &*request.response_capability.kind != "not_resumable")
}

fn row_key(id: &str) -> String {
    format!("questions-{id}")
}

fn pick(app: &mut App, tx: &mut Tx, ask: &Ask, index: usize) {
    if ask.is_sent(app) || !is_answerable(app, &ask.key) {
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
            if state.is_some_and(|it| it.asking.turn == turn) && ask.is_open(app) {
                tx.animated();
                advance(app, tx, &ask);
            }
        });
    }
}

pub fn advance(app: &mut App, tx: &mut Tx, ask: &Ask) {
    if ask.is_sent(app) || !is_answerable(app, &ask.key) {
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
        // The next one may take no words, and then the box is the message again.
        Step::Next => {
            app.get_mut::<Requests>().replied = Some((ask.key.0.clone(), Instant::now()));
            focus_page(app, tx, ask);
        }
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

/// The cursor goes along to the next page, unless it is somewhere else, such as in a terminal.
fn focus_page(app: &App, tx: &mut Tx, ask: &Ask) {
    let Some(answered) = app.get::<Requests>().answered.get(&ask.key) else { return };
    let mut keys = answered.questions().iter().map(crate::reply::answer_key);
    let follows = match tx.focused() {
        Some(focused) => keys.any(|key| key == focused),
        None => true,
    };
    if let Some(key) = crate::reply::reply_key(app, &ask.key.0).filter(|_| follows) {
        tx.focus_when_shown(key, false);
    }
}

/// Why the page cannot be left yet: `Some("")` while the reason shows elsewhere.
pub fn held_back(app: &App, ask: &Ask) -> Option<String> {
    let fresh = Answered::new(&ask.item);
    let answered = app.get::<Requests>().answered.get(&ask.key).unwrap_or(&fresh);
    let (questions, asking) = (answered.questions(), &answered.asking);
    let has_files = |question: &Question| words::has_files(app, &ask.key, question);
    let unready = words::unready(app, &ask.key, waited_for(asking, questions));
    unready.or_else(|| (!asking.can_advance(questions, &has_files)).then(String::new))
}

/// What the button that goes on is called.
pub fn forward_label(app: &App, ask: &Ask) -> String {
    let fresh = Answered::new(&ask.item);
    let answered = app.get::<Requests>().answered.get(&ask.key).unwrap_or(&fresh);
    let (questions, asking) = (answered.questions(), &answered.asking);
    let blank = asking.current(questions).filter(|question| {
        !asking.has_answer(question) && !words::has_files(app, &ask.key, question)
    });
    let blank = blank.filter(|_| held_back(app, ask).is_none());
    let label = match (blank, asking.is_last(questions), questions.len()) {
        // Nothing picked is an answer too, which should not surprise anyone.
        (Some(question), ..) if question.multi_select => "None of these",
        (Some(_), ..) => "Skip",
        (_, true, 2..) => "Send answers",
        _ => "Answer",
    };
    t(app, label, &[])
}

/// The questions that wait, oldest set first.
pub fn first(app: &App, thread: &ThreadRef) -> Option<Ask> {
    let pending = app.get::<Store>().detail(thread)?.pending_questions();
    pending.first().map(|pending| Ask::new(thread, pending))
}

/// The open question and its place, when the message box can answer it now.
pub fn writable(app: &App, thread: &ThreadRef) -> Option<(Ask, Question)> {
    let ask = first(app, thread)?;
    if ask.is_sent(app) || !is_answerable(app, &ask.key) || !ask.is_open(app) {
        return None;
    }
    let fresh = Answered::new(&ask.item);
    let answered = app.get::<Requests>().answered.get(&ask.key).unwrap_or(&fresh);
    let question = answered.asking.current(answered.questions())?.clone();
    takes_text(&question).then_some((ask, question))
}

pub fn item(app: &App, cx: &mut Cx<App>, thread: &ThreadRef) -> Option<Row> {
    let pending = app.get::<Store>().detail(thread)?.pending_questions().into_iter().next()?;
    let ask = Ask::new(thread, &pending);
    let fresh = Answered::new(&pending.item);
    let answered = app.get::<Requests>().answered.get(&ask.key).unwrap_or(&fresh);
    let (questions, asking) = (answered.questions(), &answered.asking);
    let question = asking.current(questions)?;
    let sent = ask.is_sent(app);
    let gone = !is_answerable(app, &ask.key);
    let off = sent || gone;
    let free = takes_text(question);

    let asked = question.question.trim();
    let is_title = asked.chars().count() <= TITLE_CHARS && !asked.contains(['\n', '`', '*', '[']);
    let title = match is_title || question.header.trim().is_empty() {
        true => asked.split_whitespace().collect::<Vec<_>>().join(" "),
        false => question.header.clone(),
    };
    let folded = crate::reply::folded_words(app, thread, "Your message waits until you answer");
    let page = asking.page(questions);
    let mut row = Row::new(row_key(&pending.id), Order::Asks, Icon::MessageCircleQuestion, title)
        .short(t(app, "a question", &[]))
        .folds(folded)
        .writes(free && !off)
        .steps(page, questions.len());
    let hint = match (sent, free, question.multi_select) {
        (true, ..) => Some("Submitting..."),
        (_, true, _) => None,
        (_, _, true) => Some("Pick any of these"),
        _ => Some("Pick one of these"),
    };
    if let Some(hint) = hint {
        row = row.detail(t(app, hint, &[]));
    }
    if !off {
        if page > 0 {
            let of = ask.clone();
            row = row.step_back(move |app, tx| back(app, tx, &of));
        }
        let held_back = held_back(app, &ask);
        if !asking.is_last(questions) && held_back.is_none() && asking.has_answer(question) {
            let of = ask.clone();
            row = row.step_on(move |app, tx| advance(app, tx, &of));
        }
        for index in 0..question.options.len().min(9) {
            let of = ask.clone();
            row = row.key(index + 1, move |app, tx| pick(app, tx, &of, index));
        }
        // Without words the message box stays the message's, so the row has the button.
        if !free && (question.multi_select || question.options.is_empty()) {
            let of = ask.clone();
            let label = forward_label(app, &ask);
            let forward = Action::new(label, move |app, tx| advance(app, tx, &of));
            row = row.action(forward.main().no_number().disabled(held_back.is_some()));
        }
        if pending.dismissible {
            let key = ask.key.clone();
            row = row.close(move |app, tx| send::dismiss(app, tx, key.clone()));
        }
    }
    let gone = gone.then(|| {
        let words = "Provider process is gone. Interrupt or restart the run to respond.";
        notice(app, Tone::Warning, t(app, words, &[]), stop_button(app, thread))
    });
    let prose =
        (!is_title).then(|| row_of(8.0).child(prose(app, &question.question, "question").shrink()));
    let problem = problem(app, &ask.key);
    let has_rows = !question.options.is_empty();
    if gone.is_none() && prose.is_none() && problem.is_none() && !has_rows {
        return Some(row);
    }
    let page = col()
        .key(format!("page-{}", question.id))
        .w_full()
        .px(8.0)
        .pb(8.0)
        .gap(6.0)
        .children(prose)
        .children(has_rows.then(|| options(app, &ask, question, off)))
        .children(gone.map(|line| row_of(8.0).child(line)))
        .children(problem.map(|line| row_of(8.0).child(line)));
    // Each page scrolls by itself, so each question starts at its top.
    let page = col()
        .key(format!("scroll-{}", question.id))
        .w_full()
        .max_h((cx.window_height() * 0.45).max(160.0))
        .scroll(ScrollSpec::default())
        .scroll_edge_fade(16.0)
        .child(page);
    Some(row.rows(pages("pages", asking.backwards, page)))
}

fn row_of(sides: f32) -> El {
    row().w_full().px(sides)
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

fn options(app: &App, ask: &Ask, question: &Question, off: bool) -> El {
    let role = if question.multi_select { "group" } else { "radiogroup" };
    let rows = question.options.iter().enumerate();
    col()
        .key("options")
        .w_full()
        .gap(1.0)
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
    // One text, so that a long description goes on under its label.
    let label = option.label.as_str();
    let words = detail.map_or_else(|| label.to_owned(), |detail| format!("{label}   {detail}"));
    let quiet = Span::new(label.len(), words.len()).color(c.text_muted);
    let words = text(words)
        .key("words")
        .font(font::ROW)
        .color(c.text)
        .wrap()
        .spans(vec![quiet])
        .grow(1.0)
        .shrink()
        .min_w(0.0);
    let mark = match (question.multi_select, on) {
        (true, _) => Some(tick(app, on)),
        (false, true) => Some(icon(Icon::Check, 15.0).color(c.link)),
        (false, false) => None,
    };
    let ask = ask.clone();
    // The one choice slides. Several stay where they are.
    let slides = on && !question.multi_select;
    let group = format!("answer-{}", question.id);
    let selection = slides.then(|| motion::selection(app, &group, 8.0));
    let still = if on && !slides { c.accent_soft() } else { Color::TRANSPARENT };
    let number = (index < 9).then(|| cap(app, index + 1, false));
    let choice = row()
        .key(format!("option-{index}"))
        .w_full()
        .gap(10.0)
        .px(8.0)
        .py(6.0)
        .items_start()
        .radius(8.0)
        .fill(still)
        .hover_fill(if on { still } else { c.hover() })
        .focus_ring(1.5, -1.5, c.focus)
        .role(if question.multi_select { "checkbox" } else { "radio" })
        .label(option.label.clone())
        .checked(on)
        .focusable(true)
        .keyboard_focus_only()
        .preserve_focus_on_press(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .disabled(off)
        .children(selection)
        // Named, so the fill arriving before them does not shift the number into the words.
        .child(row().key("number").w(18.0).h(20.0).center_y().children(number))
        .child(words)
        .child(row().key("mark").w(16.0).h(20.0).center_y().children(mark))
        .on_press(move |app: &mut App, tx: &mut Tx| pick(app, tx, &ask, index));
    let preview = option.preview.as_deref().filter(|it| !it.trim().is_empty()).map(|preview| {
        let key = format!("preview-{}", value(option));
        row().w_full().pl(36.0).pr(8.0).pb(6.0).child(prose(app, preview, &key).shrink())
    });
    col().key(format!("choice-{index}")).w_full().child(choice).children(preview)
}

/// The box of an option that can be picked beside others.
fn tick(app: &App, on: bool) -> El {
    let c = &app.colors;
    let (fill, edge) = if on { (c.accent, c.accent) } else { (c.raised, c.overlay_border) };
    let check = || icon(Icon::Check, 12.0).color(Color::WHITE).key("on").transition(motion::pop());
    el().size(16.0, 16.0).radius(4.0).fill(fill).border(1.0, edge).center().children(on.then(check))
}

fn prose(app: &App, words: &str, key: &str) -> El {
    Markdown::new(words)
        .key(key)
        .on_link_tx(|app: &mut App, url, tx| t3_ui::open_link(app, tx, url))
        .build(&app.kit)
        .w_full()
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

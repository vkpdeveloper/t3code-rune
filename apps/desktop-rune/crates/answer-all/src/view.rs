//! The stack over the page: one card, what can be done with it, and how the pass went.

use rune::{Cursor, El, Key, KeyEvent, ScrollSpec, Transition, Tx, col, el, row, text};
use t3_core::App;
use t3_prefs::{t, tr};
use t3_store::{ItemBody, RequestKind, Store, Timestamp};
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, font, icon, motion};

use crate::queue::{self, Ask, Target, Why};
use crate::rows::{self, Does, Row};
use crate::state::{self, AnswerAll, Card, FIELD, PAGE, Pass, questions};

/// What the keys of the numbered answers start with.
pub const ROW: &str = "answer-row-";
const WIDTH: f32 = 600.0;
/// As the page under the tabs, see `t3_thread_tabs`.
const GAP: f32 = 6.0;
const RADIUS: f32 = 10.0;
const PLAN_HEIGHT: f32 = 260.0;

/// None while it is closed. `under_tabs` is whether the window has its strip of tabs, which stays
/// in reach.
pub fn stack(app: &App, under_tabs: bool) -> Option<El> {
    let pass = app.get::<AnswerAll>().pass.as_ref().filter(|_| state::is_open(app))?;
    let body = match &pass.card {
        Some(card) => card_view(app, pass, card),
        None => end(app, pass),
    };
    let scroller = col()
        .key("answer-all-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(row().w_full().justify_center().px(24.0).pt(14.0).pb(20.0).child(body));
    let sheet = col()
        .key(PAGE)
        .w_full()
        .h_full()
        .fill(app.colors.canvas)
        .role("group")
        .label(t(app, "Answer all", &[]))
        .focusable(true)
        .no_focus_ring()
        .child(top(app, pass))
        .child(scroller)
        .child(foot(app, pass));
    let layer = row().key("answer-all-layer").absolute(0.0, 0.0).w_full().h_full();
    let layer = if under_tabs {
        let left = if t3_sidebar_chrome::is_open(app) { 0.0 } else { GAP };
        let sheet = sheet.radius(RADIUS).clip_rounded(RADIUS);
        layer.pt(t3_thread_tabs::HEIGHT).pl(left).pr(GAP).pb(GAP).child(sheet)
    } else {
        layer.child(sheet)
    };
    Some(layer.transition(Transition::opacity().springs(motion::OVERLAY)))
}

fn top(app: &App, pass: &Pass) -> El {
    let before = app.get::<AnswerAll>().given().count() + pass.skipped.len();
    let place = pass.card.as_ref().map(|_| {
        let words = t(
            app,
            "{index} of {count}",
            &[
                ("index", (before as i64 + 1).into()),
                ("count", ((before + pass.left) as i64).into()),
            ],
        );
        text(words).font(font::ROW).color(app.colors.text_muted)
    });
    let close = Button::icon(Icon::X, t(app, "Close", &[]))
        .key("answer-all-close")
        .kind(ButtonKind::GhostMuted)
        .size(ButtonSize::Sm)
        .shortcut("Esc")
        .on_press(state::close);
    row()
        .w_full()
        .h(44.0)
        .pl(18.0)
        .pr(8.0)
        .items_center()
        .children(place)
        .child(el().grow(1.0))
        .child(close.build(app))
}

fn card_view(app: &App, pass: &Pass, card: &Card) -> El {
    let c = &app.colors;
    let (thread, id) = card.key();
    let way = if pass.backwards { -10.0 } else { 10.0 };
    let enter = Transition::opacity().combined(Transition::offset(0.0, way));
    let body = col()
        .key(format!("answer-card-{}-{}-{id}", thread.environment, thread.thread))
        .w_full()
        .px(18.0)
        .pt(16.0)
        .pb(14.0)
        .gap(14.0)
        .radius(16.0)
        .fill(c.surface)
        .border(1.0, c.border)
        .child(who(app, &card.target))
        .children(said(app, card))
        .children(asked(app, card))
        .children(t3_requests::problem(app, &card.key()))
        .children(answers(app, card))
        .transition(Transition::asymmetric(enter, Transition::none()).springs(motion::OVERLAY));
    // The edges of the cards that are still to come.
    let edges = (1..pass.left.min(3)).map(|index| {
        let inset = 14.0 * index as f32;
        // Only the lower end of a card shows.
        let card = el().absolute(0.0, -31.0).w_full().h(40.0).radius(14.0);
        let card = card.fill(c.surface).border(1.0, c.border);
        let edge = el().w_full().h(9.0).clip_rounded(0.0).child(card);
        row().key(format!("answer-edge-{index}")).w_full().px(inset).child(edge)
    });
    col().key("answer-stack").grow(1.0).min_w(0.0).max_w(WIDTH).child(body).children(edges)
}

fn who(app: &App, target: &Target) -> El {
    let c = &app.colors;
    let store = app.get::<Store>();
    let Some(thread) = store.thread(&target.thread) else { return row() };
    let project = store.project(&target.thread.environment, &thread.project_id);
    let muted = |words: String| text(words).font(font::SMALL).color(c.text_faint);
    let when = tr(app).ago_short(thread.waiting_since().0, Timestamp::now().0);
    let line = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(t3_sidebar_row::project_icon(app, &target.thread))
        .child(text(&thread.title).font(font::ROW_MEDIUM).color(c.text_strong).truncate().shrink())
        .children(project.map(|it| muted(it.title.clone()).truncate().shrink().min_w(0.0)))
        .child(el().grow(1.0))
        .child(muted(when).shrink_by(0.0));
    let above = target.above.as_ref().and_then(|above| store.thread(above)).map(|above| {
        let words = if target.side_chat { "Side chat of {title}" } else { "Helper of {title}" };
        muted(t(app, words, &[("title", above.title.as_str().into())])).truncate()
    });
    col().w_full().gap(4.0).child(line).children(above)
}

fn said(app: &App, card: &Card) -> Option<El> {
    let words = Some(queue::said(app, &card.target.thread)).filter(|words| !words.is_empty())?;
    let prose = text(words).font(font::BODY).color(app.colors.text_prose);
    Some(prose.w_full().wrap().selectable(true))
}

fn heading(app: &App, words: impl Into<String>) -> El {
    text(words.into()).font(font::HEADING).color(app.colors.text_strong).w_full().wrap()
}

fn asked(app: &App, card: &Card) -> Option<El> {
    let c = &app.colors;
    let part = col().w_full().gap(10.0);
    let part = match &card.ask {
        Ask::Loading => part.child(t3_ui::busy(app, t(app, "Loading...", &[]))),
        Ask::Approval(id, item) => {
            let ItemBody::ApprovalRequest(request) = &item.body else { return None };
            let words = match request.request_kind {
                _ if request.push_hooks.is_some() => "Push with these hooks?",
                RequestKind::Command => "Run this command?",
                RequestKind::FileChange => "Make this change?",
                RequestKind::FileRead => "Read this file?",
                _ => "Allow this?",
            };
            let app_name = request.app_name.as_ref();
            let reason = request.reason.as_deref().map(str::trim).filter(|it| !it.is_empty());
            part.child(heading(app, t(app, words, &[])))
                .children(app_name.map(|it| text(it).font(font::ROW).color(c.text_muted)))
                .child(t3_requests::approval_detail(app, id, request))
                .children(reason.map(|it| {
                    text(it).font(font::ROW).color(c.text_muted).w_full().wrap().selectable(true)
                }))
        }
        Ask::Question(_, item) => {
            let all = questions(&item.body);
            let fresh = t3_requests::Asking::default();
            let draft = app.get::<AnswerAll>().draft(&card.key());
            let asking = draft.map_or(&fresh, |draft| &draft.asking);
            let question = asking.current(all)?;
            let count = (all.len() > 1).then(|| {
                let words = format!("{}/{}", asking.page(all) + 1, all.len());
                text(words).font(font::SMALL).color(c.text_faint)
            });
            part.children(count).child(heading(app, t3_markdown::plain_text(&question.question)))
        }
        Ask::Plan(item) => {
            let plan = queue::plan(item)?;
            let thread = card.target.thread.clone();
            let markdown = rune_kit::Markdown::new(&*plan.markdown)
                .key("answer-plan-text")
                .on_link_tx(move |app: &mut App, url, tx| {
                    t3_markdown::open_address(app, tx, &thread, url);
                })
                .build(&app.kit)
                .w_full();
            let plan = col()
                .key("answer-plan")
                .w_full()
                .max_h(PLAN_HEIGHT)
                .px(12.0)
                .py(10.0)
                .radius(8.0)
                .fill(c.text.alpha(0.05))
                .scroll(ScrollSpec::default())
                .child(markdown);
            part.child(heading(app, t(app, "Implement this plan?", &[]))).child(plan)
        }
        Ask::Elsewhere(_, why) => {
            let words = match why {
                Why::Secret => "It asks for a secret. Enter it in the thread.",
                Why::Link => "It asks for a link to a machine. Set it up in the thread.",
                Why::Form => "It asks you to fill in a form. Do that in the thread.",
                Why::Guest => "A guest wrote a message. Read it in the thread.",
                Why::Gone => "The agent that asked has stopped. Open the thread to go on.",
                Why::Other => "This cannot be answered here. Open the thread to go on.",
            };
            let target = card.target.clone();
            let open = Button::new(t(app, "Open thread", &[]))
                .key("answer-elsewhere")
                .primary()
                .size(ButtonSize::Sm)
                .on_press(move |app, tx| state::open_thread(app, tx, &target));
            part.child(heading(app, t(app, words, &[]))).child(row().child(open.build(app)))
        }
    };
    Some(part)
}

fn answers(app: &App, card: &Card) -> Option<El> {
    let rows = rows::rows(app, card);
    if rows.is_empty() {
        return None;
    }
    let several = rows.iter().any(|row| row.checked.is_some());
    let any = rows.iter().any(|row| row.checked == Some(true));
    let send = several.then(|| {
        let send = Button::new(t(app, "Send answer", &[]))
            .key("answer-send")
            .primary()
            .size(ButtonSize::Sm)
            .disabled(!any)
            .on_press(state::submit);
        row().w_full().pt(6.0).justify_end().child(send.build(app))
    });
    let rows = rows.iter().enumerate().map(|(index, row)| match row.does {
        Does::Write => field(app, card, row, index),
        _ => answer(app, row, index),
    });
    Some(col().w_full().gap(4.0).children(rows).children(send))
}

fn cap(app: &App, index: usize) -> El {
    let c = &app.colors;
    let number = (index < 9)
        .then(|| text((index + 1).to_string()).font(font::SMALL_MEDIUM).color(c.text_muted));
    row().size(20.0, 20.0).shrink_by(0.0).center().radius(5.0).fill(c.hover()).children(number)
}

fn answer(app: &App, it: &Row, index: usize) -> El {
    let c = &app.colors;
    let words = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(text(&it.label).font(font::BODY).color(c.text).wrap())
        .children(it.detail.as_ref().map(|it| text(it).font(font::ROW).color(c.text_muted).wrap()));
    let check = (it.checked == Some(true)).then(|| icon(Icon::Check, 16.0).color(c.link));
    let line = row()
        .key(format!("{ROW}{index}"))
        .w_full()
        .min_h(40.0)
        .px(10.0)
        .py(8.0)
        .gap(11.0)
        .items_center()
        .radius(10.0)
        .fill(c.raised)
        .hover_fill(c.row_highlight)
        .focus_ring(1.5, -1.5, c.focus)
        .role(if it.checked.is_some() { "checkbox" } else { "button" })
        .label(it.label.clone())
        .focusable(true)
        .cursor(Cursor::Pointer)
        .child(cap(app, index))
        .child(words)
        .children(check)
        .on_press(move |app: &mut App, tx: &mut Tx| state::choose(app, tx, index));
    match it.checked {
        Some(on) => line.checked(on),
        None => line,
    }
}

/// The person's own words. Return sends them, and sends nothing while there are none.
fn field(app: &App, card: &Card, it: &Row, index: usize) -> El {
    let c = &app.colors;
    let key = card.key();
    let question = match &card.ask {
        Ask::Question(_, item) => {
            let all = questions(&item.body);
            let draft = app.get::<AnswerAll>().draft(&key);
            let fresh = t3_requests::Asking::default();
            draft.map_or(&fresh, |draft| &draft.asking).current(all).cloned()
        }
        _ => None,
    };
    let draft = app.get::<AnswerAll>().draft(&key).cloned().unwrap_or_default();
    let edit = match &question {
        Some(question) => draft.asking.draft(question).text.clone(),
        None => draft.text,
    };
    let written = !edit.text.trim().is_empty();
    let (edited, typed) = ((key.clone(), question.clone()), (key, question));
    let area = t3_ui::text_area(&edit, it.label.clone(), 1, 5)
        .placeholder(it.label.clone())
        .on_edit(move |app: &mut App| {
            let (key, question) = &edited;
            let draft = app.get_mut::<AnswerAll>().draft_mut(key);
            match question {
                Some(question) => &mut draft.asking.draft_mut(question).text,
                None => &mut draft.text,
            }
        })
        .on_change(move |app: &mut App, _: &mut Tx| {
            let (key, question) = &typed;
            if let Some(question) = question {
                app.get_mut::<AnswerAll>().draft_mut(key).asking.typed(question);
            }
        })
        .on_key_preview(|app: &mut App, event: &KeyEvent, tx: &mut Tx| {
            let send = event.key == Key::Enter && !event.mods.shift && !event.mods.alt;
            if send && !tx.key_repeat() {
                state::submit(app, tx);
            }
            send
        });
    let send = written.then(|| {
        Button::icon(Icon::ArrowUp, t(app, "Send", &[]))
            .key("answer-field-send")
            .primary()
            .size(ButtonSize::Sm)
            .on_press(state::submit)
            .build(app)
    });
    row()
        .key("answer-own")
        .w_full()
        .min_h(40.0)
        .pl(10.0)
        .gap(11.0)
        .items_center()
        .child(cap(app, index))
        .child(area.build(&app.kit).key(FIELD).grow(1.0).min_w(0.0))
        .children(send)
        .fill(c.surface)
}

fn key_button(
    app: &App,
    key: &str,
    label: &str,
    cap: &str,
    press: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    Button::new(t(app, label, &[]))
        .key(key)
        .kind(ButtonKind::GhostMuted)
        .size(ButtonSize::Sm)
        .trail_el(t3_ui::keycaps(app, cap))
        .on_press(press)
        .build(app)
}

fn foot(app: &App, pass: &Pass) -> El {
    let c = &app.colors;
    let held = app.get::<AnswerAll>().held().map(|answer| {
        let left = t(app, "sends in {count}s", &[("count", (answer.left() as i64).into())]);
        let label = answer.label.split_whitespace().collect::<Vec<_>>().join(" ");
        row()
            .key("answer-held")
            .gap(6.0)
            .items_center()
            .min_w(0.0)
            .shrink()
            .child(text(label).font(font::ROW).color(c.text).truncate().shrink().min_w(0.0))
            .child(text(left).font(font::ROW).color(c.text_faint).shrink_by(0.0))
            .child(key_button(app, "answer-undo", "Undo", "U", state::undo).shrink_by(0.0))
            .transition(Transition::opacity().springs(motion::OVERLAY))
    });
    let tools = pass.card.as_ref().map(|card| {
        let target = card.target.clone();
        row()
            .gap(4.0)
            .shrink_by(0.0)
            .child(key_button(app, "answer-open", "Open thread", "O", move |app, tx| {
                state::open_thread(app, tx, &target);
            }))
            .child(key_button(app, "answer-skip", "Skip", "S", state::skip))
    });
    let line = row()
        .grow(1.0)
        .min_w(0.0)
        .max_w(WIDTH)
        .gap(8.0)
        .items_center()
        .children(held)
        .child(el().grow(1.0))
        .children(tools);
    row().w_full().h(52.0).px(24.0).pb(8.0).items_center().justify_center().child(line)
}

/// How the pass went, counted from what was really answered.
fn end(app: &App, pass: &Pass) -> El {
    let c = &app.colors;
    let state = app.get::<AnswerAll>();
    let (answered, skipped) = (state.given().count() as i64, pass.skipped.len() as i64);
    let took = state.took().unwrap_or_default().as_secs().max(1) as i64;
    let time = if took < 60 {
        t(
            app,
            "{count, plural, one {{count} second} other {{count} seconds}}",
            &[("count", took.into())],
        )
    } else {
        tr(app).working(took * 1000)
    };
    let title = match (answered, skipped) {
        (0, 0) => t(app, "Nothing is left to answer", &[]),
        (0, _) => t(app, "{skipped} skipped", &[("skipped", skipped.into())]),
        (_, 0) => t(
            app,
            "{count} answered in {time}",
            &[("count", answered.into()), ("time", time.into())],
        ),
        _ => t(
            app,
            "{count} answered in {time}, {skipped} skipped",
            &[("count", answered.into()), ("time", time.into()), ("skipped", skipped.into())],
        ),
    };
    let store = app.get::<Store>();
    let line = |index: usize, target: &Target, said: String| {
        let title = store.thread(&target.thread).map(|it| it.title.clone()).unwrap_or_default();
        let to = target.clone();
        row()
            .key(format!("answer-done-{index}"))
            .w_full()
            .h(34.0)
            .px(8.0)
            .gap(10.0)
            .items_center()
            .radius(8.0)
            .hover_fill(c.hover())
            .role("button")
            .label(title.clone())
            .focusable(true)
            .press_on_return()
            .focus_ring(1.5, -1.5, c.focus)
            .on_press(move |app: &mut App, tx: &mut Tx| state::open_thread(app, tx, &to))
            .child(t3_sidebar_row::project_icon(app, &target.thread))
            .child(text(title).font(font::ROW).color(c.text).truncate().shrink().min_w(0.0))
            .child(el().grow(1.0))
            .child(
                text(said.split_whitespace().collect::<Vec<_>>().join(" "))
                    .font(font::ROW)
                    .color(c.text_muted)
                    .truncate()
                    .max_w(220.0),
            )
    };
    let given = state.given().map(|answer| (&answer.target, answer.label.clone()));
    let left = pass.skipped.iter().map(|(_, target)| (target, t(app, "Skipped", &[])));
    let all: Vec<_> = given.chain(left).collect();
    let lines = all.into_iter().enumerate();
    let lines = lines.map(|(index, (target, said))| line(index, target, said));
    let again = (skipped > 0).then(|| {
        Button::new(t(app, "Answer skipped ones", &[])).key("answer-again").on_press(state::again)
    });
    let back = Button::new(t(app, "Back to the page", &[])).key("answer-back");
    let back = back.primary().on_press(state::close);
    col()
        .key("answer-end")
        .grow(1.0)
        .min_w(0.0)
        .max_w(520.0)
        .pt(34.0)
        .gap(18.0)
        .child(text(title).font(font::TITLE).color(c.text_strong).role("status").wrap())
        .child(col().w_full().children(lines))
        .child(row().gap(8.0).child(back.build(app)).children(again.map(|it| it.build(app))))
        .transition(Transition::opacity().springs(motion::OVERLAY))
}

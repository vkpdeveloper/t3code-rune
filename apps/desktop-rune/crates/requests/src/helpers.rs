//! The row for subagents and side chats that wait for the person. One is on show at a time and is
//! answered right there, in its own thread. Only its buttons answer it: what is typed in the message
//! box always goes to the thread that is open.

use std::sync::Arc;

use rune::{El, Tx, col, el, row, text};
use rune_kit::Markdown;
use t3_composer_layer::{Action, Item as Row, Order};
use t3_core::intent::{Navigate, OpenPanel, Panel};
use t3_core::{App, Route, ThreadRef};
use t3_prefs::server::LinkedThreadRequest;
use t3_prefs::{client, t, t_in};
use t3_store::{
    ApprovalRequest, Decision, ItemBody, PendingQuestion, PendingRequestItem, Question,
    QuestionOption, RequestKind, Store,
};
use t3_ui::{Icon, font, text_button};

use crate::answer::{Step, takes_text};
use crate::approval::problem;
use crate::children::{WaitingChild, waiting_children};
use crate::state::{Answered, Key, Requests};
use crate::{approval_text, send, words};

/// What the helper on show asks, when it can be settled with buttons.
enum Ask {
    Approval(PendingRequestItem),
    Question(PendingQuestion),
}

/// Requests that need more than buttons are answered in the helper's own thread.
fn ask(app: &App, helper: &ThreadRef) -> Option<Ask> {
    let detail = app.get::<Store>().detail(helper)?;
    if let Some(pending) = detail.pending_requests().into_iter().next() {
        let live = &*pending.request.response_capability.kind == "live";
        let plain = approval(&pending).is_some_and(|request| request.push_hooks.is_none());
        return (live && plain).then_some(Ask::Approval(pending));
    }
    let pending = detail.pending_questions().into_iter().next()?;
    let capability = &detail.request(&pending.id)?.response_capability;
    (&*capability.kind != "not_resumable").then_some(Ask::Question(pending))
}

fn approval(pending: &PendingRequestItem) -> Option<&ApprovalRequest> {
    match &pending.item.body {
        ItemBody::ApprovalRequest(request) => Some(request),
        _ => None,
    }
}

/// The one the person chose to look at while it waits, else the one that waits nearest.
fn on_show(children: &[WaitingChild], chosen: Option<&ThreadRef>) -> usize {
    chosen.and_then(|it| children.iter().position(|child| child.thread == *it)).unwrap_or(0)
}

pub fn row_of(app: &App, thread: &ThreadRef) -> Option<Row> {
    let children = waiting_children(app, thread);
    let at = on_show(&children, app.get::<Requests>().helper.get(thread));
    let child = children.get(at)?;
    let title = match children.len() {
        1 => t!(app, "{name} needs you", name = child.title.as_str()),
        count => t(app, "{count} helpers need you", &[("count", count.into())]),
    };
    let names = children.iter().map(|child| child.title.as_str()).collect::<Vec<_>>().join(", ");
    let ask = ask(app, &child.thread);
    let glyph = if child.approval { Icon::ShieldAlertFilled } else { Icon::MessageCircleQuestion };
    let row = Row::new("helpers", Order::Asks, glyph, title);
    let body = col().key(format!("helper-{}", child.thread.thread)).w_full().gap(8.0);
    let several = children.len() > 1;
    let row = if several { row.detail(names) } else { row };
    // With several, the line with the name has the way there, and the title keeps its room.
    let row = if several && ask.is_some() {
        row
    } else {
        let (owner, helper) = (thread.clone(), child.thread.clone());
        let see = Action::new(t(app, "Open thread", &[]), move |app, tx| {
            open(app, tx, &owner, &helper);
        });
        row.action(if ask.is_some() { see } else { see.main() }.no_number())
    };
    // With a single one the title has its name already.
    let body = body.children(several.then(|| who(app, thread, &children, at, ask.is_some())));
    match &ask {
        Some(Ask::Approval(pending)) => decide(app, row, body, child, pending),
        Some(Ask::Question(pending)) => answer(app, row, body, child, pending),
        None if several => Some(row.body(body)),
        None => Some(row),
    }
}

/// Whose request it is, and the way to the next one. `opens` adds the way to its thread.
fn who(app: &App, thread: &ThreadRef, children: &[WaitingChild], at: usize, opens: bool) -> El {
    let c = &app.colors;
    let place = format!("{}/{}", at + 1, children.len());
    let (of, next) = (thread.clone(), children[(at + 1) % children.len()].thread.clone());
    let next = text_button(app, "helpers-next", t(app, "Next", &[]), move |app, tx| {
        app.get_mut::<Requests>().helper.insert(of.clone(), next.clone());
        tx.animated();
    });
    row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(
            text(children[at].title.clone())
                .font(font::ROW_MEDIUM)
                .color(c.text_strong)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(text(place).font(font::SMALL).color(c.text_faint))
        .child(el().grow(1.0))
        .children(opens.then(|| {
            let (owner, helper) = (thread.clone(), children[at].thread.clone());
            let label = t(app, "Open thread", &[]);
            text_button(app, "helpers-open", label, move |app, tx| open(app, tx, &owner, &helper))
        }))
        .child(next)
}

/// Where the person has side threads open, and in the other place with the modifier held, as the
/// rows of the conversation do.
fn open(app: &mut App, tx: &mut Tx, owner: &ThreadRef, helper: &ThreadRef) {
    if let Some(linked) = LinkedThreadRequest::new(app, &owner.environment, helper) {
        return app.emit(tx, linked);
    }
    let other = if cfg!(target_os = "macos") { tx.mods().cmd } else { tx.mods().ctrl };
    let main = client::settings(app).side_thread_open_target == client::SideThreadTarget::Main;
    if main != other {
        app.emit(tx, Navigate(Route::Thread(helper.clone())));
    } else {
        let panel = Panel::Subagent(helper.clone());
        app.emit(tx, OpenPanel { thread: owner.clone(), panel });
    }
}

fn decide(
    app: &App,
    row: Row,
    body: El,
    child: &WaitingChild,
    pending: &PendingRequestItem,
) -> Option<Row> {
    const VERB: &str = "verb, response to an approval request";
    let request = approval(pending)?;
    let c = &app.colors;
    let key: Key = (child.thread.clone(), pending.id.clone());
    let label = t(app, "Needs approval", &[]);
    let prompt = request.prompt.as_deref().filter(|prompt| !prompt.trim().is_empty());
    let is_command = request.request_kind == RequestKind::Command && prompt.is_some();
    let shown = prompt.unwrap_or(&label);
    let what = approval_text::view(app, &pending.id, &label, shown, is_command);
    let frame = col().w_full().gap(6.0).px(12.0).py(10.0).radius(8.0).fill(c.text.alpha(0.05));
    let reason = request.reason.as_deref().map(str::trim).filter(|words| !words.is_empty());
    let reason =
        reason.map(|words| text(words).font(font::ROW).color(c.text_muted).wrap().selectable(true));
    let mut body = body.child(frame.children(what)).children(reason);

    let waits = app.get::<Requests>().outbox.contains(&key);
    let waits = waits.then(|| t(app, "Sending...", &[]));
    let mut row = row;
    for (decision, word) in [(Decision::Decline, "Decline"), (Decision::Accept, "Approve")] {
        let offered = request.options.as_ref().map(|options| {
            options.iter().find(|option| Decision::parse(&option.decision) == decision)
        });
        let label = match offered {
            Some(None) => continue,
            Some(Some(option)) => {
                body = body.children(option.warning.as_ref().map(|warning| {
                    text(warning.clone()).font(font::SMALL).color(c.text_muted).wrap()
                }));
                option.label.clone()
            }
            None => t_in(app, VERB, word, &[]),
        };
        let (thread, id) = key.clone();
        let action = Action::new(label, move |app, tx| {
            if !app.get_mut::<Requests>().still_typing() {
                send::decide(app, tx, &thread, &id, decision);
                app.get_mut::<Requests>().rest();
            }
        });
        let action = action.when_open().disabled_because(waits.clone());
        row = row.action(if decision == Decision::Accept { action.main() } else { action });
    }
    Some(row.body(body.children(problem(app, &key))))
}

fn answer(
    app: &App,
    row: Row,
    body: El,
    child: &WaitingChild,
    pending: &PendingQuestion,
) -> Option<Row> {
    let c = &app.colors;
    let key: Key = (child.thread.clone(), pending.id.clone());
    let fresh = Answered::new(&pending.item);
    let state = app.get::<Requests>();
    let answered = state.answered.get(&key).unwrap_or(&fresh);
    let (questions, asking) = (answered.questions(), &answered.asking);
    let question = asking.current(questions)?;
    let sent = state.outbox.contains(&key);
    let count = (questions.len() > 1)
        .then(|| format!("{}/{}", asking.page(questions) + 1, questions.len()))
        .map(|count| text(count).font(font::SMALL).color(c.text_faint));
    let words = Markdown::new(question.question.as_str())
        .key(format!("helper-question-{}", question.id))
        .on_link_tx(|app: &mut App, url, tx| t3_ui::open_link(app, tx, url))
        .build(&app.kit);
    let asked = row_with(words.grow(1.0).w(0.0), count);
    let options = question.options.iter().enumerate().map(|(index, it)| {
        let on = asking.is_selected(question, it);
        option(app, &key, question, it, index, on, sent)
    });
    let options = col().w_full().gap(2.0).children(options.collect::<Vec<_>>());
    let typed = question.options.is_empty() && takes_text(question);
    let hint = typed.then(|| {
        let hint = t(app, "Open the thread to write the answer", &[]);
        text(hint).font(font::SMALL).color(c.text_muted).wrap()
    });
    let body = body.child(asked).child(options).children(hint).children(problem(app, &key));
    // One choice is sent by picking it. Several need a word that they are complete.
    let submit = question.multi_select.then(|| {
        let has_files = |question: &Question| words::has_files(app, &key, question);
        let ready = asking.can_advance(questions, &has_files);
        let last = asking.is_last(questions);
        let label = t(app, if last { "Submit answer" } else { "Next question" }, &[]);
        let why = match (sent, ready) {
            (true, _) => Some("Sending..."),
            (_, false) => Some("Choose an answer first"),
            _ => None,
        };
        let why = why.map(|why| t(app, why, &[]));
        let (to, item) = (key.clone(), pending.item.clone());
        Action::new(label, move |app, tx| advance(app, tx, &to, &item))
            .main()
            .no_number()
            .when_open()
            .disabled_because(why)
    });
    let row = row.body(body);
    Some(match submit {
        Some(submit) => row.action(submit),
        None => row,
    })
}

fn row_with(words: El, end: Option<El>) -> El {
    row().w_full().gap(8.0).items_start().child(words).children(end)
}

fn option(
    app: &App,
    key: &Key,
    question: &Question,
    option: &QuestionOption,
    index: usize,
    on: bool,
    off: bool,
) -> El {
    let c = &app.colors;
    let about = option.description.trim();
    let about = Some(about).filter(|about| !about.is_empty() && *about != option.label.trim());
    let words = col()
        .grow(1.0)
        .w(0.0)
        .child(text(option.label.clone()).font(font::ROW_MEDIUM).color(c.text).wrap())
        .children(about.map(|it| text(it).font(font::ROW).color(c.text_muted).wrap()));
    let mark = if on { Icon::Check } else { Icon::CornerDownRight };
    let ink = if on { c.accent } else { c.text_faint };
    let (to, asked) = (key.clone(), question.id.clone());
    row()
        .key(format!("helper-option-{}-{index}", question.id))
        .w_full()
        .gap(10.0)
        .px(8.0)
        .py(6.0)
        .items_start()
        .radius(8.0)
        .fill(if on { c.accent_soft() } else { rune::Color::TRANSPARENT })
        .hover_fill(if on { c.accent_soft() } else { c.hover() })
        .focus_ring(1.5, -1.5, c.focus)
        .role(if question.multi_select { "checkbox" } else { "button" })
        .label(option.label.clone())
        .focusable(true)
        .preserve_focus_on_press(true)
        .press_on_return()
        .disabled(off)
        .child(row().h(20.0).center_y().child(t3_ui::icon(mark, 14.0).color(ink)))
        .child(words)
        .on_press(move |app: &mut App, tx: &mut Tx| pick(app, tx, &to, &asked, index))
}

/// Picks an option of the question on show, and sends the answers once the last one has its own.
fn pick(app: &mut App, tx: &mut Tx, key: &Key, question: &str, index: usize) {
    let state = app.get_mut::<Requests>();
    // The next helper takes the place of the one that was just answered, under the same pointer.
    if state.outbox.contains(key) || state.still_typing() {
        return;
    }
    let Some(detail) = app.get::<Store>().detail(&key.0) else { return };
    let Some(pending) = detail.pending_questions().into_iter().find(|it| it.id == key.1) else {
        return;
    };
    let answered = app.get_mut::<Requests>().answered.entry(key.clone());
    let answered = answered.or_insert_with(|| Answered::new(&pending.item));
    let questions = answered.questions().to_vec();
    let Some(asked) = answered.asking.current(&questions).filter(|it| &*it.id == question) else {
        return;
    };
    let Some(option) = asked.options.get(index) else { return };
    let Some(picked) = answered.asking.pick(asked, option) else { return };
    // Words begun in the helper's own thread go back into its message box.
    if let Some(aside) = picked.set_aside {
        answered.set_aside(aside);
    }
    tx.animated();
    if picked.settles {
        advance(app, tx, key, &pending.item);
        app.get_mut::<Requests>().rest();
    }
}

fn advance(app: &mut App, tx: &mut Tx, key: &Key, item: &Arc<t3_store::Item>) {
    if app.get::<Requests>().outbox.contains(key) {
        return;
    }
    let questions = crate::state::questions(item).to_vec();
    let with_files: Vec<_> = questions
        .iter()
        .filter(|question| words::has_files(app, key, question))
        .map(|question| question.id.clone())
        .collect();
    let has_files = |question: &Question| with_files.contains(&question.id);
    let answered = app.get_mut::<Requests>().answered.entry(key.clone());
    let answered = answered.or_insert_with(|| Answered::new(item));
    if let Step::Submit(answers) = answered.asking.advance(&questions, &has_files) {
        send::submit(app, tx, key.clone(), &questions, answers);
    }
    tx.animated();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chosen_helper_stays_on_show_while_it_waits() {
        let at = |id: &str| ThreadRef { environment: "e".into(), thread: id.into() };
        let child = |id: &str| WaitingChild {
            thread: at(id),
            title: id.into(),
            side_chat: false,
            approval: false,
        };
        let waiting = [child("a"), child("b"), child("c")];
        assert_eq!(on_show(&waiting, None), 0);
        assert_eq!(on_show(&waiting, Some(&at("b"))), 1);
        assert_eq!(on_show(&waiting[..1], Some(&at("b"))), 0, "answered, so the next one");
    }
}

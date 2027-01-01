//! One thread in the grid: who it is, what its agent said and does, and a line to write to it.

use rune::{Color, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text};
use t3_activity::Kind;
use t3_core::{App, ThreadRef};
use t3_prefs::{t, t_in};
use t3_store::{
    ApprovalRequest, Decision, ItemBody, PendingRequestItem, Question, Store, ThreadDetail,
    ThreadStatus,
};
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, font, icon};

use crate::send::{self, Takes};
use crate::{Overview, enter, on_key, toggle};

const VERB: &str = "verb, response to an approval request";
/// More letters than a tile has room for.
const MOST: usize = 600;
const LINE: f32 = 20.0;
/// As tall as a field with one line in it.
const FIELD: f32 = 36.0;

pub fn key(thread: &ThreadRef) -> String {
    format!("overview-tile-{}-{}", thread.environment, thread.thread)
}

pub fn line_key(thread: &ThreadRef) -> String {
    format!("overview-line-{}-{}", thread.environment, thread.thread)
}

pub fn tile(app: &App, thread: &ThreadRef, height: f32) -> El {
    let c = &app.colors;
    let state = app.get::<Overview>();
    let is_marked = state.marked.as_ref() == Some(thread);
    let is_picked = state.picks.contains(thread);
    let takes = send::takes(app, thread);
    let pressed = thread.clone();
    let edge = if is_marked { c.accent } else { c.hairline };
    let fill = if is_picked { c.accent_faint() } else { c.surface };
    let asks = asks(app, thread);
    // The head, the step, the line and the space between them.
    let rest = 24.0 + 22.0 + 10.0 + 20.0 + 10.0 + FIELD + 10.0;
    let rest = rest + if asks.is_some() { 36.0 } else { 0.0 };
    let lines = ((height - rest) / LINE).floor().max(1.0) as usize;
    col()
        .key(key(thread))
        .hover_group()
        .padding(12.0)
        .gap(10.0)
        .radius(12.0)
        .fill(fill)
        .border(if is_marked { 2.0 } else { 1.0 }, edge)
        .role("group")
        .label(title(app, thread))
        .on_press(move |app: &mut App, tx: &mut Tx| {
            let mods = tx.mods();
            if mods.shift || mods.cmd {
                toggle(app, tx, &pressed);
            } else {
                enter(app, tx, &pressed);
            }
        })
        .child(head(app, thread, is_marked, is_picked))
        .child(said(app, thread, lines))
        .child(now(app, thread))
        .children(asks)
        .child(line(app, thread, &takes))
}

fn title(app: &App, thread: &ThreadRef) -> String {
    app.get::<Store>().thread(thread).map(|it| it.title.to_string()).unwrap_or_default()
}

fn head(app: &App, thread: &ThreadRef, is_marked: bool, is_picked: bool) -> El {
    let c = &app.colors;
    let shows_circle = is_marked || !app.get::<Overview>().picks.is_empty();
    let (rest, over) = if shows_circle { (0.0, 0.0) } else { (1.0, 0.0) };
    let ends = ending(app, thread).map(|(words, color)| {
        let words = text(words).font(font::SMALL).color(color);
        row().h_full().items_center().child(words).group_opacity(rest, over)
    });
    let circle = circle(app, thread, is_picked);
    let circle = if shows_circle { circle } else { circle.group_opacity(0.0, 1.0) };
    row()
        .w_full()
        .h(22.0)
        .gap(8.0)
        .items_center()
        .shrink_by(0.0)
        .children(t3_sidebar_row::mark(app, thread))
        .child(t3_sidebar_row::project_icon(app, thread).shrink_by(0.0).help(place(app, thread)))
        .child(
            text(title(app, thread))
                .font(font::ROW_MEDIUM)
                .color(c.text_strong)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            row()
                .h_full()
                .min_w(18.0)
                .shrink_by(0.0)
                .justify_end()
                .items_center()
                .children(ends)
                .child(circle.pin(None, Some(2.0), Some(0.0), None)),
        )
}

/// The project, and the machine when there are several.
fn place(app: &App, thread: &ThreadRef) -> String {
    let store = app.get::<Store>();
    let project = store.thread(thread).map(|it| &it.project_id);
    let project = project.and_then(|id| store.project(&thread.environment, id));
    let project = project.map(|it| it.title.to_string()).unwrap_or_default();
    match t3_store::machine_label(app, &thread.environment) {
        Some(machine) if app.environments.len() > 1 => format!("{project} ({machine})"),
        _ => project,
    }
}

/// How long it has worked, or in words what it waits for.
fn ending(app: &App, thread: &ThreadRef) -> Option<(String, Color)> {
    let c = &app.colors;
    let facts = t3_sidebar_row::facts(app, thread)?;
    if let Some(mark) = facts.mark(app).filter(|mark| mark.in_words) {
        return Some((mark.label, mark.color));
    }
    let time = match facts.since() {
        Some(since) => facts.duration(app, since),
        None => facts.ago(app),
    };
    Some((time, c.text_faint))
}

fn circle(app: &App, thread: &ThreadRef, is_picked: bool) -> El {
    let c = &app.colors;
    let label = t(app, "Write to several", &[]);
    let target = thread.clone();
    let circle = row()
        .key("pick")
        .size(18.0, 18.0)
        .radius(9.0)
        .center()
        .role("checkbox")
        .label(label.clone())
        .help(label)
        .a11y_selected(is_picked)
        .on_press(move |app: &mut App, tx: &mut Tx| toggle(app, tx, &target));
    if is_picked {
        circle.fill(c.accent).child(icon(Icon::Check, 12.0).color(Color::WHITE))
    } else {
        circle.border(1.5, c.text_faint)
    }
}

/// The last thing the agent said, and under it what the person wrote since.
fn said(app: &App, thread: &ThreadRef, lines: usize) -> El {
    let c = &app.colors;
    let body = col().w_full().grow(1.0).min_h(0.0).gap(8.0).clip_soft(0.0);
    let (said, mine) = words(app, thread);
    let lines = if mine.is_some() { lines.saturating_sub(2).max(1) } else { lines };
    let said = said.map(|said| {
        text(said).font(font::ROW).color(c.text_prose).w_full().wrap().max_lines(lines)
    });
    let mine = mine.map(|mine| {
        let words = text(mine).font(font::ROW).color(c.text).wrap().max_lines(1);
        col().self_end().max_w_frac(0.88).px(10.0).py(5.0).radius(11.0).fill(c.message).child(words)
    });
    body.children(said).children(mine)
}

/// What the agent said last, and what the person wrote since.
pub type Words = (Option<String>, Option<String>);

fn words(app: &App, thread: &ThreadRef) -> Words {
    let store = app.get::<Store>();
    let sending = store.sending(thread).last().map(|it| shown(&it.text));
    let mut kept = app.get::<Overview>().said.borrow_mut();
    if let Some(detail) = store.detail(thread).filter(|it| it.is_loaded()) {
        let words = written(detail);
        kept.insert(thread.clone(), words.clone());
        return (words.0, sending.or(words.1));
    }
    let latest = store.thread(thread).and_then(|it| it.latest_visible_message.as_ref());
    let (said, mine) = match latest {
        Some(latest) if &*latest.role == "assistant" => (Some(shown(&latest.text)), None),
        _ => kept.get(thread).cloned().unwrap_or_default(),
    };
    (said, sending.or(mine))
}

fn written(detail: &ThreadDetail) -> Words {
    let queued = detail.queued_runs().into_iter().next_back();
    let mut mine = queued.and_then(|run| detail.run_message(run)).map(|it| shown(&it.text));
    for item in detail.items().rev() {
        match &item.body {
            ItemBody::AssistantMessage(body) if !body.text.trim().is_empty() => {
                return (Some(shown(&body.text)), mine);
            }
            ItemBody::UserMessage(body) if mine.is_none() => mine = Some(shown(&body.text)),
            _ => {}
        }
    }
    (None, mine)
}

/// The last paragraph, without the marks of its formatting.
fn shown(message: &str) -> String {
    let is_words = |part: &&str| part.chars().any(char::is_alphanumeric);
    let last = message.rsplit("\n\n").map(str::trim).find(is_words).unwrap_or_default();
    let lines = last.lines().filter(|line| !line.trim_start().starts_with("```"));
    let lines = lines.map(|line| line.trim().trim_start_matches(['#', '>']).trim_start());
    let plain = lines.collect::<Vec<_>>().join("\n");
    plain.chars().filter(|letter| !matches!(letter, '`' | '*')).take(MOST).collect()
}

/// What it does now, and the lines it has changed.
fn now(app: &App, thread: &ThreadRef) -> El {
    let c = &app.colors;
    let line = t3_activity::line(app, thread);
    let store = app.get::<Store>();
    let is_busy = store.thread(thread).is_some_and(|it| it.is_working());
    let step = line.filter(|line| is_busy || line.kind == Kind::Asks).map(|line| {
        let asks = line.kind == Kind::Asks;
        // The question itself is shown whole, right below.
        let words = if asks { t(app, "Waiting for your answer", &[]) } else { line.text.clone() };
        let color = if asks { c.attention } else { c.text_muted };
        (words, color)
    });
    // Nothing follows a thread that waits for its helpers, but the list says what it waits for.
    let waits = || {
        let facts = t3_sidebar_row::facts(app, thread)?;
        let waits = facts.status == ThreadStatus::Waiting;
        waits.then(|| facts.news(app, thread)).flatten().map(|news| news.text)
    };
    let step = step.or_else(|| waits().map(|words| (words, c.text_muted)));
    let step = step.map(|(words, color)| {
        text(words).font(font::SMALL).color(color).truncate().grow(1.0).min_w(0.0)
    });
    let lines = store.detail(thread).and_then(send::changed_lines).map(|[added, removed]| {
        let count = |words: String, color| text(words).font(font::MONO).color(color);
        row()
            .gap(6.0)
            .shrink_by(0.0)
            .child(count(format!("+{added}"), c.added))
            .child(count(format!("-{removed}"), c.removed))
    });
    row()
        .w_full()
        .h(20.0)
        .gap(8.0)
        .items_center()
        .shrink_by(0.0)
        .child(step.unwrap_or_else(|| el().grow(1.0)))
        .children(lines)
}

/// The approval or the question, with the buttons that answer it.
fn asks(app: &App, thread: &ThreadRef) -> Option<El> {
    let detail = app.get::<Store>().detail(thread)?;
    if let Some(pending) = detail.pending_requests().first() {
        let Some(request) = send::decidable(pending) else {
            return Some(elsewhere(app, thread));
        };
        return Some(approval(app, thread, pending, request));
    }
    let pending = detail.pending_questions().into_iter().next()?;
    let Some(question) = send::single(&pending) else {
        return Some(elsewhere(app, thread));
    };
    Some(options(app, thread, &pending.id, question))
}

fn elsewhere(app: &App, thread: &ThreadRef) -> El {
    let to = thread.clone();
    let open = Button::new(t(app, "Open the thread to answer", &[]))
        .key("open")
        .size(ButtonSize::Xs)
        .on_press(move |app, tx| enter(app, tx, &to));
    row().w_full().shrink_by(0.0).child(open.build(app))
}

/// All of what the agent wants to do, since nobody should allow what they cannot read.
fn approval(
    app: &App,
    thread: &ThreadRef,
    pending: &PendingRequestItem,
    request: &ApprovalRequest,
) -> El {
    let c = &app.colors;
    let wants = request.prompt.as_deref().map(str::trim).filter(|it| !it.is_empty());
    let wants = wants.or(request.reason.as_deref()).unwrap_or_default();
    let wants = text(t3_requests::spelled_out(wants)).font(font::MONO).color(c.text);
    let wants = col()
        .key("wants")
        .w_full()
        .max_h(64.0)
        .px(8.0)
        .py(5.0)
        .radius(8.0)
        .fill(c.text.alpha(0.05))
        .scroll(rune::ScrollSpec::default())
        .child(wants.w_full().wrap_anywhere());
    let sent = (thread.clone(), pending.id.clone());
    let is_sent = app.get::<Overview>().answered.contains(&sent);
    let button = |decision: Decision, label: &str, kind| {
        let option = match &request.options {
            Some(options) => {
                Some(options.iter().find(|it| Decision::parse(&it.decision) == decision)?)
            }
            None => None,
        };
        let (to, pending) = (thread.clone(), pending.clone());
        let mut button = Button::new(t_in(app, VERB, label, &[]))
            .key(decision.as_str())
            .kind(kind)
            .size(ButtonSize::Xs)
            .disabled(is_sent)
            .on_press(move |app, tx| send::decide(app, tx, &to, &pending, decision));
        if let Some(warning) = option.and_then(|it| it.warning.clone()) {
            button = button.lead(Icon::TriangleAlert).tooltip(warning);
        }
        // Enter goes into a thread or sends words. It must never allow anything by accident.
        let held = |_: &mut App, event: &KeyEvent, _: &mut Tx| event.key == Key::Enter;
        Some(button.build(app).on_key_preview(held))
    };
    let buttons = row()
        .gap(6.0)
        .children(button(Decision::Accept, "Approve", ButtonKind::Primary))
        .children(button(Decision::Decline, "Decline", ButtonKind::Secondary));
    col().w_full().gap(8.0).shrink_by(0.0).child(wants).child(buttons)
}

fn options(app: &App, thread: &ThreadRef, request: &t3_store::Id, question: &Question) -> El {
    let c = &app.colors;
    let is_sent = app.get::<Overview>().answered.contains(&(thread.clone(), request.clone()));
    let asked = text(question.question.trim().to_owned());
    let asked = asked.font(font::ROW_MEDIUM).color(c.text).w_full().wrap().max_lines(3);
    let options = question.options.iter().take(4).map(|option| {
        let value = option.value.clone().unwrap_or_else(|| option.label.clone());
        let (to, request, question) = (thread.clone(), request.clone(), question.id.clone());
        Button::new(option.label.clone())
            .key(format!("option-{}", option.label))
            .kind(ButtonKind::Secondary)
            .size(ButtonSize::Xs)
            .tooltip(option.description.clone())
            .disabled(is_sent)
            .on_press(move |app, tx| send::answer(app, tx, &to, &request, &question, &value))
            .build(app)
    });
    let options = row().w_full().gap(6.0).flex_wrap().children(options);
    let options = col()
        .key("options")
        .w_full()
        .max_h(58.0)
        .scroll(rune::ScrollSpec::default())
        .child(options);
    col().w_full().gap(8.0).shrink_by(0.0).child(asked).child(options)
}

/// Only the tile that takes what is typed has a field. The others show their words.
fn line(app: &App, thread: &ThreadRef, takes: &Takes) -> El {
    let c = &app.colors;
    let state = app.get::<Overview>();
    let empty = TextEdit::default();
    let edit = state.line(thread).unwrap_or(&empty);
    let many = state.picks.len();
    let hint = match takes {
        Takes::Message if many > 1 && state.picks.contains(thread) => {
            t(app, "Message all {count}", &[("count", many.to_string().into())])
        }
        Takes::Message => t_in(app, "placeholder, noun", "Message", &[]),
        Takes::Answer { .. } => t(app, "Your answer", &[]),
        Takes::Decision => t(app, "Reason to decline", &[]),
        Takes::Choice => t(app, "Pick one of the answers", &[]),
        Takes::Nothing => t(app, "Open the thread to answer", &[]),
    };
    if state.writer() != Some(thread) {
        let (words, color) = match edit.text.trim() {
            "" => (hint, c.text_faint),
            words => (words.to_owned(), c.text),
        };
        let target = thread.clone();
        return row()
            .key("words")
            .w_full()
            .h(FIELD)
            .px(10.0)
            .items_center()
            .shrink_by(0.0)
            .radius(10.0)
            .fill(c.text.alpha(0.05))
            .on_press(move |app: &mut App, tx: &mut Tx| crate::mark(app, tx, &target))
            .child(text(words).font(font::BODY).color(color).truncate().min_w(0.0));
    }
    let mine = thread.clone();
    let field = t3_ui::text_area(edit, hint.clone(), 1, 3)
        .placeholder(hint)
        .plain()
        .on_edit(move |app: &mut App| app.get_mut::<Overview>().line_mut(&mine))
        .on_key_preview(on_key)
        .build(&app.kit)
        .key(line_key(thread));
    let can_send = !edit.text.trim().is_empty();
    let sends = matches!(takes, Takes::Message | Takes::Answer { .. }).then(|| {
        let label = if many > 1 {
            t(app, "Send to {count}", &[("count", many.to_string().into())])
        } else {
            t(app, "Send message", &[])
        };
        let button = if many > 1 {
            Button::new(label).trail(Icon::ArrowUp)
        } else {
            Button::icon(Icon::ArrowUp, label)
        };
        let kind = if can_send { ButtonKind::Primary } else { ButtonKind::Secondary };
        let button = button.key("send").kind(kind).size(ButtonSize::Sm).pill().disabled(!can_send);
        row().h(FIELD).items_center().shrink_by(0.0).child(button.on_press(send::send).build(app))
    });
    row()
        .key("field")
        .w_full()
        .gap(6.0)
        .items_end()
        .shrink_by(0.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .min_h(FIELD)
                .px(2.0)
                .justify_center()
                .radius(10.0)
                .fill(c.composer)
                .border(1.0, c.composer_border)
                .child(field),
        )
        .children(sends)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tile_says_the_last_paragraph_in_plain_words() {
        assert_eq!(shown("First.\n\n## Done: `a.rs` is **ready**"), "Done: a.rs is ready");
        assert_eq!(shown("Look at this:\n\n```\n}\n```"), "Look at this:");
        assert_eq!(shown("Half a sent"), "Half a sent");
        assert_eq!(shown(""), "");
    }
}

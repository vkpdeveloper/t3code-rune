//! Draws one row. Messages, work and cards come from the crates that own them; the folds, the
//! working line and the dividers between turns are drawn here.

use std::sync::Arc;

use rune::{Cx, El, Sequence, TextStyle, Transition, Tx, col, el, row, text};
use t3_core::intent::Navigate;
use t3_core::{App, ChatPane, Route, ThreadRef};
use t3_prefs::{now_ms, t, tr};
use t3_settings_system::read_aloud;
use t3_store::{Id, Item, ItemBody, Status, Store, Timestamp};
use t3_ui::{
    Button, ButtonKind, ButtonSize, Icon, done_mark, font, icon, motion, waiting_mark, working_mark,
};

use crate::derive::{FoldLabel, Key, MoreAgents, Row, RowKind};
use crate::footer::{self, footer};
use crate::place;
use crate::state::{Laid, Lead, Timeline, row_key};

/// A line of prose, and one that stands for work.
const LINE: f32 = 23.0;
const WORK: f32 = 28.0;
const TEXT: TextStyle = TextStyle::new(13.5, 400.0).lh(22.0);
const MARK: f32 = 16.0;
/// A turn that begins with its answer should not flash "Thinking" first.
const THINKS_AFTER: f32 = 0.25;
/// A reply that has not grown for this long, in milliseconds, shows that work goes on.
const STALLS: i64 = 2_000;

fn item<'a>(app: &'a App, thread: &ThreadRef, id: &str) -> Option<&'a Arc<Item>> {
    app.get::<Store>().timeline(thread)?.item(id)
}

/// A row of the list, whole with its gap below.
pub fn list_row(app: &App, cx: &mut Cx<App>, thread: &ThreadRef, laid: &Laid, index: usize) -> El {
    let Some(it) = laid.row(index) else {
        let lead = laid.lead.as_ref().map(|lead| draw_lead(app, thread, lead));
        return col().key("lead").w_full().pb(16.0).no_scroll_anchor().children(lead);
    };
    let below = gap(app, thread, it, laid.row(index + 1));
    let pane = ChatPane::of(app, thread);
    let timeline = pane.get::<Timeline>(app);
    let streaming = matches!(&it.kind, RowKind::Assistant { item: id, .. }
        if item(app, thread, id).is_some_and(|item| item.is_streaming()));
    let mark = (timeline.marked.as_ref() == Some(&it.key)).then(|| {
        el().key("mark")
            .pin(Some(-10.0), Some(-6.0), Some(-10.0), Some(below - 6.0))
            .radius(8.0)
            .fill(app.colors.accent.alpha(0.12))
            .transition(Transition::opacity())
    });
    let whole = col()
        .key(row_key(pane, &it.key))
        .w_full()
        .pb(below)
        .hover_group()
        .children(mark)
        .child(draw(app, cx, thread, it));
    // An incoming reply already advances on each delta. Keep the viewport
    // pinned to its actual height without animating between successive lines.
    if streaming {
        let last = laid.row(index + 1).is_none();
        whole
            .children(last.then(|| stalled(app, cx, thread, it, below)).flatten())
            .instant_changes()
    } else if matches!(it.kind, RowKind::Working { .. } | RowKind::Thinking { .. }) {
        // Another line about the same work stands in the same place next, so these leave at once.
        let enter =
            if timeline.arrived.contains(&it.key) { motion::rise() } else { Transition::none() };
        let thinks = matches!(it.kind, RowKind::Thinking { .. });
        whole.transition(Transition::asymmetric(enter, Transition::none())).enter_delay(if thinks {
            THINKS_AFTER
        } else {
            0.0
        })
    } else if timeline.arrived.contains(&it.key) {
        whole.transition(motion::rise())
    } else {
        whole
    }
}

/// Below a reply that stopped growing, in the room that is there anyway, so nothing moves.
fn stalled(app: &App, cx: &Cx<App>, thread: &ThreadRef, row: &Row, below: f32) -> Option<El> {
    let reply = item(app, thread, row.item()?)?;
    let length = reply.text()?.len();
    let mut growth = ChatPane::of(app, thread).get::<Timeline>(app).growth.borrow_mut();
    let known = growth.as_ref().filter(|(id, before, _)| (id, *before) == (&reply.id, length));
    let at = match known {
        Some((_, _, at)) => *at,
        None => growth.insert((reply.id.clone(), length, now_ms())).2,
    };
    let silent = now_ms() - at;
    if silent < STALLS {
        cx.wake_at_unix(at + STALLS);
        return None;
    }
    let mark = working_mark(MARK, app.colors.link);
    // It is there already in a thread that opens later.
    let is_new = silent < STALLS + 1_000;
    let mark = if is_new { mark.sequence(Sequence::new(motion::APPEAR)) } else { mark };
    let mark = el().key("stalled").size(MARK, MARK).child(mark);
    Some(mark.pin(Some(0.0), None, None, Some(below - MARK - 10.0)))
}

/// Work and news read as one list: their lines touch, and everything else keeps its distance.
fn is_line(app: &App, thread: &ThreadRef, row: &Row) -> bool {
    match &row.kind {
        RowKind::Work { .. }
        | RowKind::Group { .. }
        | RowKind::Thinking { .. }
        | RowKind::Compaction { .. }
        | RowKind::Subagents { .. }
        | RowKind::AttemptFold { .. } => true,
        RowKind::Card { item: id } => item(app, thread, id).is_some_and(|item| {
            !matches!(item.body, ItemBody::ProposedPlan(_) | ItemBody::DynamicTool(_))
        }),
        _ => false,
    }
}

/// The space below a row, given the one that follows.
fn gap(app: &App, thread: &ThreadRef, row: &Row, next: Option<&Row>) -> f32 {
    let asks = |row: &Row| matches!(row.kind, RowKind::User { .. } | RowKind::Sending { .. });
    match &row.kind {
        RowKind::User { grouped: true, .. } => 0.0,
        // The message keeps a line of its own below for its actions.
        RowKind::User { .. } | RowKind::Sending { .. } => 4.0,
        RowKind::Assistant { footer: true, .. } => 16.0,
        RowKind::CatchUp(_) => 20.0,
        _ if next.is_some_and(asks) => 24.0,
        RowKind::Working { .. } | RowKind::TurnFold { .. } => 8.0,
        _ if is_line(app, thread, row) => match next {
            Some(next) if !is_line(app, thread, next) => 12.0,
            _ => 0.0,
        },
        RowKind::Card { .. } => 12.0,
        RowKind::Assistant { item: id, .. }
            if item(app, thread, id).is_none_or(|item| item.status != Status::Interrupted) =>
        {
            12.0
        }
        _ => 16.0,
    }
}

/// What the map of a turn's time needs. The line of a steer shows part of a turn, and gets none.
fn finished(row: &Row) -> Option<t3_time_map::Finished<'_>> {
    match &row.kind {
        RowKind::TurnFold { runs, label, elapsed, .. } if *label != FoldLabel::Continued => {
            Some(t3_time_map::Finished { runs, start: row.at, worked: *elapsed })
        }
        _ => None,
    }
}

/// About how tall a row is, for the scroll bar and jumps to rows never drawn.
pub fn estimate(app: &App, thread: &ThreadRef, row: &Row, next: Option<&Row>) -> f32 {
    let lines = |text: &str, width: usize| {
        let wrapped = text.lines().map(|line| 1 + line.len() / width);
        wrapped.sum::<usize>().max(1) as f32
    };
    let length = |id: &Id, width| {
        item(app, thread, id).and_then(|item| item.text()).map_or(1.0, |text| lines(text, width))
    };
    let content = match &row.kind {
        RowKind::User { item, .. } => (length(item, 78) * LINE).min(260.0) + 46.0,
        RowKind::Sending { .. } => 68.0,
        RowKind::Assistant { item, footer } => {
            length(item, 100) * (LINE + 4.0) + if *footer { 32.0 } else { 0.0 }
        }
        RowKind::Footer { .. } => 24.0,
        RowKind::Subagents { items, .. } => items.len() as f32 * WORK,
        RowKind::Card { item } => t3_timeline_cards::estimate(app, thread, item),
        RowKind::Setup => 2.0 * WORK,
        RowKind::BotNote(note) => lines(&note.text, 80) * LINE + 46.0,
        RowKind::TurnFold { open: true, .. } => {
            let map = finished(row).map(|it| t3_time_map::estimate(app, thread, &it));
            WORK + map.unwrap_or_default()
        }
        RowKind::CatchUp(news) => news.height(),
        _ => WORK,
    };
    content + gap(app, thread, row, next)
}

fn draw(app: &App, cx: &mut Cx<App>, thread: &ThreadRef, row: &Row) -> El {
    match &row.kind {
        RowKind::User { item, .. } => t3_timeline_user::row(app, cx, thread, item),
        RowKind::Sending { id } => {
            let message = app.get::<Store>().sending(thread).find(|message| message.id == *id);
            message.map_or_else(el, |it| t3_timeline_user::sending_row(app, thread, it))
        }
        RowKind::Assistant { item: id, footer } => match item(app, thread, id) {
            Some(item) => assistant(app, cx, thread, row, item, *footer),
            None => el(),
        },
        RowKind::Footer { item: id } => {
            let item = item(app, thread, id);
            item.map_or_else(el, |item| footer(app, thread, row, item, footer::Shown::Always))
        }
        RowKind::Work { item: id } => match item(app, thread, id) {
            Some(item) if t3_timeline_work::is_work(item) && !t3_timeline_cards::owns(item) => {
                t3_timeline_work::row(app, cx, thread, id)
            }
            Some(item) => t3_timeline_cards::item_row(app, cx, thread, item),
            None => el(),
        },
        RowKind::Group { items, active } => {
            t3_timeline_work::group(app, cx, thread, items, *active)
        }
        RowKind::Card { item: id } => {
            let card = t3_timeline_cards::row(app, cx, thread, id);
            let is_wide =
                item(app, thread, id).is_some_and(|it| t3_timeline_cards::may_be_wide(it));
            if is_wide { crate::view::widened(app, cx, thread, card) } else { card }
        }
        RowKind::BotNote(note) => t3_bots::note_row(app, cx, thread, note),
        RowKind::CatchUp(news) => crate::catch_up::draw(app, thread, news),
        RowKind::Thinking { waiting_on } => thinking(app, *waiting_on),
        RowKind::TurnFold { toggle, label, elapsed, agents, open, .. } => {
            let pane = ChatPane::of(app, thread);
            let finished = finished(row);
            let waited = finished.as_ref().and_then(|it| t3_time_map::waited(app, thread, it));
            let agents = (!*open && *agents > 0).then(|| agents_text(app, *agents));
            let notes = waited.into_iter().chain(agents);
            let line = turn_fold(app, pane, row, toggle, (*label, *elapsed), notes, *open);
            let map = finished.filter(|_| *open);
            match map.and_then(|it| t3_time_map::below(app, cx, thread, &it)) {
                Some(map) => col().w_full().gap(10.0).child(line).child(map),
                None => line,
            }
        }
        RowKind::AttemptFold { toggle, open } => {
            attempt_fold(app, ChatPane::of(app, thread), row, toggle, *open)
        }
        RowKind::Working { since, waiting, compacting, agents, preparing, carries_setup } => {
            let chip = t3_timeline_cards::setup(app, thread).filter(|_| *carries_setup);
            let chip = chip.map(|setup| t3_timeline_cards::setup_chip(app, thread, setup));
            let label = working_label(app, *since, *waiting, *compacting, *preparing);
            working(app, ChatPane::of(app, thread), row, label, agents.as_ref(), chip)
        }
        RowKind::Setup => match t3_timeline_cards::setup(app, thread) {
            Some(setup) => t3_timeline_cards::setup_card(app, thread, setup),
            None => el(),
        },
        RowKind::Compaction { item: id, active, .. } => match item(app, thread, id) {
            Some(item) if matches!(item.body, ItemBody::Compaction(_)) => {
                t3_timeline_cards::item_row(app, cx, thread, item)
            }
            _ => compacting(app, *active),
        },
        RowKind::Subagents { items, more } => {
            let agents = items.iter().map(|id| t3_timeline_cards::row(app, cx, thread, id));
            let agents: Vec<El> = agents.collect();
            let more =
                more.as_ref().map(|more| show_more(app, ChatPane::of(app, thread), row, more));
            col().w_full().children(agents).children(more)
        }
    }
}

fn assistant(
    app: &App,
    cx: &mut Cx<App>,
    thread: &ThreadRef,
    row: &Row,
    item: &Item,
    has_footer: bool,
) -> El {
    let ItemBody::AssistantMessage(message) = &item.body else { return el() };
    let content = if message.text.trim().is_empty() && !message.streaming {
        text(t(app, "(empty response)", &[])).font(font::BODY).color(app.colors.text_faint)
    } else {
        let streaming = item.is_streaming();
        let timeline = ChatPane::of(app, thread).get::<Timeline>(app);
        let marks = timeline
            .passage
            .as_ref()
            .filter(|(id, _)| *id == item.id)
            .map(|(_, marks)| marks.clone())
            .or_else(|| t3_thread_find::marks(app, thread, &item.id));
        let (words, marks) = (&message.text, marks.as_ref());
        if marks.is_none()
            && let Some(at) = read_aloud::position(app, thread, &item.id)
        {
            let reply =
                t3_markdown::reading(app, cx, &item.id, words, thread, &at.paragraph, &at.word);
            let (thread, id) = (thread.clone(), item.id.clone());
            reply.on_background_press(move |app: &mut App, tx: &mut Tx| {
                seek(app, tx, &thread, &id);
            })
        } else {
            t3_markdown::reply(app, cx, &item.id, words, streaming, thread, marks)
        }
    };
    let below = if has_footer {
        Some(footer(app, thread, row, item, footer::Shown::OnHover))
    } else if item.status == Status::Interrupted {
        Some(footer::ended(app, item.status))
    } else {
        None
    };
    col().w_full().child(content).children(below.map(|below| el().pt(6.0).child(below)))
}

fn seek(app: &App, tx: &mut Tx, thread: &ThreadRef, id: &Id) {
    let Some(reply) = item(app, thread, id).cloned() else { return };
    let words = read_aloud::word_ranges(app, thread, id);
    let thread = thread.clone();
    t3_markdown::clicked_word(
        app,
        tx,
        id,
        crate::state::viewport_key(&thread),
        words,
        move |app, tx, from| {
            let ItemBody::AssistantMessage(message) = &reply.body else { return };
            read_aloud::seek(app, tx, &thread, &reply.id, &message.text, from);
        },
    );
}

fn now_since(since: Timestamp) -> i64 {
    (now_ms() - since.0).max(0)
}

/// When the working line next reads differently.
pub fn next_tick(since: Timestamp) -> i64 {
    let elapsed = now_since(since);
    let step = if elapsed < 60_000 { 1_000 } else { 60_000 };
    since.0 + (elapsed / step + 1) * step
}

/// The line that closes a turn's work, over a hairline.
fn divider(app: &App, content: El) -> El {
    content
        .w_full()
        .min_h(WORK)
        .gap(6.0)
        .center_y()
        .pb(6.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], app.colors.hairline)
}

fn agents_text(app: &App, count: usize) -> El {
    let words = "{count, plural, one {{count} active agent} other {{count} active agents}}";
    let words = format!("· {}", t(app, words, &[("count", count.into())]));
    text(words).font(TEXT).color(app.colors.text_faint)
}

/// What a line says: the words, and a name that stays the same while only their numbers change.
type Words = (String, &'static str);

fn words(app: &App, (label, name): Words) -> El {
    text(label)
        .key(name)
        .font(TEXT.features("'tnum' 1"))
        .color(app.colors.text_muted)
        .group_color(app.colors.text)
        .transition(motion::step())
}

/// A mark in front of a turn's line, over those of the steps below it.
fn head_mark(mark: El, name: &str) -> El {
    row().size(MARK, MARK).mr(2.0).center().child(mark.key(name)).a11y_hidden()
}

fn fold_line(
    app: &App,
    pane: ChatPane,
    row_of: &Row,
    toggle: &Key,
    open: bool,
    mark: Option<El>,
    label: Words,
) -> El {
    let (toggle, key) = (toggle.clone(), row_of.key.clone());
    row()
        .key(format!("fold:{toggle}"))
        .role("button")
        .label(label.0.clone())
        .children(mark)
        .child(words(app, label))
        .on_press(move |app: &mut App, tx: &mut Tx| place::toggle(app, tx, pane, &toggle, &key))
        .expanded(open)
}

fn begins_to_wait(app: &App, pane: ChatPane) -> bool {
    !pane.get::<Timeline>(app).opened_waiting.get()
}

fn turn_fold(
    app: &App,
    pane: ChatPane,
    row: &Row,
    toggle: &Key,
    (kind, elapsed): (FoldLabel, Option<i64>),
    notes: impl IntoIterator<Item = El>,
    open: bool,
) -> El {
    let label = match elapsed {
        Some(elapsed) => {
            let words = match kind {
                FoldLabel::Worked => "Worked for {duration}",
                FoldLabel::Stopped => "You stopped after {duration}",
                FoldLabel::Continued => "Continued for {duration}",
                FoldLabel::Waiting => "Waiting for you",
            };
            t(app, words, &[("duration", tr(app).duration(elapsed).into())])
        }
        None => {
            let words = match kind {
                FoldLabel::Worked => "Worked",
                FoldLabel::Stopped => "You stopped this response",
                FoldLabel::Continued => "Continued",
                FoldLabel::Waiting => "Waiting for you",
            };
            t(app, words, &[])
        }
    };
    let time = tr(app).day_time(row.at.0, now_ms());
    let c = &app.colors;
    let (mark, name) = match kind {
        FoldLabel::Worked | FoldLabel::Continued => {
            (done_mark(14.0, c.text_faint).transition(motion::check()), "worked")
        }
        FoldLabel::Stopped => {
            (icon(Icon::CircleStop, 14.0).color(c.text_faint).transition(motion::pop()), "stopped")
        }
        FoldLabel::Waiting => (waiting_mark(app, begins_to_wait(app, pane)), "waits"),
    };
    let mark = Some(head_mark(mark, name));
    let line = fold_line(app, pane, row, toggle, open, mark, (label, name))
        .children(notes)
        .child(t3_ui::disclosure_chevron(app, open, 12.0))
        .child(el().grow(1.0))
        .child(motion::reveal_on_hover(
            text(time).font(font::SMALL).color(app.colors.text_faint),
            row_key(pane, &row.key),
        ));
    divider(app, line)
}

fn attempt_fold(app: &App, pane: ChatPane, row: &Row, toggle: &Key, open: bool) -> El {
    let label = (t(app, "Superseded attempt", &[]), "attempt");
    fold_line(app, pane, row, toggle, open, None, label)
        .min_h(WORK)
        .gap(6.0)
        .center_y()
        .child(
            text(format!("· {}", t(app, "Cut off by a steer", &[])))
                .font(TEXT)
                .color(app.colors.text_faint),
        )
        .child(t3_ui::disclosure_chevron(app, open, 12.0))
}

fn working_label(
    app: &App,
    since: Option<Timestamp>,
    waiting: bool,
    compacting: bool,
    preparing: bool,
) -> Words {
    // The first second is no time worth a number.
    let past = since.map(now_since).filter(|past| *past >= 1_000);
    match past {
        _ if waiting => (t(app, "Waiting for you", &[]), "waits"),
        _ if preparing => (t(app, "Waiting for the worktree", &[]), "prepares"),
        Some(past) => {
            let words = if compacting { "Compacting for {timer}" } else { "Working for {timer}" };
            (t(app, words, &[("timer", tr(app).working(past).into())]), "works")
        }
        None if compacting => (t(app, "Compacting…", &[]), "works"),
        None => (t(app, "Working...", &[]), "works"),
    }
}

/// `end` closes the line.
fn working(
    app: &App,
    pane: ChatPane,
    row_of: &Row,
    label: Words,
    agents: Option<&MoreAgents>,
    end: Option<El>,
) -> El {
    let c = &app.colors;
    let mark = match label.1 {
        "waits" => waiting_mark(app, begins_to_wait(app, pane)),
        "prepares" => icon(Icon::Circle, 14.0).color(c.text_faint),
        _ => working_mark(MARK, c.link).transition(motion::swap()),
    };
    let mark = head_mark(mark, label.1);
    let end = end.into_iter().flat_map(|end| [el().grow(1.0), end]);
    let Some(agents) = agents else {
        // Named as the fold that follows it is, so the one turns into the other.
        let line = row().key(format!("fold:{}", row_of.key)).child(mark).child(words(app, label));
        return divider(app, line.children(end));
    };
    let line = fold_line(app, pane, row_of, &agents.toggle, agents.open, Some(mark), label)
        .children((!agents.open && agents.count > 0).then(|| agents_text(app, agents.count)))
        .child(t3_ui::disclosure_chevron(app, agents.open, 12.0))
        .children(end);
    divider(app, line)
}

fn thinking(app: &App, waiting_on: usize) -> El {
    let label = match waiting_on {
        0 => t(app, "Thinking", &[]),
        count => {
            let words =
                "{count, plural, =1 {Waiting on a subagent} other {Waiting on {count} subagents}}";
            t(app, words, &[("count", count.into())])
        }
    };
    row()
        .min_h(WORK)
        .gap(8.0)
        .center_y()
        .child(working_mark(MARK, app.colors.link))
        .child(text(label).font(TEXT).color(app.colors.text_muted))
}

fn compacting(app: &App, active: bool) -> El {
    let label = if active { "Compacting context" } else { "Context compacted" };
    let rule = || el().grow(1.0).h(1.0).fill(app.colors.hairline);
    row()
        .w_full()
        .min_h(WORK)
        .gap(12.0)
        .center_y()
        .child(rule())
        .children(active.then(|| working_mark(14.0, app.colors.link)))
        .child(text(t(app, label, &[])).font(font::SMALL).color(app.colors.text_muted))
        .child(rule())
}

fn show_more(app: &App, pane: ChatPane, row_of: &Row, more: &MoreAgents) -> El {
    let (toggle, key) = (more.toggle.clone(), row_of.key.clone());
    let (label, chevron) = if more.open {
        (t(app, "Show less", &[]), Icon::ChevronUp)
    } else {
        (t(app, "Show {count} more", &[("count", more.count.into())]), Icon::ChevronDown)
    };
    let button = Button::new(label)
        .key(format!("more:{toggle}"))
        .kind(ButtonKind::GhostMuted)
        .size(ButtonSize::Xs)
        .trail(chevron)
        .on_press(move |app, tx| place::toggle(app, tx, pane, &toggle, &key))
        .build(app);
    // The button's own padding sits in the margin, so its words line up with the names above.
    row().pl(17.0).child(button)
}

fn draw_lead(app: &App, thread: &ThreadRef, lead: &Lead) -> El {
    match lead {
        Lead::Older => older(app, thread),
        Lead::Parent { thread, side_chat } => parent(app, thread, *side_chat),
    }
}

fn older(app: &App, thread: &ThreadRef) -> El {
    let detail = app.get::<Store>().detail(thread);
    let loading = detail.is_some_and(|detail| detail.is_loading_older());
    let error = detail.and_then(|detail| detail.older_error());
    let label = if loading { "Loading earlier turns…" } else { "Load earlier turns" };
    let thread = thread.clone();
    let button = Button::new(t(app, label, &[]))
        .key("load-older")
        .kind(ButtonKind::GhostMuted)
        .size(ButtonSize::Xs)
        .disabled(loading)
        .on_press(move |app, _| t3_store::load_older(app, &thread))
        .build(app);
    let error = error.map(|error| {
        text(error.to_owned())
            .font(font::SMALL)
            .color(app.colors.error)
            .wrap()
            .align(rune::Align::Center)
    });
    col().w_full().items_center().gap(4.0).child(button).children(error)
}

fn parent(app: &App, thread: &ThreadRef, side_chat: bool) -> El {
    let title = app.get::<Store>().thread(thread).map(|parent| parent.title.clone());
    let (words, mark) =
        if side_chat { ("Context from", Icon::MessagesSquare) } else { ("Subagent of", Icon::Bot) };
    let c = &app.colors;
    let thread = thread.clone();
    let rule = || el().grow(1.0).min_w(12.0).h(1.0).fill(c.hairline);
    let link = row()
        .key("parent-thread")
        .hover_group()
        .role("button")
        .label(t(app, "Open parent thread", &[]))
        .shrink()
        .gap(6.0)
        .center_y()
        .child(icon(mark, 13.0).color(c.text_faint))
        .child(text(t(app, words, &[])).font(font::SMALL).color(c.text_faint))
        .child(
            text(title.unwrap_or_default())
                .font(font::SMALL_MEDIUM)
                .color(c.text_muted)
                .group_color(c.text)
                .truncate()
                .shrink(),
        )
        .on_press(move |app: &mut App, tx: &mut Tx| {
            app.emit(tx, Navigate(Route::Thread(thread.clone())));
        });
    row().w_full().gap(10.0).center_y().child(rule()).child(link).child(rule())
}

//! Coming back to a thread that went on without the person: the line where they stopped reading,
//! and a message under it with what happened since. Facts the thread already has, no summary.
//!
//! How far the person read is kept on this device. The server only knows when they last looked.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use rune::{El, Tx, col, el, row, text};
use serde::{Deserialize, Serialize};
use t3_core::{App, ChatPane, ThreadRef};
use t3_prefs::{now_ms, t, tr, ui_state};
use t3_store::{Id, Item, ItemBody, Run, Status, Store, ThreadDetail, Timestamp};
use t3_ui::{Icon, font, icon};

use crate::derive::{Row, RowKind};
use crate::place;
use crate::state::{Laid, Timeline, laid, row_key, viewport_key};

pub const ROW: &str = "stopped-here";
const STORED: &str = "timeline.stops";
/// Threads left longer ago open as if they were new.
const KEPT: usize = 200;
/// Where the line lands, so that the last thing read stays in sight above it.
pub const ABOVE: f32 = 104.0;
const FACT: f32 = 32.0;
/// Time for the list to come on screen with the line in it.
const LAND: Duration = Duration::from_millis(120);
/// A jump has landed by then.
const GLIDE: Duration = Duration::from_millis(700);
/// How much history is worth fetching to find the line.
const MOST_ROWS: usize = 2000;

/// The newest item the person has read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub item: Id,
    pub at: Timestamp,
}

/// How a thread was left.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stop {
    read: Mark,
    /// The newest item there was, read or not.
    newest: Id,
    left: i64,
    /// The last visit the server knew of. A later one was made on another device.
    visited: Option<Timestamp>,
}

/// Oldest first.
#[derive(Default)]
pub struct Stops(Vec<(String, Stop)>);

impl Stops {
    pub fn load(app: &App) -> Self {
        Self(ui_state::get(app, STORED).unwrap_or_default())
    }

    fn get(&self, thread: &ThreadRef) -> Option<&Stop> {
        let name = name(thread);
        self.0.iter().find(|(thread, _)| *thread == name).map(|(_, stop)| stop)
    }

    fn put(&mut self, thread: &ThreadRef, stop: Stop) {
        let name = name(thread);
        self.0.retain(|(thread, _)| *thread != name);
        self.0.push((name, stop));
        let over = self.0.len().saturating_sub(KEPT);
        self.0.drain(..over);
    }
}

fn name(thread: &ThreadRef) -> String {
    format!("{}:{}", thread.environment, thread.thread)
}

/// The line, until it is read past.
#[derive(Clone, Debug, PartialEq)]
pub struct CatchUp {
    mark: Mark,
    left: i64,
    /// What waited for the person. Once that is answered they know where things stand.
    asks: Option<Id>,
    place: Seen,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Seen {
    /// On its way there, so what is on screen meanwhile says nothing.
    Landing,
    /// Not on screen yet, or left behind by a jump.
    Away,
    /// A jump takes off from it.
    Leaving,
    /// On screen. Scrolling on from here reads past it.
    Here,
}

impl Seen {
    /// The next state once `card` is in sight or not. None when it was read past.
    fn next(self, in_sight: bool, above: bool) -> Option<Self> {
        match (self, in_sight) {
            (Self::Landing, _) => Some(Self::Landing),
            (Self::Leaving, true) => Some(Self::Leaving),
            (Self::Leaving | Self::Away, false) => Some(Self::Away),
            (_, true) => Some(Self::Here),
            (Self::Here, false) => (!above).then_some(Self::Here),
        }
    }
}

impl CatchUp {
    /// What the rows depend on.
    pub fn mark(&self) -> &Mark {
        &self.mark
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    Question,
    Approval,
}

/// What happened since.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct News {
    left: i64,
    turns: usize,
    last_turn: Option<(Id, Timestamp)>,
    files: usize,
    lines: (u64, u64),
    last_file: Option<Id>,
    asks: Vec<(Ask, Id, String)>,
}

impl News {
    fn facts(&self) -> usize {
        usize::from(self.turns > 0)
            + usize::from(self.files > 0)
            + usize::from(!self.asks.is_empty())
    }

    pub fn height(&self) -> f32 {
        let card = if self.facts() > 0 { 22.0 } else { 0.0 };
        18.0 + card + self.facts() as f32 * FACT
    }
}

/// Rows that say something new, unlike the clock, a fold or the actions of an answer.
pub fn is_news(row: &Row) -> bool {
    !matches!(
        row.kind,
        RowKind::CatchUp(_)
            | RowKind::Footer { .. }
            | RowKind::Working { .. }
            | RowKind::Thinking { .. }
            | RowKind::TurnFold { .. }
            | RowKind::AttemptFold { .. }
            | RowKind::Setup
            | RowKind::Sending { .. }
    )
}

/// The newest item a row holds.
fn newest_in(row: &Row) -> Option<&Id> {
    match &row.kind {
        RowKind::Group { items, .. } => items.last(),
        RowKind::Subagents { items, .. } => items.last(),
        _ => row.item(),
    }
}

/// The place of the first row after what was read.
pub fn unread_from(rows: &[Row], mark: &Mark) -> Option<usize> {
    if let Some(read) = rows.iter().rposition(|row| row.shows(&mark.item)) {
        return Some(read + 1);
    }
    // It went into the fold of its turn, which stands above what is new.
    rows.iter().position(|row| is_news(row) && row.at > mark.at)
}

fn mark_of(detail: &ThreadDetail, id: &Id) -> Option<Mark> {
    let item = detail.item(id)?;
    Some(Mark { item: id.clone(), at: item.started_at.unwrap_or(item.updated_at) })
}

/// The newest row among these, without a reply still being written when `whole` is asked for.
fn newest(detail: &ThreadDetail, rows: &[Row], whole: bool) -> Option<Mark> {
    let written = |id: &&Id| !whole || detail.item(id).is_some_and(|item| !item.is_streaming());
    mark_of(detail, rows.iter().rev().filter_map(newest_in).find(written)?)
}

/// Puts the line and its message among the rows.
pub fn place_row(rows: &mut Vec<Row>, detail: &ThreadDetail, catch_up: &CatchUp) {
    let Some(at) = unread_from(rows, &catch_up.mark) else { return };
    let mut news = news(detail, &catch_up.mark);
    news.left = catch_up.left;
    let kind = RowKind::CatchUp(Arc::new(news));
    rows.insert(at, Row { key: ROW.into(), run: None, at: catch_up.mark.at, kind });
}

/// The items after what was read. The files are saved after an answer, which is no news of it.
fn items_after<'a>(detail: &'a ThreadDetail, mark: &Mark) -> Vec<&'a Arc<Item>> {
    let after = detail.index_of(&mark.item).map_or(0, |at| at + 1);
    let items = detail.rows()[after..].iter().filter_map(|row| detail.item(&row.item));
    items.filter(|item| !matches!(item.body, ItemBody::Checkpoint(_))).collect()
}

fn finished_runs<'a>(detail: &'a ThreadDetail, items: &[&Arc<Item>]) -> Vec<&'a Run> {
    let touched: HashSet<&Id> = items.iter().filter_map(|item| item.run_id.as_ref()).collect();
    let is_done = |run: &&Run| run.status == Status::Completed && run.completed_at.is_some();
    detail.runs.iter().filter(is_done).filter(|run| touched.contains(&run.id)).collect()
}

fn news(detail: &ThreadDetail, mark: &Mark) -> News {
    let items = items_after(detail, mark);
    let finished = finished_runs(detail, &items);
    let mut news = News { turns: finished.len(), ..News::default() };
    if let Some(run) = finished.iter().max_by_key(|run| run.completed_at) {
        let of_run = || items.iter().rev().filter(|item| item.run_id.as_ref() == Some(&run.id));
        let answer = of_run().find(|item| matches!(item.body, ItemBody::AssistantMessage(_)));
        let last = answer.or_else(|| of_run().next());
        news.last_turn = last.map(|item| (item.id.clone(), run.completed_at.unwrap_or_default()));
    }

    let mut paths: HashSet<&str> = HashSet::new();
    for item in items.iter().filter(|item| item.status == Status::Completed) {
        let ItemBody::FileChange(edit) = &item.body else { continue };
        if edit.changes.is_empty() {
            paths.insert(&edit.file_name);
        }
        paths.extend(edit.changes.iter().map(|change| &*change.path));
        news.lines.0 += edit.additions.unwrap_or(0);
        news.lines.1 += edit.deletions.unwrap_or(0);
        news.last_file = Some(item.id.clone());
    }
    news.files = paths.len();
    if news.lines == (0, 0) {
        // Some agents do not count lines, and a command changes files without saying so. Both show
        // in what the server saved after the turn.
        let mut saved: HashMap<&str, (u64, u64)> = HashMap::new();
        for run in &finished {
            for file in detail.run_checkpoint(run).into_iter().flat_map(|saved| &saved.files) {
                let lines = saved.entry(&file.path).or_default();
                *lines = (lines.0 + file.additions, lines.1 + file.deletions);
            }
        }
        if !saved.is_empty() {
            news.files = saved.len();
            news.lines = saved.values().fold((0, 0), |sum, it| (sum.0 + it.0, sum.1 + it.1));
        }
        let answer = news.last_turn.as_ref().map(|(item, _)| item.clone());
        news.last_file = news.last_file.or(answer);
    }

    for asks in detail.pending_questions() {
        let ItemBody::UserInputRequest(body) = &asks.item.body else { continue };
        let words = body.questions.first().map(|it| it.question.clone()).unwrap_or_default();
        news.asks.push((Ask::Question, asks.item.id.clone(), words));
    }
    for asks in detail.pending_requests() {
        let ItemBody::ApprovalRequest(body) = &asks.item.body else { continue };
        let words = body.reason.clone().or(body.prompt.clone()).unwrap_or_default();
        news.asks.push((Ask::Approval, asks.item.id.clone(), words));
    }
    news
}

fn waits(detail: &ThreadDetail) -> Option<Id> {
    let question = detail.pending_questions().into_iter().next().map(|it| it.id);
    question.or_else(|| detail.pending_requests().into_iter().next().map(|it| it.id))
}

/// Saves how far the person read `thread`, which is still the one on screen.
pub fn leave(app: &mut App, pane: ChatPane, thread: &ThreadRef) {
    let timeline = pane.get::<Timeline>(app);
    // One left before it went back to its place keeps how it was left the time before.
    if timeline.goal.is_some() || timeline.open.as_ref().is_some_and(|open| open != thread) {
        return;
    }
    let (Some(rows), at_end) = (timeline.last(), !timeline.far) else { return };
    let read = timeline.read.clone();
    let store = app.get::<Store>();
    let Some(detail) = store.detail(thread).filter(|detail| detail.is_loaded()) else { return };
    let Some(newest) = newest(detail, &rows.rows, true) else { return };
    let is_whole = |mark: &Mark| detail.item(&mark.item).is_some_and(|item| !item.is_streaming());
    let read = read.filter(|read| !at_end && is_whole(read)).unwrap_or_else(|| newest.clone());
    let visited = store.thread(thread).and_then(|thread| thread.last_visited_at);
    let stop = Stop { read, newest: newest.item, left: now_ms(), visited };
    if at_end {
        pane.get_mut::<Timeline>(app).memory(thread).catch_up = None;
    }
    if app.try_get::<Stops>().is_none() {
        return;
    }
    let stops = app.get_mut::<Stops>();
    stops.put(thread, stop);
    let stops = std::mem::take(&mut stops.0);
    ui_state::set(app, STORED, &stops);
    app.get_mut::<Stops>().0 = stops;
}

/// Saves the threads on screen as the app ends.
pub fn leave_all(app: &mut App) {
    for pane in [ChatPane::Main, ChatPane::Side] {
        if let Some(thread) = pane.get::<Timeline>(app).open.clone() {
            leave(app, pane, &thread);
        }
    }
}

pub enum Return {
    /// Nothing to catch up on: the thread opens as it always did.
    Nothing,
    /// The line is not in the part of the thread that has arrived.
    Older,
    Line,
}

/// Whether there is a newer row than when the person left. The server also adds items that have no
/// row, such as the files it saves after an answer.
fn moved_on(detail: &ThreadDetail, rows: &[Row], newest_then: &Id) -> bool {
    newest(detail, rows, true).is_some_and(|newest| newest.item != *newest_then)
}

/// Decides whether the thread moved on enough to show the line, and sets it.
pub fn come_back(app: &mut App, thread: &ThreadRef, rows: &Laid) -> Return {
    let pane = ChatPane::of(app, thread);
    let Some(stop) = app.try_get::<Stops>().and_then(|stops| stops.get(thread)).cloned() else {
        return Return::Nothing;
    };
    let timeline = pane.get::<Timeline>(app);
    let (height, elsewhere) = (timeline.height.get(), timeline.visited_before);
    let Some(detail) = app.get::<Store>().detail(thread) else { return Return::Nothing };
    if detail.index_of(&stop.newest).is_none() {
        let older = detail.has_older() && detail.older_error().is_none();
        let older = older && detail.rows().len() < MOST_ROWS;
        return if older { Return::Older } else { Return::Nothing };
    }
    let moved_on = moved_on(detail, &rows.rows, &stop.newest);
    let mark = read_elsewhere(detail, &stop, elsewhere).unwrap_or(stop.read);
    let from = unread_from(&rows.rows, &mark).filter(|_| moved_on);
    let new = from.map_or(&[][..], |from| &rows.rows[from..]);
    let turns = finished_runs(detail, &items_after(detail, &mark)).len();
    let asks = waits(detail);
    let tall: f32 = new
        .iter()
        .enumerate()
        .map(|(at, row)| crate::rows::estimate(app, thread, row, new.get(at + 1)))
        .sum();
    // One short answer is read at a glance, where it always was.
    let worth = new.iter().any(is_news) && (turns > 1 || tall > height);

    let timeline = pane.get_mut::<Timeline>(app);
    timeline.read = Some(mark.clone());
    if moved_on {
        timeline.memory(thread).catch_up =
            worth.then_some(CatchUp { mark, left: stop.left, asks, place: Seen::Away });
    }
    if worth { Return::Line } else { Return::Nothing }
}

/// What a later visit on another device had on its screen counts as read.
fn read_elsewhere(detail: &ThreadDetail, stop: &Stop, visit: Option<Timestamp>) -> Option<Mark> {
    let visit = visit.filter(|visit| Some(*visit) > stop.visited)?;
    let read = detail.index_of(&stop.read.item).map_or(0, |at| at + 1);
    let mut items =
        detail.rows().get(read..)?.iter().rev().filter_map(|row| detail.item(&row.item));
    let seen = items.find(|item| item.updated_at <= visit)?;
    mark_of(detail, &seen.id)
}

/// Follows what the person reads, as other rows come on screen. Returns whether the page reads
/// differently.
pub fn follow(app: &mut App, pane: ChatPane, thread: &ThreadRef, rows: &Laid) -> bool {
    let store = app.get::<Store>();
    let Some(detail) = store.timeline(thread) else { return false };
    let timeline = pane.get::<Timeline>(app);
    // Until it is back at its place, what is on screen was not looked at.
    let is_back = timeline.goal.is_none() && timeline.open.as_ref() == Some(thread);
    let (visible, offset) = (&timeline.visible, rows.offset());
    if !is_back || visible.is_empty() {
        return false;
    }
    let catch_up = timeline.memories.get(thread).and_then(|memory| memory.catch_up.as_ref());
    let before = catch_up.map(|it| it.place);
    let card = rows.rows.iter().position(|row| &*row.key == ROW).map(|at| at + offset);
    let after = match (before, card) {
        (Some(seen), Some(card)) => seen.next(visible.contains(&card), card < visible.start),
        _ => before,
    };
    // A tall row that ends below the screen is not read yet, unless the end is followed.
    let is_cut = timeline.far && timeline.whole.end < visible.end;
    let end = (visible.end - usize::from(is_cut)).saturating_sub(offset).min(rows.rows.len());
    // A jump shows a part of the thread, and what it skipped is still to read.
    let reads = matches!(after, None | Some(Seen::Here));
    let read = newest(detail, &rows.rows[..end], false).filter(|_| reads);
    let place = |mark: &Mark| unread_from(&rows.rows, mark);
    let known = timeline.read.as_ref().and_then(place);
    let read = read.filter(|read| known.is_none() || place(read) > known);

    let timeline = pane.get_mut::<Timeline>(app);
    timeline.read = read.or(timeline.read.take());
    if before != after {
        let catch_up = &mut timeline.memory(thread).catch_up;
        match (after, catch_up.as_mut()) {
            (Some(place), Some(catch_up)) => catch_up.place = place,
            _ => *catch_up = None,
        }
    }
    count(timeline, rows) || before != after
}

/// Counts what came in below what was read.
pub fn count(timeline: &mut Timeline, rows: &Laid) -> bool {
    let from = timeline.read.as_ref().and_then(|read| unread_from(&rows.rows, read));
    let below = from.map_or(0, |from| {
        // The steps of a finished turn count as little when its fold is opened as when it is not.
        let folds = rows.rows.iter().filter(|row| matches!(row.kind, RowKind::TurnFold { .. }));
        let folded: HashSet<&Id> = folds.filter_map(|row| row.run.as_ref()).collect();
        let is_step = |row: &Row| {
            let stays = matches!(
                row.kind,
                RowKind::User { .. }
                    | RowKind::Assistant { footer: true, .. }
                    | RowKind::Card { .. }
            );
            !stays && row.run.as_ref().is_some_and(|run| folded.contains(run))
        };
        rows.rows[from..].iter().filter(|row| is_news(row) && !is_step(row)).count()
    });
    std::mem::replace(&mut timeline.below, below) != below
}

/// Takes the line away for good.
pub fn dismiss(app: &mut App, pane: ChatPane, thread: &ThreadRef) {
    pane.get_mut::<Timeline>(app).memory(thread).catch_up = None;
}

/// Takes the line away once what waited has its answer.
pub fn answered(app: &mut App, pane: ChatPane, thread: &ThreadRef) {
    let memories = &pane.get::<Timeline>(app).memories;
    let Some(catch_up) = memories.get(thread).and_then(|memory| memory.catch_up.as_ref()) else {
        return;
    };
    let now = app.get::<Store>().detail(thread).and_then(waits);
    if catch_up.asks == now {
        return;
    }
    let done = catch_up.asks.is_some();
    let memory = pane.get_mut::<Timeline>(app).memory(thread);
    if done {
        memory.catch_up = None;
    } else if let Some(catch_up) = &mut memory.catch_up {
        catch_up.asks = now;
    }
}

/// Whether a jump left the line behind.
pub fn is_away(app: &App, pane: ChatPane, thread: &ThreadRef) -> bool {
    let memory = pane.get::<Timeline>(app).memories.get(thread);
    memory.and_then(|memory| memory.catch_up.as_ref()).is_some_and(|it| it.place == Seen::Away)
}

/// Leaves the line behind without counting it as read.
pub fn step_away(app: &mut App, pane: ChatPane, thread: &ThreadRef) {
    let Some(catch_up) = &mut pane.get_mut::<Timeline>(app).memory(thread).catch_up else { return };
    if catch_up.place != Seen::Here {
        return;
    }
    catch_up.place = Seen::Leaving;
    let thread = thread.clone();
    t3_ui::after(app, GLIDE, move |app, _| {
        // The jump was so short that the line never left the screen.
        if let Some(catch_up) = &mut pane.get_mut::<Timeline>(app).memory(&thread).catch_up
            && catch_up.place == Seen::Leaving
        {
            catch_up.place = Seen::Here;
        }
    });
}

/// Goes to the line.
pub fn back(app: &mut App, tx: &mut Tx, pane: ChatPane, thread: &ThreadRef) {
    if laid(app, thread).is_none_or(|laid| laid.find(ROW).is_none()) {
        return;
    }
    if let Some(catch_up) = &mut pane.get_mut::<Timeline>(app).memory(thread).catch_up {
        catch_up.place = Seen::Landing;
    }
    scroll_to_line(tx, pane, thread);
    settle(app, pane, thread.clone());
}

fn scroll_to_line(tx: &mut Tx, pane: ChatPane, thread: &ThreadRef) {
    tx.release_stick_bottom(viewport_key(thread));
    tx.scroll_key_to(row_key(pane, ROW), ABOVE);
}

/// A list that was not on screen yet could not be told to let go of its end, and would jump there
/// with the next row. So this tells it again once it is.
fn settle(app: &mut App, pane: ChatPane, thread: ThreadRef) {
    t3_ui::after(app, LAND, move |app, tx| {
        let timeline = pane.get::<Timeline>(app);
        let catch_up = timeline.memories.get(&thread).and_then(|memory| memory.catch_up.as_ref());
        let is_landing = catch_up.is_some_and(|it| it.place == Seen::Landing);
        if !is_landing || timeline.open.as_ref() != Some(&thread) {
            return;
        }
        let Some(laid) = laid(app, &thread) else { return };
        let line = laid.rows.iter().position(|row| &*row.key == ROW);
        let visible = &timeline.visible;
        if visible.is_empty() {
            return settle(app, pane, thread);
        }
        if line.is_some_and(|line| visible.contains(&(line + laid.offset()))) {
            tx.release_stick_bottom(viewport_key(&thread));
        } else {
            scroll_to_line(tx, pane, &thread);
        }
        if let Some(catch_up) = &mut pane.get_mut::<Timeline>(app).memory(&thread).catch_up {
            catch_up.place = Seen::Here;
        }
    });
}

pub fn draw(app: &App, thread: &ThreadRef, news: &News) -> El {
    let c = &app.colors;
    let words = tr(app);
    let now = now_ms();
    let rule = || el().grow(1.0).min_w(12.0).h(1.0).fill(c.accent.alpha(0.45));
    let ago = words.ago(news.left, now);
    let line = row()
        .w_full()
        .h(18.0)
        .gap(12.0)
        .center_y()
        .child(rule())
        .child(
            text(t(app, "You stopped here, {ago}", &[("ago", ago.into())]))
                .font(font::SMALL)
                .color(c.link),
        )
        .child(rule());

    let faint = |words: String| text(words).font(font::ROW).color(c.text_faint).truncate().shrink();
    let fact = |key: &str, mark: El, label: String, more: El, item: Option<&Id>| {
        let (thread, item) = (thread.clone(), item.cloned());
        row()
            .key(format!("catch-up-{key}"))
            .role("button")
            .label(label.clone())
            .w_full()
            .h(FACT)
            .px(8.0)
            .gap(10.0)
            .radius(8.0)
            .center_y()
            .hover_fill(c.row_hover)
            .child(mark)
            .child(text(label).font(font::ROW).color(c.text).shrink_by(0.0))
            .child(el().grow(1.0))
            .child(more)
            .on_press(move |app: &mut App, tx: &mut Tx| {
                let Some(item) = &item else { return };
                place::reveal(app, tx, &thread, item, None);
            })
    };
    let quiet = |mark| icon(mark, 16.0).color(c.text_muted);
    let turns = (news.turns > 0).then(|| {
        let label = "{count, plural, one {{count} turn finished} other {{count} turns finished}}";
        let label = t(app, label, &[("count", news.turns.into())]);
        let at = news.last_turn.as_ref().map(|(_, at)| words.ago(at.0, now)).unwrap_or_default();
        let more = match news.turns {
            1 => at,
            _ => t(app, "Last one {ago}", &[("ago", at.into())]),
        };
        let item = news.last_turn.as_ref().map(|(item, _)| item);
        fact("turns", quiet(Icon::Check), label, faint(more), item)
    });
    let files = (news.files > 0).then(|| {
        let label = "{count, plural, one {{count} file changed} other {{count} files changed}}";
        let label = t(app, label, &[("count", news.files.into())]);
        let count = |sign: &str, count: u64, color| {
            let style = font::ROW.features("'tnum' 1");
            (count > 0).then(|| text(format!("{sign}{count}")).font(style).color(color))
        };
        let more = row().gap(6.0).children(count("+", news.lines.0, c.added)).children(count(
            "-",
            news.lines.1,
            c.removed,
        ));
        fact("files", quiet(Icon::FilePenLine), label, more, news.last_file.as_ref())
    });
    let asks = news.asks.first().map(|(kind, item, words)| {
        let (label, mark) = match kind {
            Ask::Question => (
                "{count, plural, one {{count} question waits} other {{count} questions wait}}",
                Icon::MessageCircleQuestion,
            ),
            Ask::Approval => (
                "{count, plural, one {{count} approval waits} other {{count} approvals wait}}",
                Icon::ShieldQuestion,
            ),
        };
        let count = news.asks.iter().filter(|(other, ..)| other == kind).count();
        let label = t(app, label, &[("count", count.into())]);
        let mark = icon(mark, 16.0).color(c.attention);
        let line = words.split_whitespace().collect::<Vec<_>>().join(" ");
        fact("asks", mark, label, faint(line), Some(item))
    });
    let card = col()
        .w_full()
        .padding(5.0)
        .radius(12.0)
        .fill(c.message)
        .border(1.0, c.hairline)
        .children(turns)
        .children(files)
        .children(asks);
    col().w_full().gap(10.0).child(line).children((news.facts() > 0).then_some(card))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::derive::Key;

    fn row(key: &str, at: i64, kind: RowKind) -> Row {
        Row { key: key.into(), run: None, at: Timestamp(at), kind }
    }

    fn says(id: &str, at: i64) -> Row {
        row(id, at, RowKind::Assistant { item: id.into(), footer: false })
    }

    fn asks(id: &str, at: i64) -> Row {
        row(id, at, RowKind::User { item: id.into(), grouped: false })
    }

    fn fold(at: i64) -> Row {
        let toggle: Key = "turn-fold:1".into();
        let label = crate::derive::FoldLabel::Worked;
        let (runs, elapsed) = ([].into(), None);
        row("fold", at, RowKind::TurnFold { runs, toggle, label, elapsed, agents: 0, open: false })
    }

    fn mark(item: &str, at: i64) -> Mark {
        Mark { item: item.into(), at: Timestamp(at) }
    }

    #[test]
    fn the_line_goes_right_after_what_was_read() {
        let rows = [asks("q", 1), fold(2), says("a", 9)];
        // Only the message was read, so the whole turn is new.
        assert_eq!(unread_from(&rows, &mark("q", 1)), Some(1));
        assert_eq!(unread_from(&rows, &mark("a", 9)), Some(3));
        // The step that was read went into the fold, and the answer came later.
        assert_eq!(unread_from(&rows, &mark("step", 5)), Some(2));
        // All there is was read, and then folded or taken back.
        assert_eq!(unread_from(&rows, &mark("gone", 10)), None);
    }

    #[test]
    fn a_group_that_grew_was_read_as_far_as_it_went() {
        let items: Arc<[Id]> = ["one".into(), "two".into()].into();
        let rows = [row("work:one", 1, RowKind::Group { items, active: true }), says("a", 3)];
        assert_eq!(unread_from(&rows, &mark("one", 1)), Some(1));
        assert_eq!(newest_in(&rows[0]).map(|id| &**id), Some("two"));
    }

    #[test]
    fn only_scrolling_past_the_line_reads_it_and_a_jump_does_not() {
        // It opens out of sight for a moment, then it is there, then it is scrolled past.
        assert_eq!(Seen::Away.next(false, true), Some(Seen::Away));
        assert_eq!(Seen::Away.next(true, false), Some(Seen::Here));
        assert_eq!(Seen::Here.next(false, true), None);
        // Scrolling up from it is not reading past it.
        assert_eq!(Seen::Here.next(false, false), Some(Seen::Here));
        // Until it has landed, the end can be on screen for a moment.
        assert_eq!(Seen::Landing.next(false, true), Some(Seen::Landing));
        // A link takes off while the line is still in sight.
        assert_eq!(Seen::Leaving.next(true, false), Some(Seen::Leaving));
        assert_eq!(Seen::Leaving.next(false, true), Some(Seen::Away));
    }

    #[test]
    fn the_count_leaves_out_folds_and_the_clock() {
        let working = RowKind::Working {
            since: None,
            waiting: false,
            compacting: false,
            agents: None,
            preparing: false,
            carries_setup: false,
        };
        let rows = vec![says("a", 1), fold(2), says("b", 3), asks("c", 4), row("w", 5, working)];
        let laid = Laid { version: 1, lead: None, rows, turns: Vec::new() };
        let mut timeline = Timeline::default();
        timeline.read.replace(mark("a", 1));
        assert!(count(&mut timeline, &laid));
        assert_eq!(timeline.below, 2);
        assert!(!count(&mut timeline, &laid));
        // Opening a finished turn brings its steps in sight, and no news.
        let step = |run: &str| Row { run: Some(run.into()), ..says("step", 2) };
        let opened = [says("a", 1), Row { run: Some("run".into()), ..fold(2) }, step("run")];
        let rows = opened.into_iter().chain([step("live"), says("b", 3), asks("c", 4)]).collect();
        let laid = Laid { rows, ..laid };
        count(&mut timeline, &laid);
        assert_eq!(timeline.below, 3);
        timeline.read.replace(mark("c", 4));
        count(&mut timeline, &laid);
        assert_eq!(timeline.below, 0);
    }

    #[test]
    fn the_facts_are_those_since_the_line() {
        let item = |id: &str, run: &str, kind: &str, more: serde_json::Value| {
            let mut item = serde_json::json!({
                "id": id, "threadId": "t", "runId": run, "type": kind, "status": "completed",
                "ordinal": 0, "updatedAt": "2026-12-25T09:41:05.215Z",
            });
            item.as_object_mut().unwrap().extend(more.as_object().cloned().unwrap());
            Item::from_wire(item).unwrap()
        };
        let text = serde_json::json!({ "messageId": "m", "text": "Done", "streaming": false });
        let edit = |file: &str, added: Option<u64>| serde_json::json!({ "fileName": file, "additions": added, "deletions": added });
        let items = |added| {
            vec![
                item("e1", "one", "file_change", edit("old.rs", added)),
                item("a1", "one", "assistant_message", text.clone()),
                // Saved after the answer that was read, so that turn is not news.
                item("c1", "one", "checkpoint", serde_json::json!({ "checkpointId": "1" })),
                item("e2", "two", "file_change", edit("a.rs", added)),
                item("e3", "two", "file_change", edit("a.rs", added)),
                item("a2", "two", "assistant_message", text.clone()),
            ]
        };
        let run = |id: &str, at| Run {
            id: id.into(),
            status: Status::Completed,
            completed_at: Some(Timestamp(at)),
            checkpoint_id: Some(id.into()),
            ..Run::default()
        };
        let detail = |added| {
            let mut detail = ThreadDetail::preview(t3_store::Thread::default(), items(added));
            detail.runs = vec![run("one", 1), run("two", 2)];
            let file =
                t3_store::CheckpointFile { additions: 7, deletions: 2, ..Default::default() };
            detail.checkpoints = vec![t3_store::Checkpoint {
                id: "two".into(),
                files: vec![file],
                ..Default::default()
            }];
            detail
        };
        let counted = news(&detail(Some(3)), &mark("a1", 1));
        assert_eq!((counted.turns, counted.files, counted.lines), (1, 1, (6, 6)));
        assert_eq!(counted.last_turn, Some(("a2".into(), Timestamp(2))));
        assert_eq!(counted.last_file.as_deref(), Some("e3"));
        // The files saved after the last answer do not bring back a line that was read past.
        let rows = [says("a1", 1), fold(2), says("a2", 3)];
        assert!(!moved_on(&detail(None), &rows[..1], &"a1".into()));
        assert!(moved_on(&detail(None), &rows, &"a1".into()));
        // An agent that counts no lines: the server's own count after the turn.
        let uncounted = news(&detail(None), &mark("a1", 1));
        assert_eq!((uncounted.files, uncounted.lines), (1, (7, 2)));
        assert_eq!(uncounted.last_file.as_deref(), Some("e3"));
    }

    #[test]
    fn the_last_places_are_kept_once_per_thread() {
        let thread =
            |id: usize| ThreadRef { environment: "local".into(), thread: id.to_string().into() };
        let stop = |left| Stop { read: mark("a", 1), newest: "a".into(), left, visited: None };
        let mut stops = Stops::default();
        (0..KEPT + 5).for_each(|id| stops.put(&thread(id), stop(0)));
        stops.put(&thread(10), stop(7));
        assert_eq!(stops.0.len(), KEPT);
        assert!(stops.get(&thread(0)).is_none());
        assert_eq!(stops.get(&thread(10)).map(|stop| stop.left), Some(7));
    }
}

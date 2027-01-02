//! Where the person is in the conversation: following the end, coming back to a thread, jumping
//! to an item, and more history above.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use rune::{ScrollAnchor, Tx};
use t3_core::{App, ChatPane, Route, Split, ThreadRef};
use t3_prefs::client;
use t3_store::{DetailState, Store};

use crate::catch_up::{self, Return};
use crate::derive::{Key, Row, RowKind};
use crate::state::{Goal, Laid, Place, Timeline, Turn, laid, row_key, rows_key, viewport_key};

/// Space above a message that a jump puts at the top.
const JUMP_GAP: f32 = 24.0;
/// A little longer than a row takes to rise.
const ARRIVAL: Duration = Duration::from_millis(600);
/// One live update can include a prompt, work and a reply. Land larger batches together.
const MAX_ARRIVALS: usize = 6;
/// Long enough for the frames that make room for a picture.
const LANDS_MS: i64 = 100;
const MARKED: Duration = Duration::from_millis(1600);

pub fn go_to(app: &mut App, tx: &mut Tx, route: &Route) {
    let pane = ChatPane::Main;
    let next = match route {
        Route::Thread(thread) => Some(thread.clone()),
        _ => None,
    };
    let timeline = pane.get_mut::<Timeline>(app);
    if timeline.open == next {
        return;
    }
    let previous = timeline.open.take();
    // The other half of a split view stays when only the page's own thread changes.
    let in_panes = app.try_get::<Split>().is_some_and(|split| split.in_panes);
    for pane in ChatPane::SIDES {
        // It becomes the page's own, where it is now.
        if let Some(next) = next.clone().filter(|it| in_panes && pane.thread(app) == Some(it)) {
            remember(app, tx, pane, &next);
        }
        let side = pane.thread(app).filter(|side| !Split::holds(app, side));
        if let Some(side) = side.cloned() {
            remember(app, tx, pane, &side);
            crate::close_side(app, &side);
        }
    }
    if let Some(thread) = previous {
        remember(app, tx, ChatPane::Main, &thread);
        t3_store::close_thread(app, &thread);
    }
    t3_timeline_cards::follow_setup(app, next.as_ref());
    let Some(thread) = next else {
        pane.get_mut::<Timeline>(app).forget_rows();
        return;
    };
    open(app, tx, ChatPane::Main, thread);
}

pub fn open(app: &mut App, tx: &mut Tx, pane: ChatPane, thread: ThreadRef) {
    t3_store::open_thread(app, &thread);
    // A launch from Home has already sent its first message before navigation.
    let sending = app.get::<Store>().sending(&thread).any(|message| !message.queued);
    // The main one remembers for both, so a thread keeps its place when it changes sides.
    let memory = ChatPane::Main.get::<Timeline>(app).memories.get(&thread).cloned();
    let visited = app.get::<Store>().thread(&thread).and_then(|thread| thread.visited_before);
    let timeline = pane.get_mut::<Timeline>(app);
    timeline.visited_before = visited;
    timeline.memories.extend(memory.map(|memory| (thread.clone(), memory)));
    timeline.forget_rows();
    timeline.goal = (!sending).then_some(Goal::Return);
    timeline.open = Some(thread);
    refresh(app, tx, pane);
}

/// Reads the place off the list on screen, which is still that of `thread`.
pub(crate) fn remember(app: &mut App, tx: &mut Tx, pane: ChatPane, thread: &ThreadRef) {
    catch_up::leave(app, pane, thread);
    let timeline = pane.get_mut::<Timeline>(app);
    // A thread left before it could go back to its place keeps the place it had.
    if timeline.goal.take().is_some() || timeline.last().is_none() {
        return;
    }
    if !timeline.far {
        timeline.memory(thread).place = Some(Place::End);
        return;
    }
    let thread = thread.clone();
    tx.read_anchor(rows_key(pane), move |app: &mut App, anchor, tx| {
        let Some((key, offset)) = anchor else { return };
        let key = match key.strip_prefix(&row_key(pane, "")) {
            Some(row) => row_key(ChatPane::Main, row),
            None => key,
        };
        let timeline = ChatPane::Main.get_mut::<Timeline>(app);
        timeline.memory(&thread).place = Some(Place::Row { key, offset });
        let memory = timeline.memory(&thread).clone();
        // It came straight from the other side, before its place there was known.
        let shows = |pane: &ChatPane| pane.get::<Timeline>(app).open.as_ref() == Some(&thread);
        if let Some(now) = ChatPane::ALL.into_iter().filter(|it| *it != pane).find(shows) {
            let timeline = now.get_mut::<Timeline>(app);
            timeline.memories.insert(thread.clone(), memory);
            timeline.goal = Some(Goal::Return);
            refresh(app, tx, now);
        }
    });
}

/// Takes in what changed in the open thread.
pub fn refresh(app: &mut App, tx: &mut Tx, pane: ChatPane) {
    let Some(thread) = pane.get::<Timeline>(app).open.as_ref().cloned() else { return };
    if pane == ChatPane::Main {
        crate::reader::refresh(app, tx, &thread);
    }
    catch_up::answered(app, pane, &thread);
    let before = pane.get::<Timeline>(app).last();
    let Some(after) = laid(app, &thread) else { return };
    let is_same = before.as_ref().is_some_and(|before| Rc::ptr_eq(before, &after));
    // A pending first send can be on screen before the thread itself exists.
    let Some(detail) = app.get::<Store>().timeline(&thread) else { return };
    let cached = detail.is_loaded() && !matches!(detail.state, DetailState::Live);
    // Words added to a paragraph fade in by themselves. Those of a new one do so only when asked.
    // Nothing else in the row of a reply being written moves.
    if let Some(Row { kind: RowKind::Assistant { item, .. }, .. }) = after.rows.last()
        && !cached
        && detail.item(item).is_some_and(|reply| reply.is_streaming())
    {
        tx.animated();
    }
    let timeline = pane.get_mut::<Timeline>(app);
    let was_cached = std::mem::replace(&mut timeline.catching_up, cached);
    if let Some(before) = before
        && !Rc::ptr_eq(&before, &after)
    {
        match arrivals(&before.rows, &after.rows, cached || was_cached) {
            None => {
                // Let stick_bottom settle the new layout without moving a detached reader.
                timeline.arrived.clear();
                tx.instant();
            }
            Some(rows) if !rows.is_empty() => {
                tx.grow_visible_tail(rows_key(pane));
                rise(app, tx, pane, rows);
            }
            // The same rows say something new.
            Some(_) => tx.animated(),
        }
    }
    seek(app, tx, &thread, &after);
    if !cached && std::mem::take(&mut pane.get_mut::<Timeline>(app).opened_saved) {
        return_to_line(app, tx, &thread, &after);
    }
    if !is_same {
        catch_up::count(pane.get_mut::<Timeline>(app), &after);
    }
    if pane.get::<Timeline>(app).near_top {
        // A short page can leave the top in sight, which the list does not report again.
        t3_ui::after(app, Duration::from_millis(80), move |app, _| load_older_if_near(app, pane));
    }
}

/// None means replacing a snapshot or catching up in bulk, even if some keys overlap.
fn arrivals(before: &[Row], after: &[Row], catching_up: bool) -> Option<Vec<Key>> {
    if catching_up || after.len() > before.len() + MAX_ARRIVALS {
        return None;
    }
    // Most updates append a few rows or change existing ones in place.
    if after.len() >= before.len() && before.iter().zip(after).all(|(a, b)| a.key == b.key) {
        return Some(after[before.len()..].iter().map(|row| row.key.clone()).collect());
    }
    let known: HashSet<&Key> = before.iter().map(|row| &row.key).collect();
    // History goes in front of the first known row, and has nothing to announce.
    let first = after.iter().position(|row| known.contains(&row.key))?;
    // The first step takes the place of "Thinking", and one header that of another.
    let heads = |row: &Row| matches!(row.kind, RowKind::Working { .. });
    let thinks = |row: &Row| matches!(row.kind, RowKind::Thinking { .. });
    let (had_head, thought) = (before.iter().any(heads), before.last().is_some_and(thinks));
    let replaces = |row: &&Row| {
        had_head && heads(row) || thought && matches!(row.kind, RowKind::Group { active: true, .. })
    };
    let new = after[first..].iter().filter(|row| !known.contains(&row.key) && !replaces(row));
    let arrived: Vec<Key> = new.take(MAX_ARRIVALS + 1).map(|row| row.key.clone()).collect();
    (arrived.len() <= MAX_ARRIVALS).then_some(arrived)
}

/// Lets rows move into place, once.
fn rise(app: &mut App, tx: &mut Tx, pane: ChatPane, rows: impl IntoIterator<Item = Key>) {
    let timeline = pane.get_mut::<Timeline>(app);
    timeline.arrived.extend(rows);
    timeline.arrivals += 1;
    let arrivals = timeline.arrivals;
    let thread = timeline.open.clone();
    tx.animated();
    t3_ui::after(app, ARRIVAL, move |app, _| {
        let timeline = pane.get_mut::<Timeline>(app);
        if timeline.open == thread && timeline.arrivals == arrivals {
            timeline.arrived.clear();
        }
    });
}

/// Lets a picture that loads late take its place at once, unless an agent is at work and the rows
/// move anyway.
pub fn picture_arrived(app: &App) {
    let (store, now) = (app.get::<Store>(), t3_prefs::now_ms());
    for pane in ChatPane::ALL {
        let timeline = pane.get::<Timeline>(app);
        let thread = timeline.open.as_ref().and_then(|open| store.thread(open));
        if !thread.is_some_and(|thread| thread.is_working()) || now < timeline.opens_until() {
            timeline.lands_until.set(now + LANDS_MS);
        }
    }
}

/// Opens or closes a fold, holding `row` where it is.
pub fn toggle(app: &mut App, tx: &mut Tx, pane: ChatPane, fold: &Key, row: &Key) {
    let Some(thread) = pane.get::<Timeline>(app).open.as_ref().cloned() else { return };
    let before = laid(app, &thread);
    pane.get_mut::<Timeline>(app).toggle(&thread, fold);
    let (Some(before), Some(after)) = (before, laid(app, &thread)) else { return };
    if after.rows.len() > before.rows.len() {
        tx.release_stick_bottom(viewport_key(&thread));
    }
    tx.keep_on_screen(row_key(pane, row));
    let known: HashSet<&Key> = before.rows.iter().map(|row| &row.key).collect();
    let new = after.rows.iter().filter(|row| !known.contains(&row.key));
    let new: Vec<Key> = new.map(|row| row.key.clone()).collect();
    rise(app, tx, pane, new);
}

pub fn load_older_if_near(app: &mut App, pane: ChatPane) {
    let Some(thread) = pane.get::<Timeline>(app).open.as_ref().cloned() else { return };
    let store = app.get::<Store>();
    let detail = store.detail(&thread);
    // After a failure the person asks again.
    let waits = detail.is_some_and(|it| it.has_older() && it.older_error().is_none());
    if waits && pane.get::<Timeline>(app).near_top && !store.has_preview(&thread) {
        t3_store::load_older(app, &thread);
    }
}

pub fn jump_to_end(app: &mut App, tx: &mut Tx, pane: ChatPane) {
    let timeline = pane.get_mut::<Timeline>(app);
    if let Some(thread) = timeline.open.clone() {
        timeline.goal = None;
        tx.scroll_to_bottom(viewport_key(&thread));
        catch_up::step_away(app, pane, &thread);
    }
}

pub fn reveal(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    item: &Arc<str>,
    citation: Option<t3_core::citation::Citation>,
) {
    let Some(pane) = crate::showing(app, thread) else { return };
    let timeline = pane.get_mut::<Timeline>(app);
    timeline.goal = Some(Goal::Item(Arc::clone(item)));
    timeline.citation = citation;
    timeline.passage = None;
    catch_up::step_away(app, pane, thread);
    if let Some(laid) = laid(app, thread) {
        seek(app, tx, thread, &laid);
    }
}

/// Marks one step, also within the group that holds it, instead of the whole row.
pub fn point_out(app: &mut App, tx: &mut Tx, thread: &ThreadRef, item: &str) {
    let Some(laid) = laid(app, thread) else { return };
    let group = laid.rows.iter().find_map(|row| match &row.kind {
        RowKind::Group { items, .. } if row.shows(item) => items.first(),
        _ => None,
    });
    if group.is_some() {
        ChatPane::of(app, thread).get_mut::<Timeline>(app).marked = None;
        t3_timeline_work::point_out(app, tx, thread, item, group);
    }
}

/// Goes where the timeline was asked to go, if the thread has it by now.
fn seek(app: &mut App, tx: &mut Tx, thread: &ThreadRef, laid: &Laid) {
    let pane = ChatPane::of(app, thread);
    let store = app.get::<Store>();
    if store.has_preview(thread) || store.detail(thread).is_none_or(|detail| !detail.is_loaded()) {
        return;
    }
    match pane.get_mut::<Timeline>(app).goal.take() {
        Some(Goal::Return) => go_back(app, tx, thread, laid),
        Some(Goal::Item(item)) => seek_item(app, tx, thread, item),
        None => {}
    }
}

fn go_back(app: &mut App, tx: &mut Tx, thread: &ThreadRef, laid: &Laid) {
    let pane = ChatPane::of(app, thread);
    let viewport = viewport_key(thread);
    let live = |detail: &t3_store::ThreadDetail| matches!(detail.state, DetailState::Live);
    let is_live = app.get::<Store>().detail(thread).is_some_and(live);
    pane.get_mut::<Timeline>(app).opened_saved = !is_live;
    if return_to_line(app, tx, thread, laid) {
        return;
    }
    let place = pane.get_mut::<Timeline>(app).memory(thread).place.clone();
    // The line can have moved the rows.
    let Some(laid) = crate::state::laid(app, thread) else { return };
    match place {
        Some(Place::End) => {}
        Some(Place::Row { key, offset }) => {
            let row = key.strip_prefix("row:").filter(|row| laid.find(row).is_some());
            if let Some(row) = row {
                let key = row_key(pane, row);
                tx.release_stick_bottom(viewport);
                tx.scroll_to_anchor(ScrollAnchor::from_viewport_offset(key, offset.into()));
            }
        }
        None => {
            let last = laid
                .turns
                .last()
                .filter(|_| client::settings(app).open_threads_at_last_user_message);
            if let Some(turn) = last {
                tx.release_stick_bottom(viewport);
                tx.scroll_key_to(row_key(pane, &laid.rows[turn.row].key), JUMP_GAP);
            }
        }
    }
}

/// Goes to the line where the person stopped reading, if the thread moved on since. Returns
/// whether that is where it goes.
fn return_to_line(app: &mut App, tx: &mut Tx, thread: &ThreadRef, laid: &Laid) -> bool {
    let pane = ChatPane::of(app, thread);
    let found = catch_up::come_back(app, thread, laid);
    let has_place = pane.get_mut::<Timeline>(app).memory(thread).place.is_some();
    // Without a place from before, the setting says where a thread opens, line or not.
    if !has_place && client::settings(app).open_threads_at_last_user_message {
        return false;
    }
    match found {
        Return::Nothing => return false,
        Return::Older => {
            pane.get_mut::<Timeline>(app).goal = Some(Goal::Return);
            t3_store::load_older(app, thread);
        }
        Return::Line => catch_up::back(app, tx, pane, thread),
    }
    true
}

fn seek_item(app: &mut App, tx: &mut Tx, thread: &ThreadRef, item: Arc<str>) {
    let pane = ChatPane::of(app, thread);
    let detail = app.get::<Store>().detail(thread);
    // A message may be named by its own id.
    let found = detail.and_then(|detail| {
        detail.item(&item).or_else(|| {
            detail.items().rev().find(|it| match &it.body {
                t3_store::ItemBody::UserMessage(message) => message.message_id == item,
                t3_store::ItemBody::AssistantMessage(message) => message.message_id == item,
                _ => false,
            })
        })
    });
    let Some((id, run)) = found.map(|found| (found.id.clone(), found.run_id.clone())) else {
        if detail.is_some_and(|detail| detail.has_older() && detail.older_error().is_none()) {
            pane.get_mut::<Timeline>(app).goal = Some(Goal::Item(item));
            t3_store::load_older(app, thread);
        }
        return;
    };
    let mut tried: HashSet<Key> = HashSet::new();
    let row = loop {
        let Some(laid) = laid(app, thread) else { return };
        if let Some(row) = laid.rows.iter().find(|row| row.shows(&id)) {
            break Some(row.key.clone());
        }
        // It is folded away: open what its run has closed, one fold at a time.
        let of_run = || laid.rows.iter().filter(|row| row.run == run);
        let next = of_run().filter_map(|row| row.closed_toggle()).find(|it| !tried.contains(*it));
        let Some(fold) = next.cloned() else {
            // The settings leave it out, so its turn is the closest there is.
            break of_run().next().map(|row| row.key.clone());
        };
        pane.get_mut::<Timeline>(app).toggle(thread, &fold);
        tried.insert(fold);
    };
    if let Some(row) = row {
        land_on(app, tx, thread, row, &id);
    }
}

/// Offsets drift when a reply changes. Like the web client, require unique context
/// for repeated words and fall back to the message when the match is ambiguous.
fn occurrence<'a>(plain: &'a str, quote: &t3_core::citation::Citation) -> Option<(&'a str, usize)> {
    let flat = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = flat(&quote.text);
    let mut hits = t3_thread_find::ranges(plain, &text)
        .into_iter()
        .filter(|hit| flat(&plain[hit.clone()]) == text);
    let first = hits.next()?;
    let hit = if let Some(second) = hits.next() {
        let normalized = flat(plain);
        let mut matches = normalized.match_indices(&text).enumerate().filter(|(_, (at, _))| {
            normalized[..*at].ends_with(&quote.prefix)
                && normalized[*at + text.len()..].starts_with(&quote.suffix)
        });
        let (index, _) = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        [first, second].into_iter().chain(hits).nth(index)?
    } else {
        first
    };
    // Markdown highlights are exact and block-local. Use the actual spacing from
    // the source and anchor a multi-paragraph quote on its first line.
    let words = plain[hit.clone()].lines().next()?.trim_end();
    let index = plain[..hit.start].matches(words).count();
    Some((words, index))
}

pub fn follow(tx: &mut Tx, thread: &ThreadRef, pane: ChatPane, item: &str) {
    let viewport = viewport_key(thread);
    tx.release_stick_bottom(&viewport);
    tx.scroll_center_highlight_unless_visible_in(
        viewport,
        row_key(pane, item),
        t3_markdown::CURRENT_WORD,
    );
}

fn land_on(app: &mut App, tx: &mut Tx, thread: &ThreadRef, row: Key, item: &str) {
    let pane = ChatPane::of(app, thread);
    if !t3_thread_find::is_open(app, thread)
        && t3_settings_system::read_aloud::position(app, thread, item).is_some()
    {
        follow(tx, thread, pane, &row);
        return;
    }
    let viewport = viewport_key(thread);
    tx.release_stick_bottom(&viewport);
    let citation = pane.get_mut::<Timeline>(app).citation.take();
    let passage = citation.and_then(|quote| {
        let source = app.get::<Store>().detail(thread)?.item(item)?.text()?;
        let plain = t3_markdown::plain_text(source);
        let (query, index) = occurrence(&plain, &quote)?;
        Some((Arc::from(item), t3_thread_find::Marks::passage(app, query.into(), index)))
    });
    let quoted = passage.is_some();
    pane.get_mut::<Timeline>(app).passage = passage;
    // Find stands on one match, which its own mark points out.
    if !quoted
        && t3_thread_find::marks(app, thread, item).is_some_and(|marks| marks.active.is_some())
    {
        let active = t3_thread_find::ACTIVE;
        tx.scroll_center_highlight_unless_visible_in(viewport, row_key(pane, &row), active);
        return;
    }
    let tall = laid(app, thread)
        .and_then(|laid| laid.find(&row).map(|row| crate::rows::estimate(app, thread, row, None)))
        .is_some_and(|height| height > 400.0);
    if quoted {
        tx.scroll_center_highlight_unless_visible_in(
            viewport,
            row_key(pane, &row),
            t3_thread_find::ACTIVE,
        );
    } else if tall {
        tx.scroll_key_to(row_key(pane, &row), JUMP_GAP);
    } else {
        tx.scroll_center_unless_visible_in(viewport, row_key(pane, &row));
    }
    let timeline = pane.get_mut::<Timeline>(app);
    timeline.marked = (!quoted).then_some(row);
    timeline.marks += 1;
    let marks = timeline.marks;
    let thread = thread.clone();
    t3_ui::after(app, MARKED, move |app, tx| {
        let timeline = pane.get_mut::<Timeline>(app);
        if timeline.open.as_ref() == Some(&thread) && timeline.marks == marks {
            timeline.marked = None;
            timeline.passage = None;
            tx.animated();
        }
    });
}

#[derive(Clone, Copy, PartialEq)]
pub enum Step {
    Previous,
    Next,
}

/// The turn a step goes to, as a place in [`Laid::turns`]. `whole` holds the rows wholly on screen
/// and `visible` those in sight, counted as the list counts them.
fn step_target(
    turns: &[Turn],
    offset: usize,
    visible: &std::ops::Range<usize>,
    whole: &std::ops::Range<usize>,
    step: Step,
) -> Option<usize> {
    let at = if whole.is_empty() { visible.end } else { whole.start };
    match step {
        Step::Previous => turns.partition_point(|turn| turn.row + offset < at).checked_sub(1),
        // A tall message on screen in part stands where the person reads, so the next is after it.
        Step::Next => {
            let after = if whole.is_empty() { visible.start } else { whole.start };
            let index = turns.partition_point(|turn| turn.row + offset <= after);
            (index < turns.len()).then_some(index)
        }
    }
}

/// The turn before or after the one at the top of the screen.
pub fn neighbour(app: &App, pane: ChatPane, laid: &Laid, step: Step) -> Option<usize> {
    let timeline = pane.get::<Timeline>(app);
    if step == Step::Next && !timeline.far {
        return None;
    }
    step_target(&laid.turns, laid.offset(), &timeline.visible, &timeline.whole, step)
}

pub fn step(app: &mut App, tx: &mut Tx, pane: ChatPane, step: Step) {
    let Some(thread) = pane.get::<Timeline>(app).open.as_ref().cloned() else { return };
    if app.get::<Store>().has_preview(&thread) {
        return;
    }
    let Some(laid) = laid(app, &thread) else { return };
    match neighbour(app, pane, &laid, step) {
        Some(turn) => jump_to_turn(app, tx, pane, turn),
        None if step == Step::Next => jump_to_end(app, tx, pane),
        None => {}
    }
}

pub fn jump_to_turn(app: &mut App, tx: &mut Tx, pane: ChatPane, turn: usize) {
    let Some(thread) = pane.get::<Timeline>(app).open.as_ref().cloned() else { return };
    let Some(laid) = laid(app, &thread) else { return };
    if let Some(turn) = laid.turns.get(turn) {
        catch_up::step_away(app, pane, &thread);
        tx.release_stick_bottom(viewport_key(&thread));
        tx.scroll_key_to(row_key(pane, &laid.rows[turn.row].key), JUMP_GAP);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jump_uses_unique_context_even_when_the_old_offset_points_elsewhere() {
        let link =
            "[Assistant quote](t3-citation://v1/a/t/msg?text=run&start=8&end=11&prefix=&suffix=)";
        let mut quote = t3_core::citation::Citation::parse(link).unwrap();
        assert_eq!(occurrence("🌿🌿🌿 run run run", &quote), None);
        assert_eq!(occurrence("RUN 🌿 run", &quote), Some(("run", 0)));
        quote.prefix = "then ".into();
        assert_eq!(occurrence("run first, then   run again", &quote), Some(("run", 1)));
        assert_eq!(occurrence("then run and then run", &quote), None);
        assert_eq!(occurrence("go run or run", &quote), None);
        assert_eq!(occurrence("a different answer", &quote), None);
        quote.text = "🌿  東京".into();
        assert_eq!(occurrence("🌿 🌿   東京", &quote), Some(("🌿   東京", 0)));
        assert_eq!(occurrence("🌿 🌿\n\n東京", &quote), Some(("🌿", 1)));
    }

    fn rows(keys: impl IntoIterator<Item = usize>) -> Vec<Row> {
        keys.into_iter()
            .map(|n| {
                let key: Key = n.to_string().into();
                Row {
                    kind: crate::derive::RowKind::Sending { id: key.clone() },
                    key,
                    run: None,
                    at: Default::default(),
                }
            })
            .collect()
    }

    #[test]
    fn catch_up_lands_even_one_unseen_message_and_large_rolling_batches() {
        let before = rows(0..20);
        let after = rows(0..21);
        assert_eq!(arrivals(&before, &after, true), None);
        assert_eq!(arrivals(&before, &after, false), Some(vec!["20".into()]));
        assert_eq!(arrivals(&before, &rows(0..100), false), None);
        assert_eq!(arrivals(&before, &rows(10..30), false), None);
    }

    #[test]
    fn first_send_and_live_tail_rise_but_prepended_history_stays_put() {
        assert_eq!(arrivals(&[], &rows([1]), false), Some(vec!["1".into()]));
        assert_eq!(arrivals(&rows(2..5), &rows(0..5), false), Some(vec![]));
        assert_eq!(arrivals(&rows(2..5), &rows(0..6), false), Some(vec!["5".into()]));
    }

    #[test]
    fn a_tail_preview_respects_the_saved_place_and_pending_jump() {
        let mut app = App::default();
        app.insert_per_window::<t3_core::Panes<Timeline>>();
        let pane = ChatPane::Main;
        let thread = ThreadRef { environment: "local".into(), thread: "chat".into() };
        assert!(!crate::follows_end(&app, &thread));
        let timeline = pane.get_mut::<Timeline>(&mut app);
        timeline.open = Some(thread.clone());
        timeline.goal = Some(Goal::Return);
        timeline.memory(&thread).place = Some(Place::Row { key: "row:1".into(), offset: 12.0 });
        assert!(!crate::follows_end(&app, &thread));
        pane.get_mut::<Timeline>(&mut app).memory(&thread).place = Some(Place::End);
        assert!(crate::follows_end(&app, &thread));
        pane.get_mut::<Timeline>(&mut app).goal = Some(Goal::Item("target".into()));
        assert!(!crate::follows_end(&app, &thread));
    }

    #[test]
    fn steps_go_to_the_messages_around_the_top_of_the_screen() {
        let turns = [0, 4, 8].map(|row| Turn { row, item: "id".into(), answer: None });
        let to = |visible, whole, step| step_target(&turns, 1, &visible, &whole, step);
        // Standing on the second message.
        assert_eq!(to(4..8, 5..7, Step::Previous), Some(0));
        assert_eq!(to(4..8, 5..7, Step::Next), Some(2));
        // Inside a long answer to it.
        assert_eq!(to(6..7, 0..0, Step::Previous), Some(1));
        assert_eq!(to(6..7, 0..0, Step::Next), Some(2));
        // Past either end.
        assert_eq!(to(0..3, 0..2, Step::Previous), None);
        assert_eq!(to(9..11, 9..11, Step::Next), None);
    }
}

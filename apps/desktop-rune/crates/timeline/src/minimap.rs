//! A rail in the left margin with a mark for each of the person's messages: shows which are on
//! screen, previews the one under the pointer and jumps to it.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::{Range, RangeInclusive};

use rune::{Color, Cx, El, Live, PointerEvent, Tx, col, el, text};
use t3_core::theme::Colors;
use t3_core::{App, ChatPane, ThreadRef};
use t3_prefs::t;
use t3_store::Store;
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, font, motion};

use crate::place::{self, Step};
use crate::state::{Laid, Timeline};

const SPACING: f32 = 8.0;
/// Kept free above and below the rail.
const MARGIN: f32 = 236.0;
const LEFT: f32 = 32.0;
const PERSISTENT_GUTTER: f32 = 48.0;
const MARK: f32 = 24.0;
const PREVIEW: f32 = 320.0;
const RAIL: &str = "minimap-rail";

/// Marks on a rail too short for one per message stand for several neighbours.
fn mark_count(turns: usize, height: f32) -> usize {
    turns.min(2.max((height / 5.0) as usize + 1))
}

fn mark_of(turn: usize, turns: usize, marks: usize) -> usize {
    if turns < 2 {
        return 0;
    }
    (turn as f32 / (turns - 1) as f32 * (marks - 1) as f32).round() as usize
}

fn turn_at(y: f32, height: f32, turns: usize) -> usize {
    let progress = (y / height.max(1.0)).clamp(0.0, 1.0);
    (progress * (turns.max(1) - 1) as f32).round() as usize
}

/// The turns with a row on screen, as places in [`Laid::turns`].
fn in_view(laid: &Laid, visible: &Range<usize>) -> Range<usize> {
    let offset = laid.offset();
    let first = laid.turns.partition_point(|turn| turn.row + offset <= visible.start);
    let first = first.saturating_sub(1);
    let end = laid.turns.partition_point(|turn| turn.row + offset < visible.end);
    first..end.max(first)
}

/// Where the rail stands, and how many marks it has.
struct Rail {
    height: f32,
    gutter: f32,
    marks: usize,
}

impl Rail {
    fn new(turns: usize, size: [f32; 2], lane: f32) -> Option<Self> {
        let height = ((turns.max(1) - 1) as f32 * SPACING).min(size[1] - MARGIN).max(64.0);
        let gutter = ((size[0] - lane) / 2.0).max(0.0);
        let fits = turns >= 2 && size[1] >= height + 80.0 && gutter >= 8.0;
        fits.then(|| Self { height, gutter, marks: mark_count(turns, height) })
    }

    fn persistent(&self) -> bool {
        self.gutter >= PERSISTENT_GUTTER
    }
}

fn seen(laid: &Laid, visible: &Range<usize>, marks: usize) -> RangeInclusive<usize> {
    let turns = laid.turns.len();
    let seen = in_view(laid, visible);
    mark_of(seen.start, turns, marks)..=mark_of(seen.end.max(1) - 1, turns, marks)
}

fn mark_color(
    c: &Colors,
    pointed_mark: Option<usize>,
    seen: &RangeInclusive<usize>,
    at: usize,
) -> Color {
    if pointed_mark == Some(at) {
        c.text
    } else if seen.contains(&at) {
        c.text_muted
    } else {
        c.text_faint.alpha(0.45)
    }
}

/// Which of the persistent rail's Previous/Next buttons are enabled, or `None` while hidden.
pub fn steps(
    app: &App,
    pane: ChatPane,
    laid: &Laid,
    size: [f32; 2],
    lane: f32,
) -> Option<[bool; 2]> {
    let _rail = Rail::new(laid.turns.len(), size, lane).filter(Rail::persistent)?;
    let works = |step| place::neighbour(app, pane, laid, step).is_some();
    Some([works(Step::Previous), works(Step::Next)])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncState {
    Hidden,
    Synced([bool; 2]),
    NeedsRebuild,
}

impl SyncState {
    pub fn steps(self) -> Option<[bool; 2]> {
        match self {
            Self::Synced(steps) => Some(steps),
            Self::Hidden | Self::NeedsRebuild => None,
        }
    }
}

/// Updates the minimap marks' live fills in place for the current visible range, returning whether
/// a full view rebuild is still required (for example when the mark count has not been built yet,
/// or when the caller detects that the Previous/Next button state changed).
pub fn sync_visible(
    app: &App,
    pane: ChatPane,
    laid: &Laid,
    size: [f32; 2],
    lane: f32,
) -> SyncState {
    let turns = laid.turns.len();
    let Some(rail) = Rail::new(turns, size, lane) else {
        return SyncState::Hidden;
    };
    let timeline = pane.get::<Timeline>(app);
    let persistent = rail.persistent();
    let pointed = timeline.pointed.filter(|turn| *turn < turns);
    let shown = persistent || pointed.is_some();
    if shown {
        let marks_live = timeline.minimap_marks.borrow();
        if marks_live.len() != rail.marks {
            return if persistent { SyncState::NeedsRebuild } else { SyncState::Hidden };
        }
        let pointed_mark = pointed.map(|turn| mark_of(turn, turns, rail.marks));
        let seen = seen(laid, &timeline.visible, rail.marks);
        for (at, live) in marks_live.iter().enumerate() {
            let color = mark_color(&app.colors, pointed_mark, &seen, at);
            if live.get() != color {
                live.set(color);
            }
        }
    }
    if persistent {
        let works = |step| place::neighbour(app, pane, laid, step).is_some();
        SyncState::Synced([works(Step::Previous), works(Step::Next)])
    } else {
        SyncState::Hidden
    }
}

/// `size` is the timeline's, and `lane` how wide the conversation is.
pub fn minimap(
    app: &App,
    _: &mut Cx<App>,
    thread: &ThreadRef,
    laid: &Laid,
    size: [f32; 2],
    lane: f32,
) -> Option<El> {
    let pane = ChatPane::of(app, thread);
    let turns = laid.turns.len();
    let rail = Rail::new(turns, size, lane)?;
    let persistent = rail.persistent();
    let Rail { height, gutter, marks } = rail;
    let (left, width) =
        if persistent { (LEFT.min(gutter - 16.0), 40.0f32.min(gutter - LEFT)) } else { (0.0, 8.0) };
    let width = width.max(8.0);
    let top = ((size[1] - height) / 2.0).round();

    let c = &app.colors;
    let timeline = pane.get::<Timeline>(app);
    let pointed = timeline.pointed.filter(|turn| *turn < turns);
    let pointed_mark = pointed.map(|turn| mark_of(turn, turns, marks));
    let seen = seen(laid, &timeline.visible, marks);
    // A narrow window has no room beside the conversation, so the marks show under the pointer.
    let shown = persistent || pointed.is_some();
    if shown {
        let mut live_marks = timeline.minimap_marks.borrow_mut();
        if live_marks.len() > marks {
            live_marks.truncate(marks);
        }
        while live_marks.len() < marks {
            let at = live_marks.len();
            live_marks.push(Live::new(mark_color(c, pointed_mark, &seen, at)));
        }
        for (at, live) in live_marks.iter().enumerate() {
            let color = mark_color(c, pointed_mark, &seen, at);
            if live.get() != color {
                live.set(color);
            }
        }
    } else {
        timeline.minimap_marks.borrow_mut().clear();
    }
    let rail = el()
        .key(RAIL)
        .role("button")
        .label(t(app, "Jump to message", &[]))
        .absolute(left, top - 4.0)
        .size(width, height + 8.0)
        .wheel_passes_below()
        .on_pointer_move_local(move |app: &mut App, at: PointerEvent, tx: &mut Tx| {
            let turn = turn_at(at.y - 4.0, height, turns);
            if pane.get_mut::<Timeline>(app).pointed.replace(turn) == Some(turn) {
                tx.live_only();
            }
        })
        .on_hover_change(move |app: &mut App, over: bool, _: &mut Tx| {
            if !over {
                pane.get_mut::<Timeline>(app).pointed = None;
            }
        })
        .on_press(move |app: &mut App, tx: &mut Tx| {
            if let Some(turn) = pane.get::<Timeline>(app).pointed {
                place::jump_to_turn(app, tx, pane, turn);
            }
        });
    let paint_left = if persistent { left } else { 8.0 };
    let mut paint_hasher = DefaultHasher::new();
    (shown, marks, pointed_mark, paint_left.to_bits(), top.to_bits(), height.to_bits())
        .hash(&mut paint_hasher);
    let paint_version = paint_hasher.finish();
    let paint_id = match pane {
        ChatPane::Main => "minimap-marks-main",
        ChatPane::Side => "minimap-marks-side",
    };
    let paint = rune::memo(paint_id, paint_version, || {
        let mut mark_els = Vec::new();
        if shown {
            let live_marks = timeline.minimap_marks.borrow();
            mark_els.reserve(marks);
            for (at, live) in live_marks.iter().enumerate() {
                let distance = pointed_mark.map_or(3, |pointed| pointed.abs_diff(at));
                let scale = [1.0, 0.667, 0.417, 0.333][distance.min(3)];
                let y = at as f32 / (marks - 1) as f32 * height - 1.0;
                mark_els.push(
                    el().key(format!("mark-{at}"))
                        .absolute(0.0, y)
                        .size(MARK * scale, 2.0)
                        .radius(1.0)
                        .live_fill(live)
                        .animate_layout(),
                );
            }
        }
        el().absolute(paint_left, top).size(MARK, height).inert().children(mark_els)
    });
    let button = |step, icon, label: &str, y: f32| {
        let button = Button::icon(icon, t(app, label, &[]))
            .key(label)
            .kind(ButtonKind::GhostMuted)
            .size(ButtonSize::Micro)
            .disabled(place::neighbour(app, pane, laid, step).is_none())
            .on_press(move |app, tx| place::step(app, tx, pane, step))
            .build(app);
        motion::reveal_on_hover(el().absolute(left - 8.0, y).child(button), "minimap")
    };
    let steps = persistent.then(|| {
        [
            button(Step::Previous, Icon::ChevronUp, "Previous turn", top - 30.0),
            button(Step::Next, Icon::ChevronDown, "Next turn", top + height + 10.0),
        ]
    });
    let preview = pointed.map(|turn| {
        let y = top + turn as f32 / (turns - 1) as f32 * height;
        preview(app, thread, laid, turn)
            .absolute(left + 36.0, (y - 44.0).clamp(8.0, (size[1] - 112.0).max(8.0)))
    });
    Some(
        el().key("minimap")
            .hover_group()
            .absolute(0.0, 0.0)
            .size(left + width, size[1])
            .child(paint)
            .children(steps.into_iter().flatten())
            .child(rail)
            .children(preview),
    )
}

fn preview(app: &App, thread: &ThreadRef, laid: &Laid, turn: usize) -> El {
    let c = &app.colors;
    let detail = app.get::<Store>().timeline(thread);
    // Enough for three lines, so a long answer costs nothing to preview.
    let start = |id: &str| -> Option<String> {
        let text = detail?.item(id)?.text()?;
        let start: String = text.trim_start().chars().take(400).collect();
        Some(t3_markdown::plain_text(&start).split_whitespace().collect::<Vec<_>>().join(" "))
    };
    let turn = &laid.turns[turn];
    let asked = start(&turn.item).filter(|text| !text.is_empty());
    let asked = asked.unwrap_or_else(|| t(app, "User message", &[]));
    let answer = turn
        .answer
        .as_ref()
        .and_then(|answer| start(answer))
        .map(|answer| text(answer).font(font::ROW).color(c.text_muted).wrap().max_lines(3));
    col()
        .key("minimap-preview")
        .inert()
        .w(PREVIEW)
        .padding(12.0)
        .gap(4.0)
        .radius(12.0)
        .fill(c.overlay)
        .border(1.0, c.overlay_border)
        .transition(motion::popup(0.0, 0.5))
        .child(text(asked).font(font::ROW_MEDIUM).color(c.text).truncate())
        .children(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_rail_shares_marks_and_the_pointer_still_finds_every_turn() {
        assert_eq!(mark_count(10, 72.0), 10);
        let marks = mark_count(400, 300.0);
        assert_eq!(marks, 61);
        assert_eq!((mark_of(0, 400, marks), mark_of(399, 400, marks)), (0, 60));
        assert_eq!(turn_at(0.0, 300.0, 400), 0);
        assert_eq!(turn_at(999.0, 300.0, 400), 399);
        let reached: std::collections::HashSet<_> =
            (0..=4000).map(|y| turn_at(y as f32 / 10.0, 400.0, 400)).collect();
        assert_eq!(reached.len(), 400);
    }

    #[test]
    fn sync_visible_updates_live_mark_colors_without_rebuild() {
        use crate::state::Turn;

        let mut app = App::default();
        app.insert_per_window::<t3_core::Panes<Timeline>>();
        let turns = (0..5)
            .map(|i| Turn { row: i * 2, item: format!("u{i}").into(), answer: None })
            .collect();
        let laid = Laid { version: 1, lead: None, rows: Vec::new(), turns };
        let size = [1000.0, 860.0];
        let lane = 776.0;

        // Before minimap() creates live handles, sync_visible requests one rebuild.
        assert_eq!(sync_visible(&app, ChatPane::Main, &laid, size, lane), SyncState::NeedsRebuild);

        let faint = app.colors.text_faint.alpha(0.45);
        let lit = app.colors.text_muted;
        {
            let timeline = ChatPane::Main.get_mut::<Timeline>(&mut app);
            timeline.far = true;
            timeline.visible = 2..4;
            timeline.whole = 2..4;
            *timeline.minimap_marks.borrow_mut() = (0..5).map(|_| Live::new(faint)).collect();
        }

        let before = steps(&app, ChatPane::Main, &laid, size, lane);
        assert_eq!(before, Some([true, true]));
        assert_eq!(
            sync_visible(&app, ChatPane::Main, &laid, size, lane),
            SyncState::Synced([true, true])
        );
        {
            let marks = ChatPane::Main.get::<Timeline>(&app).minimap_marks.borrow();
            assert_eq!(marks[0].get(), faint);
            assert_eq!(marks[1].get(), lit);
            assert_eq!(marks[2].get(), faint);
        }

        // Crossing into turn 2 keeps Prev/Next enabled ([true, true]) and updates live fills in place.
        {
            let timeline = ChatPane::Main.get_mut::<Timeline>(&mut app);
            timeline.visible = 4..6;
            timeline.whole = 4..6;
        }
        let after = sync_visible(&app, ChatPane::Main, &laid, size, lane);
        assert_eq!(after, SyncState::Synced([true, true]));
        assert_eq!(before, after.steps());
        {
            let marks = ChatPane::Main.get::<Timeline>(&app).minimap_marks.borrow();
            assert_eq!(marks[1].get(), faint);
            assert_eq!(marks[2].get(), lit);
        }

        // Reaching turn 0 disables Step::Previous so steps changes and triggers a button update.
        {
            let timeline = ChatPane::Main.get_mut::<Timeline>(&mut app);
            timeline.visible = 0..2;
            timeline.whole = 0..2;
        }
        assert_eq!(
            sync_visible(&app, ChatPane::Main, &laid, size, lane),
            SyncState::Synced([false, true])
        );
    }

    #[test]
    fn marks_already_drawn_still_follow_the_next_thread() {
        let faint = App::default().colors.text_faint;
        let lit = App::default().colors.text_muted;
        let drawn = Live::new(faint);
        let mut timeline = Timeline::default();
        timeline.minimap_marks.borrow_mut().push(drawn.clone());
        timeline.forget_rows();
        timeline.minimap_marks.borrow()[0].set(lit);
        assert_eq!(drawn.get(), lit);
    }
}

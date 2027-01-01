//! The card: a sentence, the bars on one time axis, and what each kind of work took.

use std::rc::Rc;

use rune::{
    Cursor, Cx, El, Key, KeyEvent, PointerEvent, Shape, Tx, canvas_with, col, el, row, text,
};
use t3_core::intent::{ComposeTask, DraftTarget};
use t3_core::{App, ThreadRef};
use t3_prefs::{t, tr};
use t3_ui::{Button, ButtonKind, ButtonSize, Placement, float_beside, font};

use crate::map::{self, Bar, Kind, Map, Piece};
use crate::turn::Turn;
use crate::{GoToStep, TimeMap, look};

pub const GAP_ABOVE: f32 = 10.0;
const MAIN: f32 = 22.0;
/// A lane of work beside the main one, and the space above it.
const LANE: f32 = 7.0;
const LANE_GAP: f32 = 2.0;
/// The space between two bars, once they are wide enough to give some away.
const GAP: f32 = 2.0;
const AXIS: f32 = 17.0;
const MINUTE: i64 = 60_000;

/// A bar, and the lane it is in: 0 is the main one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointed {
    lane: usize,
    bar: Bar,
}

fn track_height(map: &Map) -> f32 {
    MAIN + map.beside.len() as f32 * (LANE + LANE_GAP)
}

pub fn height(turn: &Turn) -> f32 {
    24.0 + 28.0 + 12.0 + track_height(&turn.map) + 5.0 + AXIS + 8.0 + 23.0
}

/// Where a lane starts, and how high its bars are.
fn lane_rect(lane: usize) -> (f32, f32) {
    match lane {
        0 => (0.0, MAIN),
        _ => (MAIN + LANE_GAP + (lane - 1) as f32 * (LANE + LANE_GAP), LANE),
    }
}

fn lane(map: &Map, lane: usize) -> &[Piece] {
    lane.checked_sub(1).map_or(&map.main, |beside| &map.beside[beside])
}

fn drawn_width(bar: &Bar) -> f32 {
    let gap = if bar.width >= 8.0 { GAP } else { 1.0 };
    (bar.width - gap).max(1.0)
}

pub fn card(app: &App, cx: &mut Cx<App>, thread: &ThreadRef, key: &str, turn: &Rc<Turn>) -> El {
    let c = &app.colors;
    let say = text(sentence(app, turn)).font(font::BODY_MEDIUM).color(c.text_strong).wrap();
    let top = row()
        .w_full()
        .min_h(28.0)
        .gap(12.0)
        .center_y()
        .child(el().grow(1.0).w(0.0).child(say))
        .children(ask(app, thread, key, turn));
    col()
        .key(key.to_owned())
        .w_full()
        .px(14.0)
        .py(12.0)
        .radius(12.0)
        .fill(c.surface)
        .border(1.0, c.border)
        .child(top)
        .child(el().w_full().pt(12.0).child(track(app, cx, thread, key, turn)))
        .child(axis(app, turn.map.total))
        .child(legend(app, key, &turn.map))
}

/// The biggest cost in plain words.
pub fn sentence(app: &App, turn: &Turn) -> String {
    let Some(&(kind, took)) = turn.map.sums().first() else { return String::new() };
    let time = share(app, took, turn.map.total);
    let args = [("time", time.into())];
    let first = match kind {
        Kind::Command => t(app, "Commands took {time}", &args),
        Kind::Think => t(app, "Thinking took {time}", &args),
        Kind::Read => t(app, "Reading and searching took {time}", &args),
        Kind::Edit => t(app, "Editing took {time}", &args),
        Kind::Answer => t(app, "Writing took {time}", &args),
        Kind::Helper => t(app, "Subagents took {time}", &args),
        Kind::Other => t(app, "Other steps took {time}", &args),
        Kind::Wait => t(app, "Waiting for you took {time}", &args),
    };
    match &turn.repeated {
        Some(repeated) if kind == Kind::Command || repeated.too_many_tests => t(
            app,
            "{cost}, {command} ran {count} times",
            &[
                ("cost", first.into()),
                ("command", repeated.name.as_str().into()),
                ("count", repeated.times.into()),
            ],
        ),
        _ => first,
    }
}

/// `6 of 11 minutes`, or both with their units when the minutes would say too little.
fn share(app: &App, part: i64, total: i64) -> String {
    let round = |ms: i64| (ms + MINUTE / 2) / MINUTE;
    if part >= 2 * MINUTE && round(total) > round(part) {
        let args = [("part", round(part).into()), ("total", round(total).into())];
        return t(app, "{part} of {total} minutes", &args);
    }
    let words = tr(app);
    let args = [("part", words.duration(part).into()), ("total", words.duration(total).into())];
    t(app, "{part} of {total}", &args)
}

/// Writes a note into the message box. Sending it is up to the person.
fn ask(app: &App, thread: &ThreadRef, key: &str, turn: &Turn) -> Option<El> {
    turn.repeated.as_ref().filter(|repeated| repeated.too_many_tests)?;
    let note = t(app, "Run only the tests for what you changed.", &[]);
    let added = t3_composer::text(app, thread).contains(&note);
    let label = match added {
        true => t(app, "Added to your message", &[]),
        false => t(app, "Ask for only the changed tests", &[]),
    };
    let thread = thread.clone();
    let button = Button::new(label)
        .key(format!("{key}-ask"))
        .kind(ButtonKind::Outline)
        .size(ButtonSize::Sm)
        .disabled(added)
        .on_press(move |app, tx| {
            let apart = if t3_composer::is_empty(app, &thread) { "" } else { "\n" };
            let prompt = format!("{apart}{note}");
            let target = DraftTarget::Thread(thread.clone());
            app.emit(tx, ComposeTask { target, context: Vec::new(), prompt });
        });
    Some(button.build(app))
}

fn track(app: &App, cx: &mut Cx<App>, thread: &ThreadRef, key: &str, turn: &Rc<Turn>) -> El {
    let c = &app.colors;
    let state = app.get::<TimeMap>();
    let lit = state.lit.as_ref().filter(|(of, _)| of == key).map(|(_, kind)| *kind);
    let pointed = state.pointed.as_ref().filter(|(of, _)| of == key).map(|(_, it)| *it);
    let height = track_height(&turn.map);
    let plot_key = format!("{key}-plot");
    let width = cx.layout_size(&plot_key).map_or(0.0, |[width, _]| width);

    // The address tells one reading of a turn from the next, which replaces it.
    let version = (Rc::as_ptr(turn) as usize, lit, c.is_dark());
    let drawn = rune::memo(format!("{key}-bars"), version, || {
        let colors = Kind::ALL.map(|kind| (kind, look::color(app, kind)));
        let turn = Rc::clone(turn);
        canvas_with(move |[width, _], _| {
            (0..=turn.map.beside.len()).fold(Shape::new(), |shape, at| {
                let (y, height) = lane_rect(at);
                let bars = map::bars(lane(&turn.map, at), turn.map.total, width);
                bars.iter().fold(shape, |shape, bar| {
                    let kind = bar.piece.kind;
                    let color = colors.iter().find(|(of, _)| *of == kind).map(|(_, it)| *it);
                    let dim = lit.is_some_and(|lit| lit != kind);
                    let color = color.unwrap_or_default();
                    let color = if dim { color.alpha(0.2) } else { color };
                    look::paint(shape, [bar.x, y, drawn_width(bar), height], kind, color)
                })
            })
        })
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
    });

    let ring_key = format!("{key}-pointed");
    let ring = pointed.map(|Pointed { lane, bar }| {
        let (y, height) = lane_rect(lane);
        el().key(ring_key.clone())
            .absolute(bar.x - 2.0, y - 2.0)
            .w(drawn_width(&bar) + 4.0)
            .h(height + 4.0)
            .radius(4.0)
            .border(1.5, c.text)
    });
    if let Some(pointed) = pointed {
        float_beside(app, &ring_key, Placement::Bottom, tip(app, thread, turn, &pointed));
    }

    let (moved, left, stepped) = (key.to_owned(), key.to_owned(), key.to_owned());
    let (over, keys, press) = (Rc::clone(turn), Rc::clone(turn), Rc::clone(turn));
    let (of_keys, of_press) = (thread.clone(), thread.clone());
    let (pressed, blurred, gone) = (key.to_owned(), key.to_owned(), key.to_owned());
    el().key(plot_key)
        .w_full()
        .h(height)
        .role("group")
        .label(spoken(app, turn))
        .focusable(true)
        .focus_ring(1.5, 4.0, c.focus)
        .radius(3.0)
        .cursor(Cursor::Pointer)
        .on_pointer_move_local(move |app: &mut App, at: PointerEvent, tx: &mut Tx| {
            let found = at_point(&over.map, at);
            point(app, tx, &moved, found);
        })
        .on_hover_change(move |app: &mut App, over, _: &mut Tx| {
            if !over {
                forget(app, &left);
            }
        })
        .on_key(move |app: &mut App, key: &KeyEvent, tx: &mut Tx| {
            let way = match key.key {
                Key::Right => 1,
                Key::Left => -1,
                Key::Enter => {
                    press_bar(app, tx, &of_keys, &stepped, &keys);
                    return true;
                }
                Key::Escape if pointed.is_some() => {
                    forget(app, &stepped);
                    return true;
                }
                _ => return false,
            };
            let bars = map::bars(&keys.map.main, keys.map.total, width);
            let now = pointed.and_then(|it| bars.iter().position(|bar| bar.to >= it.bar.to));
            let next = match now {
                Some(now) => now.saturating_add_signed(way).min(bars.len().saturating_sub(1)),
                None => 0,
            };
            let next = bars.get(next).map(|bar| Pointed { lane: 0, bar: *bar });
            point(app, tx, &stepped, next);
            true
        })
        .on_press(move |app: &mut App, tx: &mut Tx| {
            press_bar(app, tx, &of_press, &pressed, &press);
        })
        .on_focus_change(move |app: &mut App, focused, _: &mut Tx| {
            if !focused {
                forget(app, &blurred);
            }
        })
        .on_unmount(move |app: &mut App, _: &mut Tx| forget(app, &gone))
        .child(drawn)
        .children(ring)
}

fn at_point(map: &Map, at: PointerEvent) -> Option<Pointed> {
    let below = ((at.y - MAIN) / (LANE + LANE_GAP)).ceil().max(0.0) as usize;
    let found = |at_lane: usize| {
        let bars = map::bars(lane(map, at_lane), map.total, at.w);
        map::bar_at(&bars, at.x).map(|bar| Pointed { lane: at_lane, bar: *bar })
    };
    // Where nothing ran beside it, the whole height belongs to the main bar.
    found(below.min(map.beside.len())).or_else(|| found(0))
}

/// Draws again only when the pointer reaches another bar.
fn point(app: &mut App, tx: &mut Tx, key: &str, pointed: Option<Pointed>) {
    let state = &mut app.get_mut::<TimeMap>().pointed;
    let is_here = state.as_ref().is_some_and(|(of, _)| of == key);
    let now = state.as_ref().filter(|_| is_here).map(|(_, it)| *it);
    if now == pointed {
        return tx.live_only();
    }
    *state = pointed.map(|it| (key.to_owned(), it));
}

fn forget(app: &mut App, key: &str) {
    app.get_mut::<TimeMap>().pointed.take_if(|(of, _)| of == key);
}

fn press_bar(app: &mut App, tx: &mut Tx, thread: &ThreadRef, key: &str, turn: &Turn) {
    let pointed = app.get::<TimeMap>().pointed.as_ref().filter(|(of, _)| of == key);
    let Some((_, pointed)) = pointed else { return };
    let piece = pointed.bar.piece;
    // Thinking without words has no row. It led to the step after it.
    let next = || {
        let after = turn.map.ran.iter().enumerate().filter(|(_, ran)| ran.0 >= piece.to);
        after.min_by_key(|(_, ran)| ran.0).map(|(at, _)| at)
    };
    let Some(step) = piece.step.or_else(next) else { return };
    let item = turn.items[step].id.clone();
    app.emit(tx, GoToStep { thread: thread.clone(), item });
}

/// What ran under the pointer, for how long, and when.
fn tip(app: &App, thread: &ThreadRef, turn: &Turn, pointed: &Pointed) -> El {
    let c = &app.colors;
    let Bar { piece, from, to, .. } = pointed.bar;
    let words = tr(app);
    let inside = |it: &&Piece| it.step.is_some() && it.from >= from && it.to <= to;
    let steps = lane(&turn.map, pointed.lane).iter().filter(inside).count();
    let (title, (from, to), step) = match piece.step {
        _ if steps > 1 => {
            (t(app, "{count} short steps", &[("count", steps.into())]), (from, to), None)
        }
        Some(step) => (title(app, thread, turn, step, piece.kind), (from, to), Some(step)),
        None => (look::name(app, Kind::Think), (from, to), None),
    };
    // A step that also ran beside others took longer than its bar here.
    let (from, to) = step.map_or((from, to), |step| match piece.kind {
        Kind::Think => (from, to),
        _ => turn.map.ran[step],
    });
    let failed =
        step.is_some_and(|step| t3_timeline_work::step_label(app, thread, &turn.items[step]).1);
    let mut facts = vec![words.duration(to - from)];
    facts.extend(failed.then(|| t(app, "failed", &[])));
    let clock = [("from", clock(from).into()), ("to", clock(to).into())];
    facts.push(t(app, "from {from} to {to}", &clock));
    let beside = step.map_or(0, |step| turn.map.neighbours(step));
    facts.extend((beside > 0 && !matches!(piece.kind, Kind::Think)).then(|| {
        let words = "{count, plural, one {beside {count} other} other {beside {count} others}}";
        t(app, words, &[("count", beside.into())])
    }));
    let facts = text(facts.join(", ")).font(font::SMALL.features("'tnum' 1")).color(c.text_muted);
    col()
        .max_w(330.0)
        .px(10.0)
        .py(7.0)
        .gap(1.0)
        .child(text(title).font(font::ROW_MEDIUM).color(c.text).truncate())
        .child(facts)
}

fn title(app: &App, thread: &ThreadRef, turn: &Turn, step: usize, kind: Kind) -> String {
    match kind {
        Kind::Think | Kind::Answer => look::name(app, kind),
        _ => t3_timeline_work::step_label(app, thread, &turn.items[step]).0,
    }
}

/// A moment of the turn: `1:24`, `1:02:05`.
fn clock(ms: i64) -> String {
    let all = (ms + 500) / 1_000;
    let (hours, minutes, seconds) = (all / 3_600, all % 3_600 / 60, all % 60);
    match hours {
        0 => format!("{minutes}:{seconds:02}"),
        _ => format!("{hours}:{minutes:02}:{seconds:02}"),
    }
}

fn axis(app: &App, total: i64) -> El {
    const WIDE: f32 = 64.0;
    let c = &app.colors;
    let words = tr(app);
    let label = |said: String| {
        text(said).font(font::TINY.features("'tnum' 1")).color(c.text_faint).a11y_hidden()
    };
    let named = |at: i64| if at % MINUTE == 0 { words.working(at) } else { words.duration(at) };
    let ticks = map::ticks(total).into_iter().map(|at| {
        row()
            .key(format!("tick-{at}"))
            .left_frac(at as f32 / total as f32)
            .w(WIDE)
            .h(AXIS)
            .offset(-WIDE / 2.0, 0.0)
            .center()
            .child(label(named(at)))
    });
    el().w_full()
        .h(AXIS)
        .mt(5.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], c.hairline)
        .children(ticks)
        .child(row().pin(Some(0.0), Some(0.0), None, Some(0.0)).center_y().child(label("0".into())))
        .child(
            row()
                .pin(None, Some(0.0), Some(0.0), Some(0.0))
                .center_y()
                .child(label(words.duration(total))),
        )
}

/// Every kind with its time. Work side by side counted once, so they add up to the turn.
fn legend(app: &App, key: &str, map: &Map) -> El {
    let c = &app.colors;
    let words = tr(app);
    let figure = |ms: i64| {
        text(words.duration(ms)).font(font::SMALL_MEDIUM.features("'tnum' 1")).color(c.text)
    };
    let entries = map.sums().into_iter().map(|(kind, took)| {
        let color = look::color(app, kind);
        let mark = canvas_with(move |[width, height], _| {
            look::paint(Shape::new(), [0.0, 0.0, width, height], kind, color)
        });
        let of = key.to_owned();
        row()
            .key(format!("{key}-{kind:?}"))
            .px(6.0)
            .py(3.0)
            .gap(5.0)
            .radius(6.0)
            .center_y()
            .hover_fill(c.hover())
            .on_hover_change(move |app: &mut App, over, _: &mut Tx| {
                let lit = &mut app.get_mut::<TimeMap>().lit;
                let now = (of.clone(), kind);
                if over {
                    *lit = Some(now);
                } else if *lit == Some(now) {
                    *lit = None;
                }
            })
            .child(mark.size(10.0, 10.0))
            .child(text(look::name(app, kind)).font(font::SMALL).color(c.text_muted))
            .child(figure(took))
    });
    let entries: Vec<El> = entries.collect();
    let entries = row().grow(1.0).w(0.0).flex_wrap().gap(2.0).children(entries);
    let equals = text("=").font(font::SMALL_MEDIUM).color(c.text_muted);
    let total = row().py(3.0).gap(4.0).child(equals).child(figure(map.total));
    // The marks line up with the bars above, and the names keep room to light up.
    row().w_full().pt(6.0).items_start().child(entries.ml(-6.0)).child(total)
}

/// The bars in words.
fn spoken(app: &App, turn: &Turn) -> String {
    let words = tr(app);
    let took =
        |(kind, ms): (Kind, i64)| format!("{} {}", look::name(app, kind), words.duration(ms));
    let all: Vec<String> = turn.map.sums().into_iter().map(took).collect();
    format!("{}. {}", t(app, "What ran when", &[]), all.join(", "))
}

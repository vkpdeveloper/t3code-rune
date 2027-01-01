//! Holding a row archives it. The row fills from the left while it is held. Letting go before it
//! is full empties it again and does nothing else, and moving away drags the row as ever.

use std::time::Duration;

use rune::{Anim, AnimExt, Curve, Drag, Easing, El, Phase, PointerKind, Transition, Tx, el};
use t3_core::{App, ThreadRef};
use t3_store::Store;
use t3_ui::motion;

use crate::actions;
use crate::state::{Rows, close_card, is_renaming, rows};

/// A press that is over by now is a click.
const REST: Duration = Duration::from_millis(300);
const FILL: Duration = Duration::from_millis(650);
/// A little longer than the row takes to empty.
const EMPTY: Duration = Duration::from_millis(300);
/// Pointer travel that is no longer holding still, the same as where a row starts to be dragged.
const SLOP: f32 = 6.0;

pub struct Hold {
    thread: ThreadRef,
    width: f32,
    /// Goes up with every hold, so the timers of an earlier one find themselves out of date.
    turn: u64,
    stage: Stage,
    /// The fill has reached the other end on screen.
    full: bool,
    /// It was held long enough.
    waited: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Drawn for the first time, still empty.
    Empty,
    Filling,
    Emptying,
}

/// For a button inside a row, so that holding it is not holding the row. Only for what can be
/// pressed, as it takes presses from the row.
pub fn own_press(part: El) -> El {
    // Rune gives a long press to the innermost element that asks for one, and this never comes.
    let never = Duration::from_secs(24 * 60 * 60);
    part.on_long_press(|_: &mut App, _, _: &mut Tx| {}).long_press_delay(never)
}

/// Lets a row be held, unless its thread cannot be archived now. `drag` is what moving the row
/// does, as Rune gives a press that was held to nothing else.
pub fn holdable(
    app: &App,
    row: El,
    thread: &ThreadRef,
    drag: impl Fn(&mut App, &mut Tx, &Drag) + 'static,
) -> El {
    let can_archive = app.get::<Store>().thread(thread).is_some_and(|it| it.can_archive());
    if !can_archive || is_renaming(app, thread) {
        return row;
    }
    let thread = thread.clone();
    // A finger that rests on a row opens its menu.
    row.long_press_pointer_kinds([PointerKind::Mouse, PointerKind::Pen])
        .long_press_delay(REST)
        .on_long_press_drag(move |app: &mut App, pointer: &mut Drag, tx: &mut Tx| {
            // The list has nothing to draw as a press begins, but the row does.
            tx.chain_step(|tx| drag(app, tx, pointer));
            match pointer.phase {
                Phase::Down => begin(app, tx, &thread, pointer.w),
                Phase::Move if pointer.dx.hypot(pointer.dy) < SLOP => {}
                Phase::Move | Phase::Up => let_go(app, tx),
            }
        })
}

fn begin(app: &mut App, tx: &mut Tx, thread: &ThreadRef, width: f32) {
    close_card(app);
    let rows = app.get_mut::<Rows>();
    rows.holds += 1;
    let turn = rows.holds;
    let thread = thread.clone();
    let stage = Stage::Empty;
    rows.hold = Some(Hold { thread, width, turn, stage, full: false, waited: false });
    tx.animated();
    t3_ui::after(app, FILL, move |app, tx| go_on(app, tx, turn, |hold| hold.waited = true));
}

/// Archives the thread once its row is full and was held long enough. Neither will do alone: after
/// a stall the timer can come before the release that waits behind it, and under Reduce Motion the
/// fill is there at once.
fn go_on(app: &mut App, tx: &mut Tx, turn: u64, done: impl FnOnce(&mut Hold)) {
    let hold = &mut app.get_mut::<Rows>().hold;
    let current = hold.as_mut().filter(|it| it.turn == turn && it.stage != Stage::Emptying);
    if let Some(current) = current {
        done(current);
        if current.full && current.waited {
            let thread = current.thread.clone();
            *hold = None;
            tx.animated();
            return actions::archive(app, tx, &thread);
        }
    }
    tx.live_only();
}

fn let_go(app: &mut App, tx: &mut Tx) {
    let hold = app.get_mut::<Rows>().hold.as_mut();
    let Some(hold) = hold.filter(|hold| hold.stage != Stage::Emptying) else { return };
    hold.stage = Stage::Emptying;
    let turn = hold.turn;
    tx.animated();
    t3_ui::after(app, EMPTY, move |app, tx| {
        if app.get_mut::<Rows>().hold.take_if(|hold| hold.turn == turn).is_none() {
            tx.live_only();
        }
    });
}

pub fn stage(app: &App, thread: &ThreadRef) -> Option<Stage> {
    rows(app).hold.as_ref().filter(|hold| hold.thread == *thread).map(|hold| hold.stage)
}

/// What fills the row. It slides in from the left, and under Reduce Motion it fades in.
pub fn fill(app: &App, thread: &ThreadRef) -> Option<El> {
    let hold = rows(app).hold.as_ref().filter(|hold| hold.thread == *thread)?;
    let (x, slide) = match hold.stage {
        Stage::Empty => (-hold.width, Anim::INSTANT),
        Stage::Filling => {
            let steady = Curve::tween(FILL.as_secs_f32(), Easing::LINEAR);
            (0.0, steady.completion(hold.turn))
        }
        Stage::Emptying => (-hold.width, motion::ROWS.into()),
    };
    let ink = el()
        .key("fill")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(app.colors.text.alpha(0.14))
        .transition(Transition::opacity())
        .offset(x, 0.0)
        .offset_motion(slide)
        .on_mount(|app: &mut App, tx: &mut Tx| {
            if let Some(hold) = app.get_mut::<Rows>().hold.as_mut()
                && hold.stage == Stage::Empty
            {
                hold.stage = Stage::Filling;
                tx.animated();
            }
        })
        .on_anim_complete(|app: &mut App, turn, finished, tx: &mut Tx| {
            go_on(app, tx, turn, |hold| hold.full |= finished);
        });
    let clip = el().key("hold").absolute(0.0, 0.0).w_full().h_full().clip_rounded(8.0);
    Some(clip.a11y_hidden().child(ink))
}

#[cfg(test)]
mod tests {
    use rune::{Cx, Env, Runtime, col};

    use super::*;

    const WIDTH: f32 = 224.0;

    fn thread() -> ThreadRef {
        ThreadRef { environment: "here".into(), thread: "a".into() }
    }

    fn hold(app: &App) -> &Hold {
        rows(app).hold.as_ref().unwrap()
    }

    /// A row on screen, just pressed for long enough to be held.
    fn held(env: Env) -> Runtime<App> {
        let mut app = App::default();
        app.insert(Rows::default());
        let row =
            |app: &App, _: &mut Cx<App>| col().size(WIDTH, 28.0).children(fill(app, &thread()));
        let mut rt = Runtime::new(app, row, (WIDTH, 28.0), env);
        rt.frame(0.0);
        rt.update(|app, tx| begin(app, tx, &thread(), WIDTH));
        rt
    }

    fn run(rt: &mut Runtime<App>, seconds: f32) {
        for _ in 0..(seconds * 60.0) as usize {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn the_row_is_full_once_it_was_held_long_enough() {
        let mut rt = held(Env::new(true, 1.0));
        run(&mut rt, 0.5);
        assert_eq!(stage(&rt.state, &thread()), Some(Stage::Filling));
        assert!(!hold(&rt.state).full);
        run(&mut rt, 0.3);
        assert!(hold(&rt.state).full);
    }

    #[test]
    fn letting_go_empties_the_row_and_it_never_gets_full() {
        let mut rt = held(Env::new(true, 1.0));
        run(&mut rt, 0.5);
        rt.update(let_go);
        run(&mut rt, 1.0);
        assert_eq!(stage(&rt.state, &thread()), Some(Stage::Emptying));
        assert!(!hold(&rt.state).full);
        // The time of that hold runs out only now, after a stall. It no longer counts.
        rt.update(|app, tx| go_on(app, tx, 1, |hold| hold.waited = true));
        assert!(!hold(&rt.state).waited);
        // A new hold starts over.
        rt.update(|app, tx| begin(app, tx, &thread(), WIDTH));
        run(&mut rt, 0.3);
        rt.update(|app, tx| go_on(app, tx, 1, |hold| hold.waited = true));
        assert!(!hold(&rt.state).full && !hold(&rt.state).waited);
    }

    #[test]
    fn a_full_row_still_waits_for_its_time() {
        let mut rt = held(Env::new(true, 1.0));
        rt.set_system_reduced_motion(true);
        run(&mut rt, 0.8);
        assert!(hold(&rt.state).full);
        assert_eq!(stage(&rt.state, &thread()), Some(Stage::Filling));
    }

    #[test]
    fn only_the_held_row_fills() {
        let rt = held(Env::new(true, 1.0));
        let other = ThreadRef { thread: "b".into(), ..thread() };
        assert_eq!(stage(&rt.state, &other), None);
        assert!(fill(&rt.state, &other).is_none());
    }
}

//! The marks at the bottom of the sidebar: All projects, every profile, and a plus.

use std::collections::HashSet;

use rune::{Anim, Color, Drag, El, Phase, PointerPress, Side, Tx, col, el, row, text};
use t3_core::{App, EnvironmentId};
use t3_prefs::{keys, t};
use t3_sidebar_chrome as chrome;
use t3_store::Id;
use t3_ui::{Icon, font, icon, motion};

use crate::faces::{self, face};
use crate::{At, Profile, Profiles, edit_list, exists, go, make, on_sidebar, sheet, state, title};

/// The line of a person without profiles, and the plus after the marks.
pub(crate) const FIRST: &str = "profile-first";
pub(crate) const PLUS: &str = "profile-mark-new";
const HEIGHT: f32 = 28.0;
const GAP: f32 = 2.0;
const WIDEST: f32 = 38.0;
/// With more than fit at this width they go on in a second line.
const NARROWEST: f32 = 28.0;
/// Pointer travel that turns a press into a drag.
const START: f32 = 5.0;

/// A mark that is being moved.
pub(crate) struct Lift {
    id: Id,
    from: usize,
    to: usize,
    by: [f32; 2],
}

/// How wide each mark is, and how many stand in a line.
fn fit(room: f32, count: usize) -> (f32, usize) {
    let width = ((room + GAP) / count as f32 - GAP).floor().clamp(NARROWEST, WIDEST);
    let across = (((room + GAP) / (width + GAP)).floor() as usize).max(1);
    (width, across)
}

/// Where a mark dragged this far lands among `count` profiles. All projects stays first.
fn destination(from: usize, by: [f32; 2], width: f32, across: usize, count: usize) -> usize {
    let steps = (by[0] / (width + GAP)).round() as i32;
    let lines = (by[1] / (HEIGHT + GAP)).round() as i32;
    let to = from as i32 + steps + lines * across as i32;
    to.clamp(0, count as i32 - 1) as usize
}

/// Which profiles have one of these projects. All projects stands for those no profile has.
pub fn waiting_in(app: &App, waiting: &HashSet<(EnvironmentId, Id)>) -> HashSet<At> {
    let mut found = HashSet::new();
    if !crate::has_any(app) {
        return found;
    }
    let scope = chrome::scope(app);
    for (environment, project) in waiting {
        let Some(group) = scope.group_of(environment, project) else { continue };
        let holders = state(app).list.iter().filter(|it| crate::holds_group(it, group));
        let ids: Vec<At> = holders.map(|profile| Some(profile.id.clone())).collect();
        if ids.is_empty() {
            found.insert(None);
        }
        found.extend(ids);
    }
    found
}

/// `side` is where the sidebar ends, 0 while it is hidden, and `waiting` the profiles with a
/// thread that waits for the person. Without any profile this is one quiet line.
pub fn marks(app: &App, width: f32, side: f32, waiting: &HashSet<At>) -> Option<El> {
    let state = app.try_get::<Profiles>()?;
    state.side.set(side);
    if state.list.is_empty() {
        let any = app.get::<t3_store::Store>().projects().next().is_some();
        return any.then(|| first(app));
    }
    let room = width - 20.0;
    let count = state.list.len() + 2;
    let (width, across) = fit(room, count);
    let here = on_sidebar(app);
    let all = {
        let label = t(app, "All projects", &[]);
        let ink = if here.is_none() { app.colors.text } else { app.colors.text_faint };
        let glyph = faces::every(16.0, ink).group_color(app.colors.text);
        let on = here.is_none().then(|| app.colors.hover());
        let look = Look { width, on, waits: waiting.contains(&None) };
        mark(app, "profile-mark-all", label, "profile.all", look, glyph)
            .on_press(|app: &mut App, tx: &mut Tx| go(app, tx, None))
    };
    let lift = state.lift.as_ref().filter(|lift| exists(app, &Some(lift.id.clone())));
    let profiles = state.list.iter().enumerate().map(|(at, profile)| {
        let waits = waiting.contains(&Some(profile.id.clone()));
        let mark = one(app, profile, at, width, here.as_ref() == Some(&profile.id), waits);
        let mark = match lift {
            Some(lift) if lift.from == at => {
                let mark = mark.fill(app.colors.raised).paint_order(1);
                mark.offset(lift.by[0], lift.by[1]).offset_motion(Anim::INSTANT)
            }
            Some(lift) => {
                let [x, y] = aside(at, lift, width, across);
                mark.offset(x, y).offset_motion(motion::CONTROL)
            }
            None => mark.offset(0.0, 0.0).offset_motion(Anim::INSTANT),
        };
        draggable(mark, profile.id.clone(), at, width, across)
    });
    let plus = {
        let glyph = icon(Icon::Plus, 16.0).color(app.colors.text_faint);
        let glyph = glyph.group_color(app.colors.text);
        let look = Look { width, on: None, waits: false };
        let label = t(app, "New profile", &[]);
        mark(app, PLUS, label, "profile.new", look, glyph).on_press(make)
    };
    let line = row()
        .key("sidebar-profiles")
        .w_full()
        .px(10.0)
        .pt(6.0)
        .gap(GAP)
        .flex_wrap()
        .role("group")
        .label(t(app, "Profiles", &[]))
        .child(all)
        .children(profiles)
        .child(plus);
    title::mark_menu(app);
    Some(line)
}

/// How far the others make room.
fn aside(at: usize, lift: &Lift, width: f32, across: usize) -> [f32; 2] {
    let to = if lift.from < at && at <= lift.to {
        at - 1
    } else if lift.to <= at && at < lift.from {
        at + 1
    } else {
        at
    };
    // All projects takes the first place.
    let place = |at: usize| [((at + 1) % across) as f32, ((at + 1) / across) as f32];
    let (now, then) = (place(at), place(to));
    [(then[0] - now[0]) * (width + GAP), (then[1] - now[1]) * (HEIGHT + GAP)]
}

struct Look {
    width: f32,
    on: Option<Color>,
    waits: bool,
}

fn mark(app: &App, key: &str, label: String, command: &str, look: Look, glyph: El) -> El {
    let c = &app.colors;
    let said = if look.waits {
        t(app, "{name}, a thread waits for you", &[("name", label.as_str().into())])
    } else {
        label.clone()
    };
    let help = match keys::label(app, command) {
        Some(keys) => format!("{said} ({keys})"),
        None => said.clone(),
    };
    let dot = look.waits.then(|| {
        let dot = el().pin(None, Some(4.0), Some(3.0), None).size(7.0, 7.0).radius(3.5);
        dot.fill(c.attention).outline(2.0, 0.0, chrome::ground(app)).transition(motion::pop())
    });
    let mark = row()
        .key(key.to_owned())
        .size(look.width, HEIGHT)
        .center()
        .radius(8.0)
        .hover_group()
        .role("button")
        .label(said)
        .help(help)
        .help_side(Side::Top)
        .a11y_selected(look.on.is_some())
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, -1.5, c.focus)
        .child(glyph)
        .children(dot);
    match look.on {
        Some(fill) => mark.fill(fill),
        None => mark.hover_fill(c.hover()),
    }
}

fn one(app: &App, profile: &Profile, at: usize, width: f32, on: bool, waits: bool) -> El {
    let ink = faces::color(app, &profile.color);
    let glyph =
        if on { face(profile, 16.0, ink) } else { face(profile, 16.0, app.colors.text_faint) };
    let name = if profile.name.trim().is_empty() {
        t(app, "New profile", &[])
    } else {
        profile.name.clone()
    };
    let command = format!("profile.jump.{}", at + 1);
    let look = Look { width, on: on.then(|| ink.alpha(0.17)), waits };
    let (to, menu) = (profile.id.clone(), profile.id.clone());
    let key = format!("profile-mark-{}", profile.id);
    mark(app, &key, name, &command, look, glyph)
        .on_press(move |app: &mut App, tx: &mut Tx| {
            if sheet::is_open(app) && on_sidebar(app).as_ref() == Some(&to) {
                return;
            }
            go(app, tx, Some(to.clone()));
        })
        .on_secondary_press(move |app: &mut App, press: PointerPress, tx: &mut Tx| {
            title::open_menu(app, tx, &menu, &key, [press.x, press.y]);
        })
}

fn draggable(mark: El, id: Id, at: usize, width: f32, across: usize) -> El {
    mark.on_drag(move |app: &mut App, drag: &mut Drag, tx: &mut Tx| {
        let count = state(app).list.len();
        match drag.phase {
            Phase::Down => tx.live_only(),
            Phase::Move => {
                let far = drag.dx.abs().max(drag.dy.abs()) >= START;
                let state = app.get_mut::<Profiles>();
                if state.lift.is_none() && !far || count < 2 {
                    return tx.live_only();
                }
                let by = [drag.dx, drag.dy];
                let to = destination(at, by, width, across, count);
                state.lift = Some(Lift { id: id.clone(), from: at, to, by });
                tx.animated();
            }
            Phase::Up => {
                let Some(lift) = app.get_mut::<Profiles>().lift.take() else {
                    return tx.live_only();
                };
                tx.animated();
                if drag.cancelled() || lift.to == lift.from {
                    return;
                }
                edit_list(app, tx, |list| {
                    // Others may have come or gone under the pointer.
                    if let Some(from) = list.iter().position(|profile| profile.id == lift.id) {
                        let profile = list.remove(from);
                        list.insert(lift.to.min(list.len()), profile);
                    }
                });
            }
        }
    })
}

/// The one thing a person without profiles sees of them.
fn first(app: &App) -> El {
    let c = &app.colors;
    let label = t(app, "Make your first profile", &[]);
    let line = row()
        .key(FIRST)
        .w_full()
        .h(HEIGHT)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .hover_fill(c.hover())
        .hover_group()
        .role("button")
        .label(label.clone())
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, -1.5, c.focus)
        .on_press(make)
        .child(icon(Icon::Plus, 16.0).color(c.text_faint).group_color(c.text))
        .child(text(label).font(font::ROW).color(c.text_faint).group_color(c.text).truncate());
    col().key("sidebar-profiles").w_full().px(8.0).pt(6.0).child(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_shrink_before_they_take_a_second_line() {
        assert_eq!(fit(220.0, 5), (38.0, 5));
        assert_eq!(fit(220.0, 7), (29.0, 7));
        assert_eq!(fit(220.0, 20), (28.0, 7));
    }

    #[test]
    fn a_dragged_mark_lands_where_it_is_let_go_and_never_before_all_projects() {
        assert_eq!(destination(0, [45.0, 0.0], 38.0, 5, 3), 1);
        assert_eq!(destination(2, [-400.0, 0.0], 38.0, 5, 3), 0);
        assert_eq!(destination(1, [400.0, 3.0], 38.0, 5, 3), 2);
        // One line down.
        assert_eq!(destination(1, [0.0, 30.0], 28.0, 7, 12), 8);
        let lift = Lift { id: "a".into(), from: 0, to: 6, by: [0.0; 2] };
        // The first in the second line goes to the end of the first.
        assert_eq!(aside(6, &lift, 28.0, 7), [180.0, -30.0]);
    }
}

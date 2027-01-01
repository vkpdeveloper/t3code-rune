//! Up to four threads in the rows and columns of one tab, behind the Labs switch. The page's own
//! thread is in one of the panes, and the others show the side conversations.

use rune::{Anim, Cx, Drag, El, Phase, Tx, col, el, row, text};
use t3_core::{App, Split, ThreadRef};
use t3_prefs::{keys, t};
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, SplitAxis, SplitHandle, Toast, font};

use crate::split::{GAP, PAGE, PANE_RADIUS, body, half, offers, pane_key};
use crate::tree::{Bar, MOST, Rect, Side, Tree, next};
use crate::{ThreadTabs, close_by_hand, focus_pane, save, show, shown, tabs, update, view};

/// A thread with less than this cannot be read, or has no room for its message box.
pub const LEAST: [f32; 2] = [320.0, 280.0];
const TITLE: f32 = 34.0;
/// This near to an edge of the page a thread goes beside all the others.
const RIM: f32 = 24.0;
/// This part of a pane, along each edge, puts a thread beside it. The middle swaps.
const EDGE: f32 = 0.3;
/// What the message box takes of a pane. A thread dropped there is mentioned in the message.
const WRITES: f32 = 130.0;

/// Where a thread held over the page would go.
#[derive(Clone, Debug, PartialEq)]
pub struct Landing {
    /// What the tab becomes. None where a thread cannot go, and then `words` say why.
    pub tree: Option<Tree<ThreadRef>>,
    held: Vec<ThreadRef>,
    /// Makes way for it, and gets a tab of its own.
    out: Option<ThreadRef>,
    /// In the window.
    rect: Rect,
    words: &'static str,
}

/// How a thread is held.
#[derive(Clone, Copy, PartialEq)]
pub enum Grip {
    Sidebar,
    /// With all threads in it.
    Tab,
    Title,
}

const FULL: &str = "A tab holds four threads at most";
const SMALL: &str = "No room here. A thread needs at least 320 by 280 points.";

fn holds([x, y, w, h]: Rect, at: [f32; 2], by: f32) -> bool {
    (x - by..x + w + by).contains(&at[0]) && (y - by..y + h + by).contains(&at[1])
}

/// Around all the places.
fn around(rects: impl Iterator<Item = Rect>) -> Option<Rect> {
    rects.reduce(|[x, y, w, h], [x2, y2, w2, h2]| {
        let (left, top) = (x.min(x2), y.min(y2));
        [left, top, (x + w).max(x2 + w2) - left, (y + h).max(y2 + h2) - top]
    })
}

/// The threads of the tab on screen.
pub fn tree(app: &App, here: &ThreadRef) -> Tree<ThreadRef> {
    let panes = tabs(app).panes_of(here);
    panes.map_or_else(|| Tree::One(here.clone()), |panes| panes.tree.clone())
}

pub fn landing(app: &App, thread: &ThreadRef, from: Grip, at: [f32; 2]) -> Option<Landing> {
    let stage = app.get::<ThreadTabs>().strip.stage.get()?;
    let tree = tree(app, &shown(app)?);
    let new = match tabs(app).panes_of(thread).filter(|_| from == Grip::Tab) {
        Some(panes) => panes.tree.clone(),
        None => Tree::One(thread.clone()),
    };
    land(&tree, &new, from, stage, at)
}

/// Works from where the panes are at rest, so that making room does not change the answer.
fn land(
    tree: &Tree<ThreadRef>,
    new: &Tree<ThreadRef>,
    from: Grip,
    stage: Rect,
    at: [f32; 2],
) -> Option<Landing> {
    let held: Vec<ThreadRef> = new.all().into_iter().cloned().collect();
    let moves = tree.has(&held[0]);
    // The tab on screen only moves along the strip.
    if !holds(stage, at, 0.0) || moves && from == Grip::Tab {
        return None;
    }
    let rest = tree.keep(&|it| !held.contains(it))?;
    let laid = tree.lay(stage, LEAST, GAP);
    let (hit, rect) = laid.panes.iter().find(|(_, rect)| holds(*rect, at, GAP / 2.0))?;
    let refuse = |words| Landing { tree: None, held: held.clone(), out: None, rect: *rect, words };
    let takes = |tree: Tree<ThreadRef>, out: Option<ThreadRef>, words| {
        if !tree.fits(stage, LEAST, GAP) {
            return refuse(SMALL);
        }
        let panes = tree.lay(stage, LEAST, GAP).panes;
        let places = panes.iter().filter(|(it, _)| held.contains(it)).map(|(_, rect)| *rect);
        let rect = around(places).unwrap_or(stage);
        Landing { tree: Some(tree), held: held.clone(), out, rect, words }
    };
    let beside = |pane: Option<&ThreadRef>, side: Side| {
        if rest.all().len() + held.len() > MOST {
            return refuse(FULL);
        }
        let words = if moves { "Move here" } else { "Open here" };
        takes(rest.put(pane, side, new.clone()), None, words)
    };
    // How far it is from each edge of a place, in points.
    let edges = |[x, y, w, h]: Rect, bottom: f32| {
        let away = [at[0] - x, x + w - at[0], at[1] - y, (y + h - bottom - at[1]).max(0.0)];
        Side::ALL.into_iter().zip(away)
    };
    let nearest = |edges: &mut dyn Iterator<Item = (Side, f32)>| {
        edges.min_by(|(_, a), (_, b)| a.total_cmp(b))
    };
    let several = rest.all().len() > 1;
    let rim = nearest(&mut edges(stage, 0.0)).filter(|(_, away)| several && *away < RIM);
    if let Some((side, _)) = rim {
        let all = beside(None, side);
        if all.tree.is_some() {
            return Some(all);
        }
    }
    if held.contains(hit) {
        return None;
    }
    let bottom = rect[1] + rect[3] - WRITES;
    if from == Grip::Sidebar && at[1] > bottom {
        return None;
    }
    let mut shares = edges(*rect, WRITES).map(|(side, away)| {
        let down = matches!(side, Side::Above | Side::Below);
        (side, away / rect[if down { 3 } else { 2 }])
    });
    let edge = nearest(&mut shares).filter(|(_, share)| *share < EDGE);
    Some(match edge {
        Some((side, _)) => beside(Some(hit), side),
        None if moves => takes(tree.swap(hit, &held[0]), None, "Swap places"),
        None if rest.all().len() - 1 + held.len() > MOST => refuse(FULL),
        None => takes(tree.replace(hit, new), Some(hit.clone()), "Show here instead"),
    })
}

/// Puts what was held where it was let go.
pub fn land_on(app: &mut App, tx: &mut Tx, landing: Landing) {
    let (Some(tree), Some(here)) = (landing.tree, shown(app)) else { return };
    let front = match &landing.held[..] {
        [one] => one.clone(),
        several => {
            let front = tabs(app).panes_of(&several[0]).map(|panes| panes.front.clone());
            front.unwrap_or_else(|| several[0].clone())
        }
    };
    update(app, tx, |tabs| tabs.arrange(tree, &here, &front));
    show(app, tx, &front);
}

/// Where one more thread fits: right of a pane or below it, or else beside all of them.
fn free(
    app: &App,
    here: &ThreadRef,
    new: &Tree<ThreadRef>,
) -> Result<Tree<ThreadRef>, &'static str> {
    let tree = tree(app, here);
    if tree.all().len() + new.all().len() > MOST {
        return Err(FULL);
    }
    let Some(stage) = app.get::<ThreadTabs>().strip.stage.get() else {
        return Ok(tree.put(Some(here), Side::Right, new.clone()));
    };
    let places = [Some(here), None].into_iter().flat_map(|beside| {
        [Side::Right, Side::Below].map(|side| tree.put(beside, side, new.clone()))
    });
    let mut places = places.filter(|tree| tree.fits(stage, LEAST, GAP));
    places.next().ok_or("No room for another thread. Close one or make the window larger.")
}

/// Whether one more thread fits beside this one. Says so when it does not.
pub fn has_room(app: &mut App, tx: &mut Tx, here: &ThreadRef) -> bool {
    match free(app, here, &Tree::One(here.clone())) {
        Ok(_) => true,
        Err(words) => {
            let title = t(app, words, &[]);
            t3_ui::toast(app, tx, Toast::info(title).key("no-room-for-pane"));
            false
        }
    }
}

/// Opens a thread in the tab on screen, or goes to it there.
pub fn open(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let Some(here) = shown(app).filter(|here| !tree(app, here).has(thread)) else {
        return show(app, tx, thread);
    };
    if !has_room(app, tx, &here) {
        return;
    }
    if let Ok(tree) = free(app, &here, &Tree::One(thread.clone())) {
        update(app, tx, |tabs| tabs.arrange(tree, &here, thread));
        show(app, tx, thread);
    }
}

/// The pane on one side of the thread, by how the tab is arranged and not by its size.
pub fn beside(app: &App, thread: &ThreadRef, side: Side) -> Option<ThreadRef> {
    let laid = tabs(app).panes_of(thread)?.tree.lay([0.0, 0.0, 4096.0, 4096.0], [0.0; 2], 0.0);
    next(&laid.panes, thread, side).cloned()
}

/// Shows the thread in use alone, or all threads of its tab again.
pub fn fill(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    if tabs(app).panes_of(thread).is_none() {
        return;
    }
    t3_timeline::remember_sides(app, tx);
    update(app, tx, |tabs| {
        if let Some(panes) = tabs.panes_mut(thread) {
            panes.filled = !panes.filled;
        }
    });
    if shown(app).as_ref() != Some(thread) {
        show(app, tx, thread);
    }
}

pub fn page(app: &App, cx: &mut Cx<App>, page: El, main: El) -> El {
    let strip = &app.get::<ThreadTabs>().strip;
    let here = t3_composer::current(app);
    let own = col().key(pane_key(here.as_ref())).min_w(0.0);
    let alone = |own: El, main: El| own.h_full().grow(1.0).child(body(main));
    let (Some(here), Some([x, y, width, height])) = (here, cx.layout(PAGE)) else {
        strip.stage.set(None);
        return page.child(alone(own, main));
    };
    let panes = tabs(app).panes_of(&here);
    let drawer = panes.and_then(|_| t3_right_panel::drawer(app, cx, width - 4.0 * GAP, GAP));
    let docked = drawer.as_ref().filter(|it| !it.maximized).map_or(0.0, |it| it.width + GAP);
    let stage = [x + GAP, y + GAP, width - 2.0 * GAP - docked, height - 2.0 * GAP];
    strip.stage.set(Some(stage));
    let landing = strip.landing.as_ref();
    // The page makes room, but not for what takes the place of another or cannot go there.
    let coming = landing.filter(|landing| landing.out.is_none()).and_then(|it| it.tree.as_ref());
    let tree = match (coming, panes) {
        (Some(tree), _) => tree.clone(),
        (None, Some(panes)) => panes.tree.clone(),
        (None, None) => Tree::One(here.clone()),
    };
    let filled = panes.is_some_and(|panes| panes.filled) && landing.is_none();
    let fits = tree.fits(stage, LEAST, GAP);
    app.get::<Split>().collapsed.set(filled || !fits);
    let slot = landing.map(|landing| slot(app, landing, [x, y]));
    if panes.is_none() && coming.is_none() {
        return page.child(alone(own, main)).children(slot);
    }

    let inside = |[left, top, w, h]: Rect| [left - x, top - y, w, h];
    let place = |pane: El, rect: Rect| {
        let [left, top, w, h] = inside(rect);
        pane.absolute(left, top).size(w, h)
    };
    let laid = match filled || !fits {
        true => Tree::One(here.clone()).lay(stage, LEAST, GAP),
        false => tree.lay(stage, LEAST, GAP),
    };
    let covered = drawer.as_ref().is_some_and(|drawer| drawer.maximized);
    let mut main = Some(main);
    let mut shown: Vec<El> = Vec::new();
    for (thread, rect) in &laid.panes {
        let content = if *thread == here {
            main.take().map(|main| col().w_full().h_full().child(main).children(offers(app, &here)))
        } else if Split::holds(app, thread) {
            Some(half(app, cx, thread))
        } else {
            // On its way here.
            None
        };
        let Some(content) = content else { continue };
        let lifted = landing.is_some_and(|landing| landing.held.contains(thread));
        let title = panes.map(|panes| title(app, thread, *thread == here, panes.filled, fits));
        let pane = col()
            .key(pane_key(Some(thread)))
            .clip_rounded(PANE_RADIUS)
            .radius(PANE_RADIUS)
            .border(1.0, app.colors.hairline)
            .opacity(if lifted { 0.45 } else { 1.0 })
            .children(title)
            .child(body(content));
        let pane = place(pane, *rect);
        shown.push(if covered && *thread != here { pane.inert() } else { pane });
    }
    let bars = laid.bars.iter().filter(|_| landing.is_none());
    let bars: Vec<El> = bars.map(|bar| place(edge(app, &here, bar), bar.rect)).collect();
    let page = page.children(shown).children(bars).children(slot);
    let Some(drawer) = drawer else { return page };
    // Over a conversation that is fading out where the panel already was.
    let panel = drawer.view.clip_rounded(PANE_RADIUS).radius(PANE_RADIUS).paint_order(1);
    let panel = panel.border(1.0, app.colors.hairline);
    let [left, top, w, h] = [GAP, GAP, width - 2.0 * GAP, height - 2.0 * GAP];
    if drawer.maximized {
        return page.child(panel.absolute(left, top).size(w, h));
    }
    let from = width - GAP - drawer.width;
    page.child(row().absolute(from - GAP, top).size(GAP, h).child(drawer.edge))
        .child(panel.absolute(from, top).size(drawer.width, h))
}

/// Where the thread would go, or why it cannot.
fn slot(app: &App, landing: &Landing, [x, y]: [f32; 2]) -> El {
    let c = &app.colors;
    let fits = landing.tree.is_some();
    let ink = if fits { c.focus } else { c.attention };
    let words = text(t(app, landing.words, &[])).font(font::BODY_MEDIUM).color(ink);
    let words = row().px(12.0).py(6.0).radius(8.0).fill(c.overlay).child(words.wrap().shrink());
    let [left, top, w, h] = landing.rect;
    let slot = row()
        .key("split-target")
        .absolute(left - x, top - y)
        .size(w, h)
        .px(12.0)
        .center()
        .radius(PANE_RADIUS)
        .paint_order(2)
        .a11y_hidden()
        .child(words);
    if fits {
        slot.fill(c.accent_soft()).border(1.5, c.accent)
    } else {
        slot.fill(c.canvas.alpha(0.6)).border(1.0, c.attention.alpha(0.5))
    }
}

/// The line between two panes.
fn edge(app: &App, here: &ThreadRef, bar: &Bar) -> El {
    let axis = if bar.down { SplitAxis::Vertical } else { SplitAxis::Horizontal };
    let (here, moved) = (here.clone(), bar.clone());
    let path: Vec<String> = bar.path.iter().map(usize::to_string).collect();
    let key = format!("pane-edge-{}-{}", path.join("."), bar.index);
    let [least, most] = bar.range;
    let handle = SplitHandle::new(key.clone(), axis, bar.size, least..=most)
        .reset((bar.both / 2.0).clamp(least, most))
        .gap(GAP)
        .on_resize(move |app, size, done, _| {
            let tabs = &mut app.get_mut::<ThreadTabs>().tabs;
            if let Some(panes) = tabs.panes_mut(&here) {
                panes.tree.resize(&moved, size);
            }
            if done {
                save(app);
            }
        })
        .build(app);
    let line = if bar.down { col() } else { row() };
    line.key(format!("{key}-place")).child(handle)
}

/// The bar over a pane. The tinted one is where the keyboard is, and each is a handle to move by.
fn title(app: &App, thread: &ThreadRef, focused: bool, filled: bool, fits: bool) -> El {
    let c = &app.colors;
    let name = view::title(app, thread);
    let lit = focused && !t3_right_panel::has_focus(app);
    let id = format!("{}-{}", thread.environment, thread.thread);
    let button = |icon: Icon, label: &str, key: &str| {
        Button::icon(icon, t(app, label, &[]))
            .key(format!("{key}-{id}"))
            .kind(ButtonKind::GhostMuted)
            .size(ButtonSize::Xs)
    };
    let to = thread.clone();
    let (icon, label) = match filled {
        true => (Icon::Minimize2, "Show all threads of this tab"),
        false => (Icon::Maximize2, "Fill the window"),
    };
    let fills = button(icon, label, "pane-fill").on_press(move |app, tx| fill(app, tx, &to));
    let fills = match keys::label(app, "tabs.fillPane") {
        Some(keys) => fills.shortcut(keys),
        None => fills,
    };
    let to = thread.clone();
    let closes = button(Icon::X, "Close", "pane-close")
        .on_press(move |app, tx| close_by_hand(app, tx, std::slice::from_ref(&to)));
    let style = if focused { font::SMALL_MEDIUM } else { font::SMALL };
    let words = text(name.clone()).font(style).color(if focused { c.text } else { c.text_muted });
    let bar = row()
        .key(format!("pane-title-{id}"))
        .w_full()
        .h(TITLE)
        .shrink_by(0.0)
        .pl(11.0)
        .pr(5.0)
        .gap(8.0)
        .items_center()
        .label(name)
        .child(el().shrink_by(0.0).child(view::lead(app, thread)))
        .child(words.truncate_fade().grow(1.0).w(0.0))
        .children(view::mark(app, thread).map(|mark| el().shrink_by(0.0).child(mark)))
        .children(fits.then(|| fills.build(app)))
        .child(closes.build(app));
    let bar = if lit { bar.fill(c.accent_soft()) } else { bar };
    let thread = thread.clone();
    bar.on_drag(move |app: &mut App, drag: &mut Drag, tx: &mut Tx| carry(app, tx, &thread, drag))
}

/// Moves a pane by its title. A press without a move goes to it, and a second one fills the window.
fn carry(app: &mut App, tx: &mut Tx, thread: &ThreadRef, drag: &Drag) {
    match drag.phase {
        Phase::Down if drag.clicks == 2 => fill(app, tx, thread),
        Phase::Down => tx.live_only(),
        Phase::Move => {
            let strip = &app.get::<ThreadTabs>().strip;
            if strip.moving.is_none() && drag.dx.hypot(drag.dy) < view::DRAG_START {
                return tx.live_only();
            }
            let landing = landing(app, thread, Grip::Title, drag.window);
            let strip = &mut app.get_mut::<ThreadTabs>().strip;
            strip.moving = Some((thread.clone(), drag.window));
            strip.landing = landing;
            tx.animated();
        }
        Phase::Up => {
            let strip = &mut app.get_mut::<ThreadTabs>().strip;
            let (moved, landing) = (strip.moving.take(), strip.landing.take());
            tx.animated();
            if moved.is_none() {
                if drag.clicks < 2 {
                    focus_pane(app, tx, thread);
                }
            } else if let Some(landing) = landing.filter(|_| !drag.cancelled()) {
                land_on(app, tx, landing);
            }
        }
    }
}

/// A small map of a tab with several threads, with the one it is named after lit.
pub fn map(app: &App, thread: &ThreadRef) -> Option<El> {
    let panes = tabs(app).panes_of(thread)?;
    let c = &app.colors;
    let laid = panes.tree.lay([0.0, 0.0, 16.0, 14.0], [0.0; 2], 2.0);
    let parts = laid.panes.into_iter().map(|(it, [x, y, w, h])| {
        let ink = if it == *thread { c.accent } else { c.text.alpha(0.3) };
        el().absolute(x, y).size(w, h).radius(1.0).fill(ink)
    });
    Some(el().key("panes").size(16.0, 14.0).children(parts).a11y_hidden())
}

/// The name of a pane under the pointer while it moves.
pub fn carried(app: &App, thread: &ThreadRef, [x, y]: [f32; 2], width: f32) -> El {
    let words = text(view::title(app, thread)).font(font::SMALL_MEDIUM).color(app.colors.text);
    let tab = row()
        .key("thread-tab-carried")
        .absolute(x - width / 3.0, y - TITLE / 2.0)
        .size(width, TITLE)
        .offset_motion(Anim::INSTANT)
        .frame_motion(Anim::INSTANT)
        .px(11.0)
        .gap(8.0)
        .items_center()
        .child(view::lead(app, thread))
        .child(words.truncate_fade().grow(1.0).w(0.0));
    t3_ui::surface(app, tab, 9.0).a11y_hidden()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STAGE: Rect = [0.0, 0.0, 1006.0, 706.0];

    fn at(id: &str) -> ThreadRef {
        ThreadRef { environment: "here".into(), thread: id.into() }
    }

    fn land_at(tree: &Tree<ThreadRef>, id: &str, from: Grip, point: [f32; 2]) -> Option<Landing> {
        land(tree, &Tree::One(at(id)), from, STAGE, point)
    }

    fn order(landing: &Landing) -> String {
        let tree = landing.tree.as_ref().expect("it fits");
        tree.all().into_iter().map(|it| &*it.thread).collect()
    }

    #[test]
    fn each_part_of_a_pane_is_a_place_to_drop() {
        let one = Tree::One(at("a"));
        let land = |point| land_at(&one, "x", Grip::Sidebar, point).unwrap();
        let (left, right) = (land([30.0, 300.0]), land([980.0, 300.0]));
        assert_eq!((order(&left), order(&right)), ("xa".into(), "ax".into()));
        assert_eq!(right.rect, [506.0, 0.0, 500.0, 706.0]);
        assert_eq!(land([500.0, 40.0]).rect, [0.0, 0.0, 1006.0, 350.0]);
        assert_eq!(land([500.0, 540.0]).rect, [0.0, 356.0, 1006.0, 350.0]);
        let middle = land([500.0, 300.0]);
        assert_eq!((order(&middle), middle.out), ("x".into(), Some(at("a"))));
        // Over the message box the thread is mentioned, unless it is a pane that moves.
        assert_eq!(land_at(&one, "x", Grip::Sidebar, [500.0, 650.0]), None);
        assert_eq!(land_at(&one, "a", Grip::Sidebar, [30.0, 300.0]), None);
    }

    #[test]
    fn a_pane_moves_or_swaps_inside_its_tab() {
        let two = Tree::row(at("a"), at("b"), 0.5);
        let below = land_at(&two, "a", Grip::Title, [750.0, 560.0]).unwrap();
        assert_eq!((order(&below), below.rect), ("ba".into(), [0.0, 356.0, 1006.0, 350.0]));
        let swap = land_at(&two, "a", Grip::Title, [750.0, 300.0]).unwrap();
        assert_eq!((order(&swap), swap.words), ("ba".into(), "Swap places"));
        assert_eq!(land_at(&two, "a", Grip::Title, [250.0, 300.0]), None);
        assert_eq!(land_at(&two, "a", Grip::Tab, [750.0, 300.0]), None);
    }

    #[test]
    fn a_drop_without_room_is_refused_and_says_why() {
        // Three columns fit in 1006 points and a fourth does not.
        let three = Tree::row(at("a"), at("b"), 0.5).put(None, Side::Right, Tree::One(at("c")));
        let refused = land_at(&three, "x", Grip::Sidebar, [40.0, 300.0]).unwrap();
        assert_eq!((refused.tree, refused.words), (None, SMALL));
        let below = land_at(&three, "x", Grip::Sidebar, [160.0, 540.0]).unwrap();
        assert_eq!(order(&below), "axbc");
        let four = below.tree.unwrap();
        let refused = land_at(&four, "y", Grip::Tab, [500.0, 100.0]).unwrap();
        assert_eq!((refused.tree, refused.words), (None, FULL));
        // One can still take the place of another.
        let instead = land_at(&four, "y", Grip::Tab, [500.0, 300.0]).unwrap();
        assert_eq!((order(&instead), instead.out), ("axyc".into(), Some(at("b"))));
    }
}

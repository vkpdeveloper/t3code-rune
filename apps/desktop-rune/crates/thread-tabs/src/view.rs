//! The row of tabs along the top of the window. The one on screen opens into the page below it, and
//! a split view is one tab with two halves.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use rune::{
    Anim, Cx, Drag, DragAutoScroll, El, Path, Phase, ScrollPos, Shape, Spring, SpringPair,
    Transition, Tx, col, el, row, text,
};
use t3_core::{App, Route, Slot, Split, ThreadRef, motion};
use t3_prefs::{client, keys, t};
use t3_store::Store;
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, Menu, MenuItem, Placement, font, icon};

use crate::panes::{self, Landing};
use crate::tree::Rect;
use crate::{
    ThreadTabs, can_undo, close_by_hand, drop_on, focus_pane, is_on, new_tab, project_of, separate,
    show, split, split_with_new, swap, tabs, toggle_pinned, toggle_split, undo_close, update,
};

pub const STRIP: &str = "thread-tab-strip";
pub const MENU: &str = "thread-tab-menu";
/// The tabs there is no room for.
const REST: &str = "thread-tab-rest";
/// What the tabs and the button after them share.
const ROOM: &str = "thread-tab-room";
/// The tabs' middle is level with the button that hides the sidebar and, except on Windows, with the
/// window's own buttons.
const TOP: f32 = 9.0;
const TAB: f32 = 34.0;
pub const HEIGHT: f32 = TOP + TAB;
/// From the edge of a tab to its fill.
const INSET: f32 = 3.0;
const FILL: f32 = TAB - 2.0 * INSET;
/// How far the active tab's foot reaches past it on each side, into the page.
const FOOT: f32 = 8.0;
const ROUND: f32 = 10.0;
const PLUS: f32 = 32.0;
/// The offer to take a close back, with the space before it.
const UNDO: f32 = 76.0;
/// Tabs share the room between these widths, and scroll when there are too many.
const NARROW: f32 = 52.0;
const WIDE: f32 = 208.0;
/// With readable tabs on, none gets narrower than this. The rest go into a menu, whose button
/// takes `MORE`.
const READABLE: f32 = 172.0;
const MORE: f32 = 50.0;
/// The tab on screen stays wide enough to read.
const ACTIVE: f32 = 128.0;
const ACTIVE_HALF: f32 = 118.0;
/// Room for a short title beside the pin.
const PINNED: f32 = 118.0;
/// Half of a split view, as a share of a whole tab.
const HALF: f32 = 0.72;
/// Narrower tabs have no room for a way to close them.
const CLOSES: f32 = 84.0;
/// Narrower tabs would show a letter of their title at most, so they show only the icon.
const TITLED: f32 = 72.0;
/// Shorter travel is a click with an unsteady hand.
pub(crate) const DRAG_START: f32 = 6.0;
/// A bot's pet has more to show than a project's icon.
const PET: f32 = 22.0;

#[derive(Default)]
pub struct Strip {
    /// The width tabs keep while they are closed one after another with the pointer, so the next
    /// one's button comes to lie under it.
    held: Option<f32>,
    dragging: Option<Dragging>,
    /// The half of the page a thread from the sidebar is held over, true for the right one.
    pub(super) beside: Option<bool>,
    /// Where the halves are, or would be. None while the page has no room for two.
    halves: Cell<Option<split::Halves>>,
    /// With panes on: where they are in the window, where the thread in hand would go, the same once
    /// it was let go, and the pane that is moved by its title with the pointer.
    pub(super) stage: Cell<Option<Rect>>,
    pub(super) landing: Option<Landing>,
    landed: Option<Landing>,
    pub(super) moving: Option<(ThreadRef, [f32; 2])>,
    scrolled: f32,
    /// The tabs in the menu at the end of the row.
    pub folded: RefCell<Vec<ThreadRef>>,
    pub menu: Option<ThreadRef>,
}

impl Strip {
    /// Lets the tabs take the room there is again.
    pub fn release(&mut self) -> bool {
        self.held.take().is_some()
    }

    /// The half of the page a tab or a thread is held over, true for the right one.
    pub fn over(&self) -> Option<bool> {
        self.dragging.as_ref().map_or(self.beside, |held| held.over)
    }

    fn half_at(&self, at: [f32; 2]) -> Option<bool> {
        self.halves.get()?.at(at)
    }

    /// The same for a thread from the sidebar, which is only on its way until it reaches the page.
    fn half_from_list(&self, at: [f32; 2]) -> Option<bool> {
        self.half_at(at).filter(|_| self.halves.get().is_some_and(|halves| halves.spans(at[0])))
    }
}

/// What a tab's width depends on beside the room.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    pinned: bool,
    half: bool,
    /// On screen, in either half.
    shown: bool,
}

impl Place {
    fn of(app: &App, thread: &ThreadRef, here: Option<&ThreadRef>) -> Self {
        let partner = tabs(app).partner(thread).map(|(partner, _)| partner);
        Self {
            pinned: tabs(app).is_pinned(thread),
            half: partner.is_some(),
            shown: here.is_some_and(|here| {
                here == thread || partner == Some(here) || tabs(app).together(thread).contains(here)
            }),
        }
    }

    /// Where a whole tab gets `share`.
    fn width(self, share: f32) -> f32 {
        if self.pinned {
            return PINNED;
        }
        // The tab strip is the only place the two titles appear. Give both the room when it fits.
        if self.shown {
            share.max(if self.half { ACTIVE_HALF } else { ACTIVE })
        } else if self.half {
            (share * HALF).round()
        } else {
            share
        }
    }
}

/// The widest a whole tab can be for all to fit.
fn fit(room: f32, places: &[Place]) -> f32 {
    let fits = |share: f32| places.iter().map(|place| place.width(share)).sum::<f32>() <= room;
    let mut share = WIDE;
    while share > NARROW && !fits(share) {
        share -= 1.0;
    }
    share
}

/// Which tabs stay in the row when each keeps a width that can be read. `rank` lists all of them,
/// the one to keep first at the start. Halves of a split view stay together. All of them when they
/// fit.
fn readable(room: f32, places: &[Place], rank: impl Iterator<Item = usize>) -> Vec<bool> {
    let width = |at: usize| places[at].width(READABLE);
    if (0..places.len()).map(width).sum::<f32>() <= room {
        return vec![true; places.len()];
    }
    let mut stays = vec![false; places.len()];
    let mut left = room - MORE;
    for at in rank {
        if stays[at] {
            continue;
        }
        // The left half counts the halves before it to tell which one it is.
        let halves = places[..at].iter().rev().take_while(|place| place.half).count();
        let unit = match (places[at].half, halves % 2) {
            (false, _) => at..at + 1,
            (true, 0) => at..at + 2,
            (true, _) => at - 1..at + 1,
        };
        left -= unit.clone().map(width).sum::<f32>();
        // The one on screen always has its tab.
        if left < 0.0 && !places[at].shown {
            break;
        }
        stays[unit].fill(true);
    }
    stays
}

/// Where a tab dragged this far lands. It passes a neighbour at the middle of that one, and stays
/// among the pinned tabs or the others. Tabs without a width are in the menu, so they are only
/// passed together with one in the row.
fn destination(from: usize, dx: f32, widths: &[f32], among: Range<usize>) -> usize {
    let (mut to, mut at) = (from, from);
    let mut remaining = dx.abs();
    let direction = if dx < 0.0 { -1 } else { 1 };
    while let Some(next) = at.checked_add_signed(direction).filter(|at| among.contains(at)) {
        at = next;
        if widths[next] == 0.0 {
            continue;
        }
        if remaining < widths[next] / 2.0 {
            break;
        }
        remaining -= widths[next];
        to = next;
    }
    to
}

struct Dragging {
    from: usize,
    to: usize,
    dx: f32,
    /// Where the strip was scrolled to when the drag began.
    scroll: f32,
    over: Option<bool>,
    pointer: [f32; 2],
}

fn card_key(thread: &ThreadRef) -> String {
    format!("thread-tab-{}-{}", thread.environment, thread.thread)
}

/// Ends as the trigger of the card that opens over it.
pub fn tab_key(thread: &ThreadRef) -> String {
    format!("{}-trigger", card_key(thread))
}

pub fn visible(app: &App) -> bool {
    is_on(app)
        && !matches!(app.route, Route::Page("welcome" | "pair"))
        && app.get::<Store>().projects().next().is_some()
}

fn bot(app: &App) -> bool {
    matches!(&app.route, Route::Thread(thread) if t3_bots::is_bot_thread(app, thread))
}

/// Whether the bar has the tools of the thread on screen.
pub fn has_tools(app: &App) -> bool {
    visible(app) && !app.is_elsewhere()
}

/// A bot's work has a bar with the bot in it. All other threads use the strip as their header.
pub fn header(app: &App, cx: &mut Cx<App>) -> Option<El> {
    if visible(app) && !bot(app) { None } else { app.slot(&Slot::Header, cx) }
}

pub fn strip(app: &App, cx: &mut Cx<App>) -> Option<El> {
    t3_bots::hold_still(app, cx.is_reduced_motion());
    let strip = &app.get::<ThreadTabs>().strip;
    if !visible(app) {
        strip.halves.set(None);
        strip.stage.set(None);
        return None;
    }
    let open = &tabs(app).open;
    // The feet of the outer tabs are inside the list, or it would cut them off.
    let room = cx.layout_size(ROOM).map_or(f32::INFINITY, |[width, _]| width - PLUS - 2.0 * FOOT);
    let shown = t3_composer::current(app);
    let places: Vec<Place> =
        open.iter().map(|thread| Place::of(app, thread, shown.as_ref())).collect();
    // Threads that share a tab have one between them.
    let own: Vec<usize> = (0..open.len()).filter(|at| !tabs(app).is_behind(&open[*at])).collect();
    let mut stays = vec![false; open.len()];
    if client::settings(app).readable_tabs_enabled {
        let alone: Vec<Place> = own.iter().map(|at| places[*at]).collect();
        let rank = rank(app, &places).filter_map(|at| own.iter().position(|own| *own == at));
        for (at, in_row) in own.iter().zip(readable(room, &alone, rank)) {
            stays[*at] = in_row;
        }
    } else {
        own.iter().for_each(|at| stays[*at] = true);
    }
    let in_row: Vec<Place> =
        places.iter().zip(&stays).filter(|(_, stays)| **stays).map(|(place, _)| *place).collect();
    let is_folded = in_row.len() < own.len();
    let undo = can_undo(app);
    let taken = if is_folded { MORE } else { 0.0 } + if undo { UNDO } else { 0.0 };
    let share = strip.held.unwrap_or_else(|| fit(room - taken, &in_row));
    let folded = own.iter().filter(|at| !stays[**at]).map(|at| open[*at].clone());
    *strip.folded.borrow_mut() = folded.collect();
    let widths: Rc<[f32]> = open
        .iter()
        .zip(&places)
        .zip(&stays)
        .map(|((thread, place), stays)| {
            if !stays {
                return 0.0;
            }
            let least = if t3_header::is_renaming(app, thread) { WIDE } else { 0.0 };
            place.width(share).max(least)
        })
        .collect();
    let halves = shown.as_ref().filter(|_| !tabs(app).in_panes);
    strip.halves.set(halves.and_then(|_| split::Halves::of(app, cx)));
    let all = open.iter().enumerate().filter(|(index, _)| stays[*index]).map(|(index, thread)| {
        if let Some(field) = t3_header::tab_rename(app, thread) {
            let line = row().key(tab_key(thread)).size(widths[index], TAB).px(6.0).items_center();
            let first = tabs(app).partner(thread).is_none_or(|(_, is_right)| is_right);
            let ground = ground(app, index, first, &places, &widths);
            return line.shrink_by(0.0).children(ground).child(field);
        }
        let tab = tab(app, thread, index, &places, &widths, share);
        draggable(app, tab, thread, index, &widths)
    });
    let follow = |app: &mut App, scroll: ScrollPos, tx: &mut Tx| {
        app.get_mut::<ThreadTabs>().strip.scrolled = scroll.offset[0];
        tx.live_only();
    };
    let release = |app: &mut App, over: bool, tx: &mut Tx| {
        // The pointer may be on its way to Undo, which has to wait where it is.
        if !over && !can_undo(app) && app.get_mut::<ThreadTabs>().strip.release() {
            tx.animated();
        }
    };
    let list = row()
        .key(STRIP)
        .shrink()
        .min_w(0.0)
        .h(TAB)
        .scroll_x()
        .scroll_x_wheel(true)
        .scroll_edge_fade(20.0)
        .scroll_drag_auto_scroll(DragAutoScroll::new(48.0, 900.0).on_pointer_drag(true))
        .on_scroll_offset_state(follow)
        .on_hover_change(release)
        .role("tablist")
        .label(t(app, "Open threads", &[]))
        .child(row().px(FOOT).h_full().items_center().children(all));
    let add = Button::icon(Icon::Plus, t(app, "New tab", &[]))
        .key("thread-tab-new")
        .size(ButtonSize::Compact)
        .on_press(new_tab);
    let add = with_keys(app, add, "tabs.new").build(app);
    let room = row()
        .key(ROOM)
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .items_center()
        .child(list)
        .children(is_folded.then(|| rest(app)))
        .child(add.no_window_drag().shrink_by(0.0))
        .children(undo.then(|| offer(app)));
    let available = cx.layout_size("thread-tab-line").map_or(cx.window_width(), |[w, _]| w);
    let threads = shown.as_ref().filter(|_| has_tools(app));
    let tools = threads.and_then(|thread| t3_header::tab_tools(app, cx, thread, available));
    // Always here, so that the panel is closed where it was opened.
    let panel = threads.map(|thread| {
        let button = Button::icon(Icon::PanelRight, t(app, "Toggle right panel", &[]))
            .key("rightPanel.toggle")
            .kind(ButtonKind::GhostMuted)
            .size(ButtonSize::Compact)
            .pressed(t3_right_panel::is_toggled(app, thread))
            .on_press(|app, tx| {
                app.run_command("rightPanel.toggle", tx);
            });
        with_keys(app, button, "rightPanel.toggle").build(app).no_window_drag().shrink_by(0.0)
    });
    let halves = threads.map(|_| {
        let is_split = Split::thread(app).is_some() && !tabs(app).in_panes;
        let label = if is_split { "Close split view" } else { "Split view" };
        let button = Button::icon(Icon::Columns2, t(app, label, &[]))
            .key("thread-tab-split")
            .size(ButtonSize::Compact)
            .pressed(is_split)
            .on_press(toggle_split);
        with_keys(app, button, "tabs.split").build(app).no_window_drag().shrink_by(0.0)
    });
    // They appear where they stay. The row grows to the left as a thread's tools come, and moving
    // there it would carry them in from the window's edge.
    let still = |button: El| button.frame_motion(Anim::INSTANT);
    let ends = row().gap(2.0).items_center().shrink_by(0.0);
    let all = t3_overview::button(app).into_iter().chain(tools).chain(panel).chain(halves);
    let mut ends = still(ends).children(all.map(still));
    if cfg!(windows) {
        // Level with the window's own buttons beside them, which are in the middle of the strip.
        ends = ends.pb(TOP);
    }
    let line = row()
        .key("thread-tab-line")
        .w_full()
        .h(TAB)
        .gap(2.0)
        .items_center()
        .child(room)
        .child(ends);
    menu(app);
    carried(app);
    let bar = row().w_full().h(HEIGHT).pt(TOP).items_start().child(line);
    // The first tab's foot meets the page after its rounded corner.
    Some(t3_sidebar_chrome::fit_bar(app, cx, "thread-tabs", [10.0, 12.0], bar))
}

/// Takes the last close back, right where the tab was closed.
fn offer(app: &App) -> El {
    let button = Button::new(t(app, "Undo", &[]))
        .key("thread-tab-undo")
        .size(ButtonSize::Compact)
        .kind(ButtonKind::GhostMuted)
        .lead(Icon::Undo2)
        .on_press(undo_close);
    let enter = Transition::opacity().combined(Transition::offset(6.0, 0.0));
    let arrives = Transition::asymmetric(enter, Transition::opacity()).springs(motion::OVERLAY);
    let button = with_keys(app, button, "tabs.reopen").build(app).transition(arrives);
    button.no_window_drag().shrink_by(0.0).frame_motion(motion::CONTROL)
}

fn with_keys(app: &App, button: Button, command: &str) -> Button {
    match keys::label(app, command) {
        Some(keys) => button.shortcut(keys),
        None => button,
    }
}

pub fn title(app: &App, thread: &ThreadRef) -> String {
    if let Some(bot) = t3_bots::tab::of(app, thread) {
        return bot.name.clone();
    }
    let known = app.get::<Store>().thread(thread).map(|it| it.title.clone());
    let written = || t3_composer::first_line(app, thread);
    let title = known.unwrap_or_else(written);
    if !title.is_empty() {
        return title;
    }
    let is_new = t3_composer::is_unsent(app, thread);
    t(app, if is_new { "New thread" } else { "Thread" }, &[])
}

/// The icon of a thread's project, or a bot's pet.
pub fn lead(app: &App, thread: &ThreadRef) -> El {
    if let Some(bot) = t3_bots::tab::of(app, thread) {
        return bot.pet(app, PET);
    }
    let store = app.get::<Store>();
    let project = project_of(app, thread).and_then(|id| store.project(&thread.environment, &id));
    match project {
        Some(project) => t3_images::project(app, &thread.environment, project, 16.0),
        None => icon(Icon::MessageSquare, 16.0).color(app.colors.text_muted),
    }
}

/// All tabs, the one to keep in the row first: what the person has in hand, pinned tabs, threads
/// that need them, then the ones they were in last.
fn rank(app: &App, places: &[Place]) -> impl Iterator<Item = usize> {
    let ThreadTabs { tabs, recent, strip, .. } = app.get::<ThreadTabs>();
    let held = strip.dragging.as_ref().map(|held| held.from);
    let store = app.get::<Store>();
    let mut rank: Vec<usize> = (0..places.len()).collect();
    rank.sort_by_cached_key(|&at| {
        let thread = &tabs.open[at];
        let in_hand = places[at].shown || held == Some(at) || t3_header::is_renaming(app, thread);
        let waits = store.status(thread).needs_user();
        let last = recent.iter().position(|tab| tab == thread).unwrap_or(usize::MAX);
        (!in_hand, !places[at].pinned, !waits, last)
    });
    rank.into_iter()
}

/// The tabs there is no room for, behind a button that says how many. It takes the colour of the
/// most pressing one.
fn rest(app: &App) -> El {
    let folded = app.get::<ThreadTabs>().strip.folded.borrow();
    let c = &app.colors;
    let waits = folded.iter().any(|thread| app.get::<Store>().status(thread).needs_user());
    let count = folded.len();
    let label = t3_prefs::t!(app, "Show {count} more", count = count as i64);
    let words = text(format!("+{count}")).font(font::SMALL_MEDIUM);
    let words = words.color(if waits { c.attention } else { c.text_muted });
    let button = Button::icon(Icon::ChevronDown, label)
        .key("thread-tab-rest-button")
        .size(ButtonSize::Compact)
        .lead_el(words)
        .build(app);
    let threads = folded.clone();
    let list = t3_ui::menu(app, REST, button.w(MORE - 4.0), |menu| {
        menu.placement(Placement::BottomEnd).items(threads.into_iter().map(|thread| {
            let news = t3_sidebar_row::news(app, &thread).map(|(_, words)| words);
            let item = MenuItem::new(title(app, &thread))
                .key(tab_key(&thread))
                .lead(lead(app, &thread))
                .on_select(move |app, tx| show(app, tx, &thread));
            match news {
                Some(news) => item.detail(news),
                None => item,
            }
        }))
    });
    list.no_window_drag().shrink_by(0.0)
}

/// The active tab: round at the top, and spreading at the foot where it meets the page.
fn opening(app: &App, width: f32) -> El {
    let ink = app.colors.canvas;
    // What turns a cubic curve into a quarter of a circle.
    const BEND: f32 = 0.5523;
    let draw = move |[w, h]: [f32; 2], _| {
        let (foot, round) = (FOOT * BEND, ROUND * BEND);
        let (left, right) = (FOOT, w - FOOT);
        let outline = Path::new()
            .move_to([0.0, h])
            .cubic_to([foot, h], [left, h - FOOT + foot], [left, h - FOOT])
            .line_to([left, ROUND])
            .cubic_to([left, ROUND - round], [left + ROUND - round, 0.0], [left + ROUND, 0.0])
            .line_to([right - ROUND, 0.0])
            .cubic_to([right - ROUND + round, 0.0], [right, ROUND - round], [right, ROUND])
            .line_to([right, h - FOOT])
            .cubic_to([right, h - FOOT + foot], [w - foot, h], [w, h])
            .close();
        Shape::new().fill_path(&outline, ink)
    };
    let shape = el().key("opening").absolute(-FOOT, 0.0).size(width + 2.0 * FOOT, TAB);
    shape.shape_with(draw).a11y_hidden()
}

/// What is under a tab that is on screen or half of a split view. The left half draws it for both.
/// A tab on its way somewhere else has its own.
fn ground(app: &App, index: usize, first: bool, places: &[Place], widths: &[f32]) -> Option<El> {
    let place = places[index];
    let unit = if place.half { index..(index + 2).min(widths.len()) } else { index..index + 1 };
    let held = app.get::<ThreadTabs>().strip.dragging.as_ref().map(|held| held.from);
    if !first || held.is_some_and(|held| unit.contains(&held)) {
        return None;
    }
    let width = widths[unit].iter().sum();
    if place.shown {
        return Some(opening(app, width));
    }
    place.half.then(|| fill(0.0, width).key("pair").fill(app.colors.hover()))
}

fn fill(x: f32, width: f32) -> El {
    el().absolute(x + INSET, INSET).size(width - 2.0 * INSET, FILL).radius(7.0).a11y_hidden()
}

fn tab(
    app: &App,
    thread: &ThreadRef,
    index: usize,
    places: &[Place],
    widths: &[f32],
    share: f32,
) -> El {
    let (place, width) = (places[index], widths[index]);
    let c = &app.colors;
    // In a split view, the half the page's own thread is in.
    let focused = t3_composer::current(app).as_ref() == Some(thread);
    let title = title(app, thread);
    let partner = tabs(app).partner(thread);
    let (first, last) = match partner {
        Some((_, is_right)) => (is_right, !is_right),
        None => (true, true),
    };
    let on = |run: fn(&mut App, &mut Tx, &ThreadRef)| {
        let target = thread.clone();
        move |app: &mut App, tx: &mut Tx| run(app, tx, &target)
    };
    let target = thread.clone();
    let close_here = move |app: &mut App, tx: &mut Tx| {
        app.get_mut::<ThreadTabs>().strip.held = Some(share);
        let all = tabs(app).together(&target);
        close_by_hand(app, tx, &all);
    };

    let keyboard = focused && !t3_right_panel::has_focus(app);
    let chip_color = if keyboard { c.accent_soft() } else { c.row_highlight };
    let chip = (place.half && focused).then(|| fill(0.0, width).key("chip").fill(chip_color));
    let hover =
        (!focused).then(|| fill(0.0, width).key("hover").fill(c.hover()).group_opacity(0.0, 1.0));
    let open = &tabs(app).open;
    let next = (index + 1..places.len()).find(|at| !tabs(app).is_behind(&open[*at]));
    let next_shown = next.is_some_and(|next| places[next].shown);
    let line = (!place.shown && !next_shown && (last || !place.half)).then(|| {
        let line = el().key("line").absolute(width - 0.5, 9.0).size(1.0, 16.0);
        line.fill(c.text.alpha(0.16)).group_opacity(1.0, 0.0).a11y_hidden()
    });

    // A pet says more than which half it is in.
    let is_bot = t3_bots::tab::of(app, thread).is_some();
    let lead = match place.half && !is_bot {
        true => t3_sidebar_row::split_mark(app, last),
        false => panes::map(app, thread).unwrap_or_else(|| lead(app, thread)),
    };
    // A tab with several threads says what the one that needs the person says.
    let all = tabs(app).together(thread);
    let waits = all.iter().find(|it| app.get::<Store>().status(it).needs_user());
    let signed = waits.unwrap_or(thread);
    let small = place.pinned || width < CLOSES;
    let lead = match news(app, signed).filter(|_| small) {
        Some((color, _)) => {
            let ground = match (place.half && focused, place.shown) {
                (true, _) => chip_color,
                (_, true) => c.canvas,
                _ => c.frame(),
            };
            let dot = el().key("news").size(11.0, 11.0).radius(5.5).fill(color);
            // A pet stands on its feet, so the dot is by its head.
            let (size, dot) = match is_bot {
                true => (PET, dot.absolute(PET - 8.0, -1.0)),
                false => (16.0, dot.absolute(8.0, 8.0)),
            };
            el().size(size, size).child(lead).child(dot.border(2.0, ground))
        }
        None => lead,
    };
    let end = (!small).then(|| {
        let mark = mark(app, signed);
        let rest = if keyboard && mark.is_none() { 1.0 } else { 0.0 };
        let button = row()
            .key(format!("{}-close", card_key(thread)))
            .absolute(-1.0, -1.0)
            .size(18.0, 18.0)
            .center()
            .radius(5.0)
            .group_opacity(rest, 1.0)
            .hover_fill(c.text.alpha(0.12))
            .role("button")
            .label(t3_prefs::t!(app, "Close {title}", title = title.clone()))
            .child(icon(Icon::X, 12.0).color(c.text_muted))
            .on_press(close_here.clone());
        // The sign for news gives way to the button under the pointer.
        let mark = mark.map(|mark| mark.group_opacity(1.0, 0.0));
        el().key("end").size(16.0, 16.0).shrink_by(0.0).children(mark).child(button)
    });
    // Halves are pinned together, so one pin at their end is enough.
    let pin = (place.pinned && last).then(|| {
        let pin = icon(Icon::Pin, 12.0).color(c.text_faint).role("img");
        pin.key("pin").label(t(app, "Pinned", &[])).shrink_by(0.0)
    });
    let style = if focused { font::SMALL_MEDIUM } else { font::SMALL };
    let titled = width >= TITLED;
    let words = titled.then(|| text(title.clone())).map(|words| {
        words
            .key("title")
            .font(style)
            .color(if focused { c.text } else { c.text_muted })
            .truncate_fade()
            .grow(1.0)
            .w(0.0)
    });
    let tab = row()
        .size(width, TAB)
        .shrink_by(0.0)
        .px(INSET + if place.half { 6.0 } else { 8.0 })
        .gap(if place.half { 6.0 } else { 8.0 })
        .items_center()
        .radius(8.0)
        .hover_group()
        .role("tab")
        .a11y_selected(focused)
        .label(title)
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, -INSET, c.focus)
        .no_window_drag()
        .click_slop(DRAG_START)
        .on_press(on(if focused && !keyboard { focus_pane } else { press }))
        .on_middle_press(close_here)
        .on_secondary_press(on_secondary(thread))
        .children(ground(app, index, first, places, widths))
        .children(chip)
        .children(hover)
        .children(line)
        .child(el().key("lead").shrink_by(0.0).child(lead))
        .children(words)
        .children(end)
        .children(pin);
    let tab = if titled { tab } else { tab.justify_center() };
    let dragging = app.get::<ThreadTabs>().strip.dragging.is_some();
    if dragging || t3_ui::is_open(app, MENU) {
        return tab.key(tab_key(thread));
    }
    let details = || details(app, thread);
    t3_ui::hover_card(app, &card_key(thread), tab, Placement::BottomStart, details)
}

/// Marks the half of the page a thread dragged from the sidebar is over. False where it is over none.
pub fn hold_thread(app: &mut App, held: Option<(&ThreadRef, [f32; 2])>) -> bool {
    let at = held.map(|(_, at)| at);
    if tabs(app).in_panes {
        let landing = held.and_then(|(it, at)| panes::landing(app, it, panes::Grip::Sidebar, at));
        let was = app.get::<ThreadTabs>().strip.landing.is_some();
        // While the page makes room its message boxes are not where they were, so they wait.
        let wanted = (!was || landing.is_none()) && t3_composer::hold_thread(app, at);
        if !wanted {
            t3_composer::hold_thread(app, None);
        }
        let landing = landing.filter(|_| !wanted);
        let is_over = wanted || landing.is_some();
        let strip = &mut app.get_mut::<ThreadTabs>().strip;
        let before = std::mem::replace(&mut strip.landing, landing);
        strip.landed = before.filter(|_| held.is_none());
        return is_over;
    }
    if t3_composer::hold_thread(app, at) {
        app.get_mut::<ThreadTabs>().strip.beside = None;
        return true;
    }
    let strip = &mut app.get_mut::<ThreadTabs>().strip;
    strip.beside = at.and_then(|at| strip.half_from_list(at));
    strip.beside.is_some()
}

pub fn drop_thread(app: &mut App, tx: &mut Tx, thread: &ThreadRef, at: [f32; 2]) {
    if let Some(landing) = app.get_mut::<ThreadTabs>().strip.landed.take() {
        return panes::land_on(app, tx, landing);
    }
    if t3_composer::drop_thread(app, tx, thread, at) {
        return;
    }
    if let Some(right) = app.get::<ThreadTabs>().strip.half_from_list(at) {
        drop_on(app, tx, thread, right);
    }
}

/// The tab under the pointer while it is away from the others.
fn carried(app: &App) {
    let strip = &app.get::<ThreadTabs>().strip;
    if let Some((thread, pointer)) = &strip.moving {
        let tab = panes::carried(app, thread, *pointer, WIDE);
        return app.popups(|layer| layer.push(tab));
    }
    let Some(held) = &strip.dragging else { return };
    let is_over = held.over.is_some() || strip.landing.is_some();
    let Some(thread) = tabs(app).open.get(held.from).filter(|_| is_over) else {
        return;
    };
    let c = &app.colors;
    let [x, y] = held.pointer;
    let words = text(title(app, thread)).font(font::SMALL_MEDIUM).color(c.text);
    let tab = row()
        .key("thread-tab-carried")
        .absolute(x - WIDE / 3.0, y - TAB / 2.0)
        .size(WIDE, TAB)
        .offset_motion(Anim::INSTANT)
        .frame_motion(Anim::INSTANT)
        .px(11.0)
        .gap(8.0)
        .items_center()
        .child(lead(app, thread))
        .child(words.truncate_fade().grow(1.0).w(0.0));
    let tab = t3_ui::surface(app, tab, 9.0).a11y_hidden();
    app.popups(|layer| layer.push(tab));
}

fn on_secondary(thread: &ThreadRef) -> impl Fn(&mut App, rune::PointerPress, &mut Tx) + 'static {
    let thread = thread.clone();
    move |app, _, tx| toggle_menu(app, tx, &thread)
}

/// Goes to a tab. The one gone to already opens its menu, and Alt puts one beside it.
fn press(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    t3_ui::close_hover_card(app);
    let here = t3_composer::current(app);
    if here.as_ref() == Some(thread) {
        toggle_menu(app, tx, thread);
    } else if Split::thread(app) == Some(thread) {
        focus_pane(app, tx, thread);
    } else if tx.mods().alt {
        split(app, tx, thread, true);
    } else {
        show(app, tx, thread);
    }
}

/// The sign at the end of a tab, 16 high. None when there is nothing new.
pub fn mark(app: &App, thread: &ThreadRef) -> Option<El> {
    use t3_bots::tab::Sign;

    let Some(bot) = t3_bots::tab::of(app, thread) else { return t3_sidebar_row::mark(app, thread) };
    match bot.sign(app)? {
        Sign::Thread => t3_sidebar_row::mark(app, thread),
        // Two digits are wider than a sign, and grow towards the name.
        Sign::News { count, .. } if count > 0 => {
            let badge = t3_bots::unread_badge(app, count);
            Some(row().key("count").pin(None, Some(0.0), Some(0.0), None).child(badge))
        }
        Sign::News { color, words, .. } => {
            let sign = row().size(16.0, 16.0).center().child(t3_ui::status_dot(color, 8.0));
            Some(sign.role("img").label(words.clone()).help(words))
        }
    }
}

/// The colour and words of [`mark`].
fn news(app: &App, thread: &ThreadRef) -> Option<(rune::Color, String)> {
    use t3_bots::tab::Sign;

    match t3_bots::tab::of(app, thread).map(|bot| bot.sign(app)) {
        Some(None) => None,
        Some(Some(Sign::News { color, words, .. })) => Some((color, words)),
        Some(Some(Sign::Thread)) | None => t3_sidebar_row::news(app, thread),
    }
}

/// What the pointer finds out by resting on a tab, which may be too small to say it.
fn details(app: &App, thread: &ThreadRef) -> El {
    if let Some(bot) = t3_bots::tab::of(app, thread) {
        return bot.card(app);
    }
    let c = &app.colors;
    let store = app.get::<Store>();
    let project = project_of(app, thread).and_then(|id| store.project(&thread.environment, &id));
    let branch = store.thread(thread).and_then(|thread| thread.branch.as_deref());
    let place: Vec<&str> =
        project.map(|project| &*project.title).into_iter().chain(branch).collect();
    let place = (!place.is_empty())
        .then(|| text(place.join(" / ")).font(font::SMALL).color(c.text_muted).truncate().shrink());
    let news = news(app, thread).map(|(color, words)| {
        let dot = el().size(7.0, 7.0).radius(3.5).fill(color);
        let words = text(words).font(font::SMALL).color(c.text_prose).nowrap();
        row().pt(6.0).gap(7.0).items_center().child(dot).child(words)
    });
    let title = text(title(app, thread)).font(font::SMALL_MEDIUM).color(c.text).wrap();
    col().w(226.0).gap(2.0).child(title).children(place).children(news)
}

/// Opens a thread's menu beside an element, or closes it.
fn toggle_menu(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    t3_ui::close_hover_card(app);
    let menu = Some(thread.clone());
    if t3_ui::is_open(app, MENU) && app.get::<ThreadTabs>().strip.menu == menu {
        return t3_ui::close(app, tx, MENU);
    }
    app.get_mut::<ThreadTabs>().strip.menu = menu;
    t3_ui::open_search_menu(app, tx, MENU);
}

fn menu(app: &App) {
    let Some(thread) = &app.get::<ThreadTabs>().strip.menu else { return };
    let words = t(app, "Search actions", &[]);
    t3_ui::search_menu(app, MENU, &tab_key(thread), words, Placement::BottomStart, |menu| {
        tab_menu(app, thread, menu)
    });
}

fn tab_menu(app: &App, thread: &ThreadRef, menu: Menu) -> Menu {
    let say = |label: &str| t(app, label, &[]);
    let on = |run: fn(&mut App, &mut Tx, &ThreadRef)| {
        let target = thread.clone();
        move |app: &mut App, tx: &mut Tx| run(app, tx, &target)
    };
    let is_shown = t3_composer::current(app).as_ref() == Some(thread);
    // The keys are for the tab they would act on.
    let keyed = |item: MenuItem, command: &str| match keys::label(app, command) {
        Some(keys) if is_shown => item.shortcut(keys),
        _ => item,
    };
    let partner = tabs(app).partner(thread);
    let pin = if tabs(app).is_pinned(thread) {
        MenuItem::new(say("Unpin tab")).icon(Icon::PinOff)
    } else {
        MenuItem::new(say("Pin tab")).icon(Icon::Pin)
    };
    let all = tabs(app).together(thread);
    let halves = match partner {
        None if all.len() > 1 => MenuItem::new(say("Separate into tabs")).on_select(on(separate)),
        Some(_) => MenuItem::new(say("Separate into two tabs")).on_select(on(separate)),
        None if is_shown => {
            MenuItem::new(say("Split with a new tab")).on_select(on(split_with_new))
        }
        None => MenuItem::new(say("Open in split view"))
            .on_select(on(|app, tx, thread| split(app, tx, thread, true))),
    };
    let trade = partner.map(|(_, is_right)| {
        let item = MenuItem::new(say("Swap sides")).icon(Icon::ArrowRightLeft).on_select(on(swap));
        keyed(item, if is_right { "tabs.moveRight" } else { "tabs.moveLeft" })
    });
    let open = &tabs(app).open;
    let at = tabs(app).index(thread).unwrap_or_default();
    // As in a browser, closing many leaves the pinned ones.
    let several = |label: &str, closing: &mut dyn Iterator<Item = &ThreadRef>| {
        let closing: Vec<_> = closing.filter(|tab| !tabs(app).is_pinned(tab)).cloned().collect();
        (!closing.is_empty()).then(|| {
            let item = MenuItem::new(say(label)).icon(Icon::X);
            item.on_select(move |app, tx| close_by_hand(app, tx, &closing))
        })
    };
    let close_this = MenuItem::new(say("Close tab")).icon(Icon::X);
    let close_this = close_this.on_select(on(|app, tx, thread| {
        let all = tabs(app).together(thread);
        close_by_hand(app, tx, &all);
    }));
    let menu = menu
        .label(say("Tab"))
        .item(keyed(pin.on_select(on(toggle_pinned)), "tabs.pin"))
        .item(match all.len() {
            1 => keyed(halves.icon(Icon::Columns2), "tabs.split"),
            _ => halves.icon(Icon::Columns2),
        })
        .maybe(trade)
        .item(keyed(close_this, "tabs.close"))
        .maybe(several("Close others", &mut open.iter().filter(|tab| !all.contains(tab))))
        .maybe(several(
            "Close to the right",
            &mut open.iter().skip(at + 1).filter(|tab| !all.contains(tab)),
        ));
    if t3_bots::is_bot_thread(app, thread) {
        return menu;
    }
    t3_header::tab_actions(app, menu, thread)
}

fn draggable(app: &App, tab: El, thread: &ThreadRef, index: usize, widths: &Rc<[f32]>) -> El {
    let pinned = tabs(app).pinned.len();
    let among = if index < pinned { 0..pinned } else { pinned..widths.len() };
    let strip = &app.get::<ThreadTabs>().strip;
    // A closed tab goes at once, or the next one would slide over its fading title.
    let tab = tab
        .frame_motion(motion::CONTROL)
        .transition(Transition::opacity().springs(SpringPair::new(motion::CONTROL, Spring::NONE)));
    let tab = match &strip.dragging {
        // Its place in the row waits while it is over the page, which shows where it would go.
        Some(held) if held.from == index && (held.over.is_some() || strip.landing.is_some()) => {
            tab.opacity(0.5).offset(0.0, 0.0).offset_motion(motion::CONTROL)
        }
        Some(held) if held.from == index => {
            // Solid, as it passes over the others.
            let c = &app.colors;
            let tab = tab.fill(c.raised).border(1.0, c.overlay_border);
            tab.offset(held.dx, 0.0).offset_motion(Anim::INSTANT).paint_order(1)
        }
        Some(held) => {
            let shift = widths[held.from];
            let aside = if held.from < index && index <= held.to {
                -shift
            } else if held.to <= index && index < held.from {
                shift
            } else {
                0.0
            };
            tab.offset(aside, 0.0).offset_motion(motion::CONTROL)
        }
        None => tab.offset(0.0, 0.0).offset_motion(motion::CONTROL),
    };
    let (thread, widths) = (thread.clone(), widths.clone());
    tab.on_drag(move |app: &mut App, pointer: &mut Drag, tx: &mut Tx| {
        let lifted = app.get::<ThreadTabs>().strip.dragging.is_some();
        let landing = (tabs(app).in_panes && lifted && pointer.phase == Phase::Move)
            .then(|| panes::landing(app, &thread, panes::Grip::Tab, pointer.window))
            .flatten();
        let strip = &mut app.get_mut::<ThreadTabs>().strip;
        match pointer.phase {
            Phase::Down => tx.live_only(),
            Phase::Move => {
                let travel = pointer.dx.abs().max(pointer.dy.abs());
                if strip.dragging.is_none() && travel < DRAG_START {
                    return tx.live_only();
                }
                let (scroll, over) = (strip.scrolled, strip.half_at(pointer.window));
                let held = strip.dragging.get_or_insert(Dragging {
                    from: index,
                    to: index,
                    dx: 0.0,
                    scroll,
                    over: None,
                    pointer: pointer.window,
                });
                held.pointer = pointer.window;
                held.dx = pointer.dx + scroll - held.scroll;
                held.to = destination(held.from, held.dx, &widths, among.clone());
                held.over = over;
                if held.over.is_some() || landing.is_some() {
                    held.to = held.from;
                }
                strip.landing = landing;
                tx.animated();
            }
            Phase::Up => {
                let Some(held) = strip.dragging.take() else { return tx.live_only() };
                let landing = strip.landing.take();
                tx.animated();
                if pointer.cancelled() {
                    return;
                }
                if let Some(landing) = landing {
                    return panes::land_on(app, tx, landing);
                }
                if let Some(right) = held.over {
                    return drop_on(app, tx, &thread, right);
                }
                if held.to != held.from {
                    update(app, tx, |tabs| {
                        // Others may have come or gone under the pointer.
                        if let Some(from) = tabs.index(&thread) {
                            tabs.move_to(from, held.to);
                        }
                    });
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAB: Place = Place { pinned: false, half: false, shown: false };

    #[test]
    fn reordering_crosses_each_neighbour_at_its_own_midpoint() {
        let widths = [140.0, 300.0, 140.0];
        assert_eq!(destination(0, 140.0, &widths, 0..3), 0);
        assert_eq!(destination(0, 155.0, &widths, 0..3), 1);
        assert_eq!(destination(2, -380.0, &widths, 0..3), 0);
        assert_eq!(destination(1, -75.0, &widths, 0..3), 0);
        // One in the menu is passed with the next in the row, not before.
        let widths = [140.0, 0.0, 140.0];
        assert_eq!(destination(0, 60.0, &widths, 0..3), 0);
        assert_eq!(destination(0, 80.0, &widths, 0..3), 2);
        let widths = [140.0, 300.0, 140.0];
        // Not past the pinned tabs.
        assert_eq!(destination(2, -380.0, &widths, 1..3), 1);
    }

    #[test]
    fn tabs_that_cannot_be_read_go_into_the_menu() {
        let shown = Place { shown: true, ..TAB };
        let half = Place { half: true, ..TAB };
        // They all fit, so nothing has to go.
        assert_eq!(readable(520.0, &[shown, TAB, TAB], 0..3), [true; 3]);
        // The button takes room from the row, and the first in rank stay.
        let stays = readable(520.0, &[TAB, TAB, shown, TAB], [2, 3, 0, 1].into_iter());
        assert_eq!(stays, [false, false, true, true]);
        // Halves come and go together, whichever of them ranks first.
        let pairs = [shown, half, half, half, half];
        assert_eq!(
            readable(480.0, &pairs, [0, 4, 1, 2, 3].into_iter()),
            [true, false, false, true, true]
        );
        // However little room there is, the one on screen has its tab.
        assert_eq!(readable(90.0, &[TAB, shown], [1, 0].into_iter()), [false, true]);
    }

    #[test]
    fn tabs_shrink_together_while_the_one_on_screen_stays_readable() {
        let shown = Place { shown: true, ..TAB };
        let pinned = Place { pinned: true, ..TAB };
        assert_eq!(fit(1000.0, &[shown, TAB, pinned]), WIDE);
        let crowd = [vec![shown, pinned], vec![TAB; 8]].concat();
        let share = fit(800.0, &crowd);
        let total: f32 = crowd.iter().map(|place| place.width(share)).sum();
        assert!((790.0..=800.0).contains(&total), "{total}");
        assert_eq!((shown.width(share), pinned.width(share)), (ACTIVE, PINNED));
        assert_eq!(fit(200.0, &crowd), NARROW);
    }
}

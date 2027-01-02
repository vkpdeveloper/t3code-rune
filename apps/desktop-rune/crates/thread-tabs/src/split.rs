//! Two threads side by side, named by the paired tabs above them. The page's own thread is in the
//! half its tab stands for, and the other half shows the second conversation the timeline and the
//! composer can hold.

use rune::{Cx, El, Transition, Tx, col, el, row, text};
use t3_core::{App, ChatPane, Route, Split, ThreadRef};
use t3_prefs::{t, ui_state};
use t3_ui::{SplitAxis, SplitHandle, font};

use crate::{ThreadTabs, focus_pane, panes, tabs, take_place, view};

pub const PAGE: &str = "page";
pub const SHARE: &str = "threadTabs.share";
/// What each half needs. Without room for both only the page's own thread shows.
const LEAST: f32 = 340.0;
/// How far below the tabs one has to be dragged to be over the page.
const CLEAR: f32 = 16.0;
/// Around the page, around the halves in it, and between them.
pub(crate) const GAP: f32 = 6.0;
const RADIUS: f32 = 10.0;
pub(crate) const PANE_RADIUS: f32 = 8.0;
/// How many open tabs an empty half offers.
const OFFERED: usize = 4;

/// What the halves have to share of the page.
fn inner(width: f32) -> f32 {
    width - 3.0 * GAP
}

pub fn has_room([_, _, width, _]: &[f32; 4]) -> bool {
    inner(*width) >= 2.0 * LEAST
}

/// The part of the page the halves have, without the panel beside them.
#[derive(Clone, Copy)]
pub struct Halves {
    left: f32,
    top: f32,
    right: f32,
    /// Where one ends and the other begins. The middle until there are two.
    divider: f32,
}

impl Halves {
    pub fn of(app: &App, cx: &Cx<App>) -> Option<Self> {
        let [x, y, width, _] = cx.layout(PAGE).filter(has_room)?;
        let panel = t3_right_panel::drawer_width(app, cx, inner(width) - GAP);
        let width = width - panel.map_or(0.0, |panel| panel + GAP);
        let divider = if Split::thread(app).is_some() {
            let least = if panel.is_some() { t3_right_panel::HALF_WIDTH } else { LEAST };
            1.5 * GAP + left_width(app, inner(width), least)
        } else {
            width / 2.0
        };
        Some(Self { left: x, top: y, right: x + width, divider: x + divider })
    }

    /// The half under a point below the tabs, true for the right one.
    pub fn at(&self, [x, y]: [f32; 2]) -> Option<bool> {
        (y > self.top + CLEAR).then_some(x > self.divider)
    }

    pub fn spans(&self, x: f32) -> bool {
        (self.left..self.right).contains(&x)
    }
}

/// The left half's part of the `room` they share.
fn left_width(app: &App, room: f32, least: f32) -> f32 {
    let share = app.get::<ThreadTabs>().share;
    (room * share).clamp(least, room - least).round()
}

/// The left half's share.
pub fn set_share(app: &mut App, share: f32, save: bool) {
    app.get_mut::<ThreadTabs>().share = share;
    if save {
        ui_state::set(app, SHARE, &share);
    }
}

/// What stands under the tabs: `main`, and beside it the other half of a split view.
pub fn page(app: &App, cx: &mut Cx<App>, main: El) -> El {
    let page = row().key(PAGE).w_full().grow(1.0).min_h(0.0);
    if !view::visible(app) {
        // The tabs come with the first project, and the page moves into a frame of its own.
        let page = at_once(app, page);
        return page.child(col().key("page-main").min_w(0.0).h_full().grow(1.0).child(main));
    }
    let c = &app.colors;
    let left = if t3_sidebar_chrome::is_open(app) { 0.0 } else { GAP };
    let around = |page: El| {
        let frame = at_once(app, row().key("page-frame"));
        frame.w_full().grow(1.0).min_h(0.0).pl(left).pr(GAP).pb(GAP).child(page)
    };
    let page = page.h_full().fill(c.canvas).clip_rounded(RADIUS).radius(RADIUS);
    let page =
        if t3_right_panel::leaves_card(app) { page.child_exit(Transition::none()) } else { page };
    if tabs(app).in_panes {
        return around(panes::page(app, cx, page, main));
    }
    let place = cx.layout(PAGE).filter(has_room);
    app.get::<Split>().collapsed.set(place.is_none());
    let here = t3_composer::current(app);
    let halves = app.get::<ThreadTabs>();
    let over = halves.strip.over();
    let own = pane(app, here.as_ref()).min_w(0.0).h_full();
    let Some([_, _, width, height]) = place else {
        return around(page.child(own.grow(1.0).child(body(main))));
    };
    let room = inner(width);
    let split = here.as_ref().and_then(|here| Some((here, tabs(app).partner(here)?)));
    let split = split.filter(|(_, (other, _))| Split::thread(app) == Some(*other));
    let Some((here, (other, is_right))) = split else {
        let Some(right) = over else {
            return around(page.child(own.grow(1.0).child(body(main))));
        };
        // Keep the editor under the pointer while a sidebar thread crosses the page.
        if halves.strip.beside.is_some() {
            let x = if right { room / 2.0 + 2.0 * GAP } else { GAP };
            let slot = target(app)
                .key("split-target")
                .absolute(x, GAP)
                .size(room / 2.0, height - 2.0 * GAP);
            return around(page.child(own.grow(1.0).child(body(main))).child(slot));
        }
        // The page makes room for the tab held over it.
        let own = card(app, own.w(room / 2.0).shrink_by(0.0), false).child(body(main));
        let slot = target(app).key("split-target").grow(1.0).h_full();
        let (first, second) = if right { (own, slot) } else { (slot, own) };
        return around(page.padding(GAP).gap(GAP).child(first).child(second));
    };

    // The panel is a third card, and both conversations stay in use beside it.
    let drawer = t3_right_panel::drawer(app, cx, room - GAP, GAP);
    let (room, least) = match &drawer {
        Some(drawer) if !drawer.maximized => {
            (room - GAP - drawer.width, t3_right_panel::HALF_WIDTH)
        }
        _ => (room, LEAST),
    };
    let left = left_width(app, room, least);
    let edge = SplitHandle::new("split-edge", SplitAxis::Horizontal, left, least..=room - least)
        .reset(room / 2.0)
        .gap(GAP)
        .on_resize(move |app, size, done, _| set_share(app, size / room, done))
        .build(app);
    let panel_focused = t3_right_panel::has_focus(app);
    let own = card(app, own, !panel_focused).child(body(main)).children(offers(app, here));
    let side = pane(app, Some(other)).min_w(0.0).h_full();
    let side = card(app, side, false).child(body(half(app, cx, other)));
    let side = if drawer.as_ref().is_some_and(|it| it.maximized) { side.inert() } else { side };
    let (first, second) = if is_right { (own, side) } else { (side, own) };
    let target = over.map(|right| {
        let at = if right { left + 2.0 * GAP } else { GAP };
        let wide = if right { room - left } else { left };
        target(app).key("split-target").absolute(at, GAP).size(wide, height - 2.0 * GAP)
    });
    let page = page.padding(GAP).child(first.w(left).shrink_by(0.0)).child(edge);
    let page = page.child(second.grow(1.0)).children(target);
    let Some(drawer) = drawer else { return around(page) };
    // Over a conversation that is fading out where the panel already was.
    let panel = card(app, drawer.view, panel_focused).paint_order(1);
    if drawer.maximized {
        let panel = panel.absolute(GAP, GAP).size(width - 2.0 * GAP, height - 2.0 * GAP);
        return around(page.child(panel));
    }
    let panel = panel.w(drawer.width).h_full().shrink_by(0.0);
    around(page.child(drawer.edge).child(panel))
}

/// What leaves does so at once, or its words would fade out over the thread that opens in its
/// place. An opened thread is there whole from its first frame, and only what happens in it after
/// that moves.
fn at_once(app: &App, page: El) -> El {
    let page = page.transition(Transition::none());
    if matches!(app.route, Route::Thread(_)) { page.mount_whole() } else { page }
}

/// What holds the page of a thread.
pub(crate) fn pane(app: &App, thread: Option<&ThreadRef>) -> El {
    at_once(app, col().key(pane_key(thread)))
}

/// By thread, so that each stays where it is while two trade places in the app.
fn pane_key(thread: Option<&ThreadRef>) -> String {
    match thread {
        Some(thread) => format!("pane-{}-{}", thread.environment, thread.thread),
        None => "pane".into(),
    }
}

/// The conversation in a pane, under its bar if it has one. Keyed, so that it stays as it is when a
/// split view opens or closes around it.
pub(crate) fn body(conversation: El) -> El {
    col().key("pane-body").w_full().grow(1.0).min_h(0.0).child(conversation)
}

fn card(app: &App, pane: El, focused: bool) -> El {
    let c = &app.colors;
    let pane = pane.clip_rounded(PANE_RADIUS).radius(PANE_RADIUS);
    if focused { pane.border(1.5, c.accent) } else { pane.border(1.0, c.hairline) }
}

/// Where a tab held over the page would open.
fn target(app: &App) -> El {
    let c = &app.colors;
    let words = text(t(app, "Open here", &[])).font(font::BODY_MEDIUM).color(c.focus).nowrap();
    // On a ground of its own, as the chat shows through the rest.
    let words = row().px(12.0).py(6.0).radius(8.0).fill(c.overlay).child(words);
    row()
        .center()
        .radius(PANE_RADIUS)
        .fill(c.accent_soft())
        .border(1.5, c.accent)
        .a11y_hidden()
        .child(words)
}

/// Open tabs to put where a new thread nothing is written in stands.
pub(crate) fn offers(app: &App, blank: &ThreadRef) -> Option<El> {
    if !t3_composer::is_unsent(app, blank) || !t3_composer::is_blank(app, blank) {
        return None;
    }
    let c = &app.colors;
    let others = tabs(app).open.iter().filter(|tab| {
        *tab != blank && !Split::holds(app, tab) && !t3_composer::is_unsent(app, tab)
    });
    let rows: Vec<El> = others
        .take(OFFERED)
        .map(|tab| {
            let (blank, chosen) = (blank.clone(), tab.clone());
            let title = view::title(app, tab);
            row()
                .key(format!("offer-{}-{}", tab.environment, tab.thread))
                .w_full()
                .h(34.0)
                .px(10.0)
                .gap(10.0)
                .items_center()
                .radius(8.0)
                .hover_fill(c.hover())
                .role("button")
                .label(title.clone())
                .focusable(true)
                .press_on_return()
                .focus_ring(1.5, -1.5, c.focus)
                .on_press(move |app: &mut App, tx: &mut Tx| take_place(app, tx, &blank, &chosen))
                .child(view::lead(app, tab))
                .child(text(title).font(font::BODY).color(c.text_muted).truncate().shrink())
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    let words = text(t(app, "Or show an open tab here", &[])).font(font::SMALL).color(c.text_faint);
    let list =
        col().w_full().max_w(640.0).child(row().px(10.0).pb(4.0).child(words)).children(rows);
    Some(col().key("offers").w_full().px(16.0).pb(16.0).items_center().child(list))
}

pub(crate) fn half(app: &App, cx: &mut Cx<App>, thread: &ThreadRef) -> El {
    let pane = ChatPane::SIDES.into_iter().find(|pane| Split::in_pane(app, *pane) == Some(thread));
    let pane = pane.unwrap_or(ChatPane::Side);
    let is_unsent = t3_composer::is_unsent(app, thread);
    let is_popped = t3_popout::is_open(app, thread);
    let content = if is_popped {
        t3_popout::placeholder(app, thread)
    } else if pane.thread(app) != Some(thread) {
        el()
    } else {
        let above = if is_unsent { el().grow(1.0) } else { t3_timeline::embedded(app, cx, thread) };
        let chat = col().w_full().h_full().child(above);
        let to = thread.clone();
        let composer = t3_composer::embedded(app, cx, thread).on_focus_within_change(
            move |app: &mut App, within, tx: &mut Tx| {
                if within && tx.text_focused() {
                    focus_pane(app, tx, &to);
                } else {
                    tx.live_only();
                }
            },
        );
        let chat = chat.child(composer);
        t3_composer::drop_target(app, thread, chat)
    };
    // Its first message gives a new thread a conversation to follow, so it starts over then.
    let key = format!("half-{}-{}-{is_unsent}-{is_popped}", thread.environment, thread.thread);
    let mut body = col().key(key).w_full().h_full();
    if !is_popped {
        let (opened, closed) = (thread.clone(), thread.clone());
        body = body
            .on_mount(move |app: &mut App, tx: &mut Tx| {
                if t3_composer::is_unsent(app, &opened) {
                    t3_timeline::hold_in(app, pane, &opened);
                } else {
                    t3_timeline::open_in(app, tx, pane, &opened);
                }
                tx.instant();
            })
            .on_unmount(move |app: &mut App, _: &mut Tx| t3_timeline::close_side(app, &closed));
    }
    let content = col().w_full().grow(1.0).min_h(0.0).child(content);
    // A click on selectable text stops at the first focusable ancestor, before the outer card.
    let to = thread.clone();
    let side = col()
        .key(pane.key().unwrap_or(ChatPane::SIDE_KEY))
        .on_background_press(move |app: &mut App, tx: &mut Tx| focus_pane(app, tx, &to))
        .focusable(true)
        .w_full()
        .h_full();
    let side = if is_unsent || is_popped {
        side
    } else {
        side.role("region").label(t(app, "Conversation", &[])).landmark_entry().focus_ring(
            1.5,
            -1.5,
            app.colors.focus,
        )
    };
    body.child(side.child(content))
}

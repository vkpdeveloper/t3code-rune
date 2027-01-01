//! The grid over the page, and the page under it.

use rune::{Cx, El, ScrollPos, ScrollSpec, Tx, col, el, text};
use t3_core::App;
use t3_prefs::{now_ms, t};
use t3_ui::{Button, font};

use crate::place::Grid;
use crate::{Overview, back, is_enabled, on_loose_key, tile};

const ROOM: &str = "overview-room";
pub const GRID: &str = "overview-grid";
/// Like the page it takes the place of.
const MARGIN: f32 = 6.0;
const RADIUS: f32 = 10.0;

/// The page, with the grid over it while the overview is open. With the switch off, the page alone.
pub fn over(app: &App, cx: &mut Cx<App>, page: El) -> El {
    if !is_enabled(app) || app.window().is_some() {
        return page;
    }
    let state = app.get::<Overview>();
    state.zoom.is_reduced.set(cx.is_reduced_motion());
    if let Some(size) = cx.layout_size(ROOM) {
        state.size.set(size);
    }
    let page = col().key("overview-page").w_full().h_full().child(page);
    let page = state.zoom.page.bind(page);
    let page = if state.is_open { page.inert() } else { page };
    let room = el().key(ROOM).w_full().grow(1.0).min_h(0.0);
    if !state.zoom.is_shown {
        return room.child(el().key("overview-under")).child(page);
    }
    // Rune would hand the focus of a line that goes away to its neighbour, such as Approve.
    cx.no_focus_rescue();
    let left = if t3_sidebar_chrome::is_open(app) { 0.0 } else { MARGIN };
    let [width, height] = state.size.get();
    let ground = el()
        .absolute(left, 0.0)
        .size(width - left - MARGIN, height - MARGIN)
        .fill(app.colors.canvas)
        .clip_rounded(RADIUS)
        .radius(RADIUS);
    let under = el().key("overview-under").absolute(0.0, 0.0).w_full().h_full().child(ground);
    let grid = el().key("overview-layer").absolute(0.0, 0.0).w_full().h_full();
    let grid = state.zoom.grid.bind(grid).child(grid_of(app, cx, state));
    let grid =
        if state.is_open { grid.key_layer(on_loose_key).on_escape(back) } else { grid.inert() };
    // The page is on top, since it covers its tile where the two meet. Hidden, it lets clicks through.
    room.clip_soft(0.0).child(under).child(grid).child(page)
}

fn grid_of(app: &App, cx: &Cx<App>, state: &Overview) -> El {
    let size = state.size.get();
    if state.order.is_empty() {
        return nothing(app);
    }
    let grid = Grid::new(state.order.len(), size);
    let tiles = state.order.iter().enumerate().map(|(index, thread)| {
        let [x, y, width, height] = grid.tile(index);
        tile::tile(app, thread, height).absolute(x, y).size(width, height)
    });
    // A sidebar that is closed or scrolled away does not wake the window for these times.
    let facts = state.order.iter().filter_map(|thread| t3_sidebar_row::facts(app, thread));
    if let Some(wait) = facts.filter_map(|facts| facts.tick().1).min() {
        cx.wake_at_unix(now_ms() + wait.max(250));
    }
    col()
        .key(GRID)
        .w_full()
        .h_full()
        .scroll(ScrollSpec::default())
        .on_scroll_offset_state(|app: &mut App, scroll: ScrollPos, tx: &mut Tx| {
            app.get_mut::<Overview>().scrolled = scroll.offset[1];
            tx.live_only();
        })
        .child(el().w_full().h(grid.height()).shrink_by(0.0).children(tiles))
}

fn nothing(app: &App) -> El {
    let start = Button::new(t(app, "New thread", &[])).key("overview-new").on_press(|app, tx| {
        app.run_command("chat.new", tx);
    });
    let words = text(t(app, "No agents are running", &[])).font(font::HEADING);
    col()
        .key("overview-nothing")
        .w_full()
        .h_full()
        .center()
        .gap(14.0)
        .child(words.color(app.colors.text))
        .child(start.build(app))
}

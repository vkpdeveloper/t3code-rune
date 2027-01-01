//! The open thread shrinking into its tile and growing back out of it. The grid takes the same path
//! the other way, so the tile and the thread stay on top of each other. All of it can turn around
//! half way.

use std::cell::Cell;
use std::time::Duration;

use rune::{El, Live, Spring, Tx};
use t3_core::{App, ThreadRef};
use t3_ui::after;

use crate::Overview;
use crate::place::Grid;

const MOVE: Spring = Spring::new(0.2, 0.0);
const FADE: Spring = Spring::new(0.14, 0.0);
/// By then nothing can be seen moving.
const DONE: Duration = Duration::from_millis(320);
/// One frame, in which a layer takes the place it starts from.
const FRAME: Duration = Duration::from_millis(18);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    offset: [f32; 2],
    scale: f32,
    opacity: f32,
}

const REST: Pose = Pose { offset: [0.0; 2], scale: 1.0, opacity: 1.0 };

/// The page in the tile, and the grid as large as makes that tile fill the page.
fn apart([x, y, width, height]: [f32; 4], [wide, high]: [f32; 2]) -> [Pose; 2] {
    let scale = width / wide.max(1.0);
    let y = y + (height - high * scale) / 2.0;
    let page = Pose { offset: [x, y], scale, opacity: 0.0 };
    let grid = Pose { offset: [-x / scale, -y / scale], scale: 1.0 / scale, opacity: 0.0 };
    [page, grid]
}

pub struct Layer {
    pose: Cell<Pose>,
    offset: Live<[f32; 2]>,
    scale: Live<f32>,
    opacity: Live<f32>,
}

impl Layer {
    fn new(pose: Pose) -> Self {
        Self {
            pose: Cell::new(pose),
            offset: Live::new(pose.offset),
            scale: Live::new(pose.scale),
            opacity: Live::new(pose.opacity),
        }
    }

    fn go(&self, to: Pose) {
        self.pose.set(to);
        self.offset.set(to.offset);
        self.scale.set(to.scale);
        self.opacity.set(to.opacity);
    }

    fn jump(&self, to: Pose) {
        self.pose.set(to);
        self.offset.snap(to.offset);
        self.scale.snap(to.scale);
        self.opacity.snap(to.opacity);
    }

    pub fn bind(&self, el: El) -> El {
        el.origin(0.0, 0.0)
            .live_offset(self.offset.smooth(MOVE))
            .live_scale(self.scale.smooth(MOVE))
            .live_opacity(self.opacity.smooth(FADE))
    }
}

pub struct Zoom {
    pub page: Layer,
    pub grid: Layer,
    /// Whether the grid is still on screen, if only to leave it.
    pub is_shown: bool,
    /// Nothing moves any more, so the hidden page can be put anywhere.
    is_still: bool,
    /// Counts the changes of direction, so that an old timer does nothing.
    turn: u64,
    pub is_reduced: Cell<bool>,
}

impl Default for Zoom {
    fn default() -> Self {
        Self {
            page: Layer::new(REST),
            grid: Layer::new(Pose { opacity: 0.0, ..REST }),
            is_shown: false,
            is_still: true,
            turn: 0,
            is_reduced: Cell::new(false),
        }
    }
}

/// Where both layers are while the other one has the page. They meet at the tile of `thread`, or in
/// the middle for a page that has none.
fn meeting(state: &Overview, thread: Option<&ThreadRef>) -> [Pose; 2] {
    let size @ [wide, high] = state.size.get();
    if state.zoom.is_reduced.get() {
        return [Pose { opacity: 0.0, ..REST }; 2];
    }
    let grid = Grid::new(state.order.len(), size);
    let at = thread.and_then(|thread| state.order.iter().position(|it| it == thread));
    let tile = match at {
        Some(at) => {
            let [x, y, width, height] = grid.tile(at);
            [x, y - state.scrolled, width, height]
        }
        None => [wide * 0.1, high * 0.1, wide * 0.8, high * 0.8],
    };
    apart(tile, size)
}

/// From the page to the grid.
pub fn out(app: &mut App, tx: &mut Tx, here: Option<&ThreadRef>) {
    let state = app.get_mut::<Overview>();
    let is_turning = state.zoom.is_shown;
    if !is_turning {
        let (size, count) = (state.size.get(), state.order.len());
        let marked = state.marked.as_ref();
        let at = marked.and_then(|marked| state.order.iter().position(|it| it == marked));
        state.scrolled = at.map_or(0.0, |at| Grid::new(count, size).scroll_to(at, 0.0, size[1]));
        tx.scroll_to_instant(crate::view::GRID, 0.0, state.scrolled);
    }
    let [page, grid] = meeting(state, here);
    state.zoom.is_shown = true;
    state.zoom.is_still = false;
    state.zoom.turn += 1;
    let turn = state.zoom.turn;
    if is_turning {
        state.zoom.page.go(page);
        state.zoom.grid.go(REST);
    } else {
        state.zoom.grid.jump(grid);
        then(app, FRAME, turn, move |zoom| {
            zoom.page.go(page);
            zoom.grid.go(REST);
        });
    }
    then(app, FRAME + DONE, turn, |zoom| zoom.is_still = true);
}

/// From the grid to the page.
pub fn into(app: &mut App, here: Option<&ThreadRef>) {
    let state = app.get_mut::<Overview>();
    let [page, grid] = meeting(state, here);
    state.zoom.turn += 1;
    let turn = state.zoom.turn;
    let is_placed = !state.zoom.is_still || state.zoom.page.pose.get() == page;
    state.zoom.is_still = false;
    if is_placed {
        state.zoom.page.go(REST);
        state.zoom.grid.go(grid);
    } else {
        state.zoom.page.jump(page);
        then(app, FRAME, turn, move |zoom| {
            zoom.page.go(REST);
            zoom.grid.go(grid);
        });
    }
    then(app, FRAME + DONE, turn, |zoom| {
        zoom.is_shown = false;
        zoom.is_still = true;
    });
}

fn then(app: &App, wait: Duration, turn: u64, run: impl FnOnce(&mut Zoom) + Send + 'static) {
    after(app, wait, move |app, _| {
        let zoom = &mut app.get_mut::<Overview>().zoom;
        if zoom.turn == turn {
            run(zoom);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tile_fills_the_page_where_the_thread_grows_out_of_it() {
        let tile = [320.0, 16.0, 300.0, 250.0];
        let [page, grid] = apart(tile, [1000.0, 700.0]);
        assert_eq!(page.scale, 0.3);
        assert_eq!(page.offset[0], 320.0);
        // The middle of the small page is the middle of its tile.
        assert!((page.offset[1] + 700.0 * page.scale / 2.0 - 141.0).abs() < 0.01);
        // The large grid has the tile's left edge at the page's.
        assert!((320.0 * grid.scale + grid.offset[0]).abs() < 0.01);
        assert!((300.0 * grid.scale - 1000.0).abs() < 0.01);
    }
}

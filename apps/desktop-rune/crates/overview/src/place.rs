//! Where each tile stands. Worked out here rather than by the layout, because the zoom needs to know
//! it before the grid is on screen.

/// Tall enough for a question of three lines with two rows of answers.
const LEAST: [f32; 2] = [250.0, 272.0];
const TALLEST: f32 = 360.0;
const GAP: f32 = 12.0;
const EDGE: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub columns: usize,
    rows: usize,
    tile: [f32; 2],
}

impl Grid {
    pub fn new(count: usize, [width, height]: [f32; 2]) -> Self {
        let room = (width - 2.0 * EDGE).max(LEAST[0]);
        let columns = ((room + GAP) / (LEAST[0] + GAP)).floor().max(1.0);
        let rows = count.div_ceil(columns as usize).max(1);
        let share = |room: f32, parts: f32| ((room + GAP) / parts - GAP).floor();
        let tall = share(height - 2.0 * EDGE, rows as f32).clamp(LEAST[1], TALLEST);
        Self { columns: columns as usize, rows, tile: [share(room, columns), tall] }
    }

    /// Left, top, width and height in the grid, as if it were not scrolled.
    pub fn tile(&self, index: usize) -> [f32; 4] {
        let [width, height] = self.tile;
        let (column, row) = (index % self.columns, index / self.columns);
        let at = |step: usize, size: f32| EDGE + step as f32 * (size + GAP);
        [at(column, width), at(row, height), width, height]
    }

    pub fn height(&self) -> f32 {
        2.0 * EDGE + self.rows as f32 * (self.tile[1] + GAP) - GAP
    }

    /// The scroll position nearest to `now` that shows the whole tile.
    pub fn scroll_to(&self, index: usize, now: f32, height: f32) -> f32 {
        let [_, top, _, tall] = self.tile(index);
        let least = top + tall + EDGE - height;
        now.min(top - EDGE).max(least).clamp(0.0, (self.height() - height).max(0.0))
    }
}

/// The tile next to `at`. None at the edge. Down from the last full row goes to the last tile.
pub fn step(at: usize, [x, y]: [isize; 2], columns: usize, count: usize) -> Option<usize> {
    let to = at.checked_add_signed(x + y * columns as isize)?;
    if to < count {
        return Some(to);
    }
    let has_row_below = at / columns < (count - 1) / columns;
    (y > 0 && has_row_below).then_some(count - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_fill_the_page_and_never_leave_it_sideways() {
        for (width, columns) in [(260.0, 1), (640.0, 2), (1010.0, 3), (1900.0, 7)] {
            let grid = Grid::new(12, [width, 700.0]);
            assert_eq!(grid.columns, columns);
            let [x, _, wide, _] = grid.tile(columns - 1);
            assert!(x + wide <= width.max(282.0) - EDGE + 0.5);
        }
    }

    #[test]
    fn twelve_tiles_in_a_small_window_scroll() {
        let grid = Grid::new(12, [640.0, 590.0]);
        assert!(grid.height() > 590.0);
        let end = grid.scroll_to(11, 0.0, 590.0);
        assert_eq!(end, grid.height() - 590.0);
        assert_eq!(grid.scroll_to(11, end, 590.0), end);
        assert_eq!(grid.scroll_to(0, end, 590.0), 0.0);
    }

    #[test]
    fn arrows_stop_at_the_edges() {
        assert_eq!(step(0, [-1, 0], 3, 5), None);
        assert_eq!(step(0, [0, -1], 3, 5), None);
        assert_eq!(step(0, [0, 1], 3, 5), Some(3));
        assert_eq!(step(2, [0, 1], 3, 5), Some(4));
        assert_eq!(step(4, [0, 1], 3, 5), None);
        assert_eq!(step(4, [1, 0], 3, 5), None);
    }
}

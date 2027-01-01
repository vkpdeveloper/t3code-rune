//! How the threads of one tab share its page: in rows and columns, apart from any drawing.

use serde::{Deserialize, Serialize};

/// Left, top, width and height.
pub type Rect = [f32; 4];

/// Threads in a tab. The app can hold this many conversations at once.
pub const MOST: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Above,
    Below,
}

impl Side {
    pub const ALL: [Self; 4] = [Self::Left, Self::Right, Self::Above, Self::Below];

    /// Whether what goes there stands above or below, not beside.
    fn is_down(self) -> bool {
        matches!(self, Self::Above | Self::Below)
    }

    fn is_first(self) -> bool {
        matches!(self, Self::Left | Self::Above)
    }
}

/// A thread, or a row or column of trees with a share of the room for each.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Tree<T> {
    One(T),
    Line { down: bool, parts: Vec<(Tree<T>, f32)> },
}

/// The line between two parts, where they are resized.
#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    /// Which line of the tree, by the parts that lead to it.
    pub path: Vec<usize>,
    /// The part before it.
    pub index: usize,
    pub down: bool,
    pub rect: Rect,
    /// What the part before it has now, and the least and the most it can have.
    pub size: f32,
    pub range: [f32; 2],
    /// What the two parts have together.
    pub both: f32,
}

/// Where everything is on the page.
#[derive(Clone, Debug, PartialEq)]
pub struct Laid<T> {
    pub panes: Vec<(T, Rect)>,
    pub bars: Vec<Bar>,
}

impl<T: Clone + PartialEq> Tree<T> {
    pub fn row(left: T, right: T, share: f32) -> Self {
        let parts = vec![(Self::One(left), share), (Self::One(right), 1.0 - share)];
        Self::Line { down: false, parts }
    }

    /// From left to right and from top to bottom.
    pub fn all(&self) -> Vec<&T> {
        match self {
            Self::One(one) => vec![one],
            Self::Line { parts, .. } => parts.iter().flat_map(|(part, _)| part.all()).collect(),
        }
    }

    pub fn has(&self, wanted: &T) -> bool {
        self.all().contains(&wanted)
    }

    pub fn map<U>(&self, change: &mut impl FnMut(&T) -> U) -> Tree<U> {
        match self {
            Self::One(one) => Tree::One(change(one)),
            Self::Line { down, parts } => {
                let parts = parts.iter().map(|(part, share)| (part.map(change), *share)).collect();
                Tree::Line { down: *down, parts }
            }
        }
    }

    /// A line of what is left. A line in a line of the same direction becomes part of it, so no
    /// tree is deeper than it looks.
    fn join(down: bool, parts: Vec<(Self, f32)>) -> Option<Self> {
        let mut flat = Vec::new();
        for (part, share) in parts {
            match part {
                Self::Line { down: inner, parts } if inner == down => {
                    let whole: f32 = parts.iter().map(|(_, share)| share).sum();
                    flat.extend(parts.into_iter().map(|(part, own)| (part, share * own / whole)));
                }
                part => flat.push((part, share)),
            }
        }
        if flat.len() < 2 {
            return flat.pop().map(|(part, _)| part);
        }
        let whole: f32 = flat.iter().map(|(_, share)| share).sum();
        flat.iter_mut().for_each(|(_, share)| *share /= whole);
        Some(Self::Line { down, parts: flat })
    }

    /// Only those that `stays` says. Their neighbors get the room of the others.
    pub fn keep(&self, stays: &impl Fn(&T) -> bool) -> Option<Self> {
        match self {
            Self::One(one) => stays(one).then(|| self.clone()),
            Self::Line { down, parts } => {
                let kept =
                    parts.iter().filter_map(|(part, share)| Some((part.keep(stays)?, *share)));
                Self::join(*down, kept.collect())
            }
        }
    }

    /// Puts `new` on one side of `beside`, or of everything without it.
    pub fn put(&self, beside: Option<&T>, side: Side, new: Self) -> Self {
        let down = side.is_down();
        let pair = |old: &Self, share: f32| {
            let (old, new) = ((old.clone(), 1.0), (new.clone(), share));
            let parts = if side.is_first() { vec![new, old] } else { vec![old, new] };
            Self::join(down, parts).unwrap_or_else(|| self.clone())
        };
        match (self, beside) {
            (Self::Line { down: own, parts }, None) if *own == down => {
                pair(self, 1.0 / parts.len() as f32)
            }
            (_, None) => pair(self, 1.0),
            (Self::One(one), Some(beside)) if one == beside => pair(self, 1.0),
            (Self::One(_), _) => self.clone(),
            (Self::Line { down: own, parts }, Some(beside)) => {
                let at = parts.iter().position(|(part, _)| *part == Self::One(beside.clone()));
                let mut parts = parts.clone();
                match at.filter(|_| *own == down) {
                    // One more in the line, as large as the others are on average.
                    Some(at) => {
                        let share = 1.0 / parts.len() as f32;
                        parts.insert(if side.is_first() { at } else { at + 1 }, (new, share));
                    }
                    None => {
                        for (part, _) in &mut parts {
                            *part = part.put(Some(beside), side, new.clone());
                        }
                    }
                }
                Self::join(*own, parts).unwrap_or_else(|| self.clone())
            }
        }
    }

    pub fn swap(&self, one: &T, other: &T) -> Self {
        self.map(&mut |it| match it {
            it if it == one => other.clone(),
            it if it == other => one.clone(),
            it => it.clone(),
        })
    }

    /// Puts a whole tree where `old` stands.
    pub fn replace(&self, old: &T, new: &Self) -> Self {
        match self {
            Self::One(one) if one == old => new.clone(),
            Self::One(_) => self.clone(),
            Self::Line { down, parts } => {
                let parts = parts.iter().map(|(part, share)| (part.replace(old, new), *share));
                Self::join(*down, parts.collect()).unwrap_or_else(|| self.clone())
            }
        }
    }

    /// The least width, or with `down` height, at which all of it can be read.
    fn least(&self, down: bool, one: [f32; 2], gap: f32) -> f32 {
        match self {
            Self::One(_) => one[usize::from(down)],
            Self::Line { down: own, parts } => {
                let each = parts.iter().map(|(part, _)| part.least(down, one, gap));
                if *own == down {
                    each.sum::<f32>() + gap * (parts.len() - 1) as f32
                } else {
                    each.fold(0.0, f32::max)
                }
            }
        }
    }

    pub fn fits(&self, [_, _, width, height]: Rect, one: [f32; 2], gap: f32) -> bool {
        self.least(false, one, gap) <= width && self.least(true, one, gap) <= height
    }

    /// Shares a page out. No thread gets less than `one` while there is room for that.
    pub fn lay(&self, page: Rect, one: [f32; 2], gap: f32) -> Laid<T> {
        let mut laid = Laid { panes: Vec::new(), bars: Vec::new() };
        self.lay_in(page, one, gap, &mut Vec::new(), &mut laid);
        laid
    }

    fn lay_in(
        &self,
        page: Rect,
        one: [f32; 2],
        gap: f32,
        path: &mut Vec<usize>,
        laid: &mut Laid<T>,
    ) {
        let (down, parts) = match self {
            Self::One(it) => return laid.panes.push((it.clone(), page)),
            Self::Line { down, parts } => (*down, parts),
        };
        let axis = usize::from(down);
        let least: Vec<f32> = parts.iter().map(|(part, _)| part.least(down, one, gap)).collect();
        let room = page[axis + 2] - gap * (parts.len() - 1) as f32;
        let sizes = spread(room, parts.iter().map(|(_, share)| *share).collect(), &least);
        let mut from = page[axis];
        for (index, (part, _)) in parts.iter().enumerate() {
            let mut own = page;
            (own[axis], own[axis + 2]) = (from, sizes[index]);
            path.push(index);
            part.lay_in(own, one, gap, path, laid);
            path.pop();
            from += sizes[index] + gap;
            if let Some(next) = sizes.get(index + 1) {
                let mut rect = page;
                (rect[axis], rect[axis + 2]) = (from - gap, gap);
                let both = sizes[index] + next;
                let range =
                    [least[index].min(both / 2.0), (both - least[index + 1]).max(both / 2.0)];
                let (path, size) = (path.clone(), sizes[index]);
                laid.bars.push(Bar { path, index, down, rect, size, range, both });
            }
        }
    }

    /// Moves a line: the part before it gets this much of what the two have together.
    pub fn resize(&mut self, bar: &Bar, size: f32) {
        let Some(parts) = self.line(&bar.path) else { return };
        if let [(_, before), (_, after)] = &mut parts[bar.index..bar.index + 2] {
            let both = *before + *after;
            *before = both * size / bar.both;
            *after = both - *before;
        }
    }

    fn line(&mut self, path: &[usize]) -> Option<&mut Vec<(Self, f32)>> {
        let Self::Line { parts, .. } = self else { return None };
        match path {
            [] => Some(parts),
            [first, rest @ ..] => parts.get_mut(*first)?.0.line(rest),
        }
    }
}

/// Shares `room` out, first giving what is too small its least from what the others have.
fn spread(room: f32, shares: Vec<f32>, least: &[f32]) -> Vec<f32> {
    let mut sizes = shares.clone();
    let mut held = vec![false; shares.len()];
    loop {
        let free = |values: &[f32]| -> f32 {
            values.iter().zip(&held).filter(|(_, held)| !**held).map(|(value, _)| value).sum()
        };
        let taken: f32 = least.iter().zip(&held).filter(|(_, held)| **held).map(|(it, _)| it).sum();
        let (left, whole) = ((room - taken).max(0.0), free(&shares));
        for at in 0..sizes.len() {
            sizes[at] = if held[at] { least[at] } else { left * shares[at] / whole };
        }
        let small: Vec<usize> =
            (0..sizes.len()).filter(|&at| !held[at] && sizes[at] + 0.01 < least[at]).collect();
        // With no room for all of them, the plain shares are the fairest.
        if small.is_empty() || least.iter().sum::<f32>() > room + 0.01 {
            break;
        }
        small.into_iter().for_each(|at| held[at] = true);
    }
    // On whole points, so that no edge is blurred.
    let mut end = 0.0;
    let mut before = 0.0;
    for size in &mut sizes {
        end += *size;
        *size = f32::round(end) - before;
        before = f32::round(end);
    }
    sizes
}

/// The pane next to another in a direction: the nearest, then the one with the longest shared edge.
pub fn next<'a, T: PartialEq>(panes: &'a [(T, Rect)], from: &T, side: Side) -> Option<&'a T> {
    let own = panes.iter().find(|(it, _)| it == from)?.1;
    let (axis, across) = if side.is_down() { (1, 0) } else { (0, 1) };
    let away = |rect: &Rect| match side.is_first() {
        true => own[axis] - rect[axis] - rect[axis + 2],
        false => rect[axis] - own[axis] - own[axis + 2],
    };
    let shared = |rect: &Rect| {
        let end = (rect[across] + rect[across + 2]).min(own[across] + own[across + 2]);
        end - rect[across].max(own[across])
    };
    let beside = panes.iter().filter(|(_, rect)| away(rect) >= 0.0 && shared(rect) > 1.0);
    let nearest = beside
        .min_by(|(_, a), (_, b)| away(a).total_cmp(&away(b)).then(shared(b).total_cmp(&shared(a))));
    nearest.map(|(it, _)| it)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: [f32; 2] = [100.0, 80.0];
    const PAGE: Rect = [0.0, 0.0, 610.0, 410.0];

    fn one(id: char) -> Tree<char> {
        Tree::One(id)
    }

    /// `a` on the left, `b` above `c` on the right.
    fn three() -> Tree<char> {
        Tree::row('a', 'b', 0.5).put(Some(&'b'), Side::Below, one('c'))
    }

    fn place(tree: &Tree<char>, id: char) -> Rect {
        let laid = tree.lay(PAGE, ONE, 10.0);
        laid.panes.iter().find(|(it, _)| *it == id).expect("it has a place").1
    }

    #[test]
    fn a_thread_lands_on_the_side_it_was_dropped_on() {
        let tree = three();
        assert_eq!(tree.all(), [&'a', &'b', &'c']);
        assert_eq!(place(&tree, 'a'), [0.0, 0.0, 300.0, 410.0]);
        assert_eq!(place(&tree, 'b'), [310.0, 0.0, 300.0, 200.0]);
        assert_eq!(place(&tree, 'c'), [310.0, 210.0, 300.0, 200.0]);
        // Beside everything, not only beside the pane that is there.
        let below = tree.put(None, Side::Below, one('d'));
        assert_eq!(place(&below, 'd'), [0.0, 210.0, 610.0, 200.0]);
        // A third in a line gets as much as the others.
        let line = Tree::row('a', 'b', 0.5).put(Some(&'a'), Side::Right, one('c'));
        assert_eq!(line.all(), [&'a', &'c', &'b']);
        assert_eq!(place(&line, 'c')[2], 196.0);
    }

    #[test]
    fn closing_a_pane_gives_its_room_to_its_neighbors() {
        let tree = three().keep(&|it| *it != 'b').unwrap();
        assert_eq!(tree, Tree::row('a', 'c', 0.5));
        let tree = three().keep(&|it| *it != 'a').unwrap();
        assert_eq!(place(&tree, 'b'), [0.0, 0.0, 610.0, 200.0]);
        assert_eq!(three().keep(&|it| *it == 'c'), Some(one('c')));
        assert_eq!(three().keep(&|_| false), None);
    }

    #[test]
    fn swapping_and_replacing_keep_every_size() {
        let swapped = three().swap(&'a', &'c');
        assert_eq!(
            (place(&swapped, 'c'), place(&swapped, 'a')),
            (place(&three(), 'a'), place(&three(), 'c'))
        );
        let replaced = three().replace(&'b', &one('x'));
        assert_eq!(place(&replaced, 'x'), place(&three(), 'b'));
    }

    #[test]
    fn no_pane_gets_too_small_to_read() {
        let mut tree = Tree::row('a', 'b', 0.5);
        let bar = tree.lay(PAGE, ONE, 10.0).bars.remove(0);
        assert_eq!(bar.range, [100.0, 500.0]);
        tree.resize(&bar, 500.0);
        assert_eq!(place(&tree, 'a')[2], 500.0);
        // A smaller window takes from the large one first.
        let laid = tree.lay([0.0, 0.0, 310.0, 100.0], ONE, 10.0);
        assert_eq!([laid.panes[0].1[2], laid.panes[1].1[2]], [200.0, 100.0]);
        assert!(tree.fits([0.0, 0.0, 210.0, 80.0], ONE, 10.0));
        assert!(!tree.fits([0.0, 0.0, 209.0, 80.0], ONE, 10.0));
        assert!(!three().fits([0.0, 0.0, 610.0, 169.0], ONE, 10.0));

        // Twice on the line gives both the same.
        tree.resize(&bar, bar.both / 2.0);
        assert_eq!(tree, Tree::row('a', 'b', 0.5));
    }

    #[test]
    fn a_line_inside_another_is_resized_alone() {
        let mut tree = three();
        let bars = tree.lay(PAGE, ONE, 10.0).bars;
        let inner = bars.iter().find(|bar| bar.down).unwrap();
        assert_eq!((inner.path.as_slice(), inner.rect), (&[1][..], [310.0, 200.0, 300.0, 10.0]));
        tree.resize(inner, 120.0);
        assert_eq!(place(&tree, 'b')[3], 120.0);
        assert_eq!(place(&tree, 'a'), place(&three(), 'a'));
    }

    #[test]
    fn going_in_a_direction_finds_the_nearest_pane() {
        let panes = three().lay(PAGE, ONE, 10.0).panes;
        let from = |id, side| next(&panes, &id, side).copied();
        assert_eq!((from('b', Side::Below), from('c', Side::Above)), (Some('c'), Some('b')));
        assert_eq!((from('c', Side::Left), from('a', Side::Right)), (Some('a'), Some('b')));
        assert_eq!((from('a', Side::Left), from('a', Side::Below)), (None, None));
    }
}

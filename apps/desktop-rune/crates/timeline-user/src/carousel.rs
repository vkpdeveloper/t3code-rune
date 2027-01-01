//! The row of pictures in the viewer. The hand and the arrows move the whole row, so a picture
//! never leaves its place in it.

use std::cell::Cell;
use std::time::Instant;

use rune::{El, Live, Spring, WheelEvent};
use t3_ui::swipe::{Act, Event, Flight, Hand};

/// As quick as the other movements of this size, and never past the picture.
const SECONDS: f32 = 0.34;
const SETTLE: Spring = Spring::new(SECONDS, 0.0);
/// Between two pictures that fill the window.
const GAP: f32 = 24.0;
/// How far a lone picture gives, as a share of the window.
const GIVE: f32 = 0.12;
/// A drag this far, or this fast, goes on to the next picture.
const FAR: f32 = 0.2;
const FAST: f32 = 500.0;
/// Quick presses can leave this many pictures in sight behind the one that is next.
const MOST: i32 = 4;

pub(crate) struct Carousel {
    hand: Hand,
    /// The last wheel event's own time in milliseconds, and when it got here.
    heard: (f64, Instant),
    moved: Live<[f32; 2]>,
    /// The place in the row of the picture that is open.
    place: i32,
    /// The pictures on their way out and their places. After a jump they are not the neighbours.
    left: Vec<(i32, usize)>,
    pitch: Cell<f32>,
    /// How far the row is away from its place, positive towards the next picture.
    off: f32,
    /// How far it was when the hand took it up.
    base: f32,
    flight: Option<Flight>,
    /// Whether a look at the hand is on its way.
    watching: bool,
}

impl Default for Carousel {
    fn default() -> Self {
        Self {
            hand: Hand::default(),
            heard: (0.0, Instant::now()),
            moved: Live::new([0.0; 2]),
            place: 0,
            left: Vec::new(),
            pitch: Cell::new(1000.0),
            off: 0.0,
            base: 0.0,
            flight: None,
            watching: false,
        }
    }
}

/// One picture in the row.
#[derive(Debug, PartialEq)]
pub(crate) struct Slot {
    pub place: i32,
    pub index: usize,
    /// From the open one: 0 for itself, -1 and 1 beside it.
    pub away: i32,
}

impl Carousel {
    /// Moves `row`, the element that holds all the places.
    pub fn moves(&self, row: El) -> El {
        row.live_offset(self.moved.smooth(SETTLE))
    }

    /// The left edge of a place, in a window this wide.
    pub fn x(&self, place: i32, width: f32) -> f32 {
        if self.pitch.replace(width + GAP) != width + GAP {
            self.moved.snap([self.home() - self.off_now(), 0.0]);
        }
        place as f32 * self.pitch.get()
    }

    fn home(&self) -> f32 {
        -(self.place as f32) * self.pitch.get()
    }

    fn off_now(&self) -> f32 {
        self.flight.as_ref().map_or(self.off, Flight::left)
    }

    /// The pictures to draw: the open one first, those beside it, and any still passing by.
    pub fn slots(&self, index: usize, count: usize) -> Vec<Slot> {
        let passing = self.off_now() / self.pitch.get();
        let sides = if count < 2 {
            0..=0
        } else {
            // A hair past a place is still that place.
            let (first, last) = ((passing + 0.01).floor(), (passing - 0.01).ceil());
            (first as i32).clamp(-MOST, -1)..=(last as i32).clamp(1, MOST)
        };
        let left = if passing.abs() > 0.01 { &self.left[..] } else { &[] };
        let mut all: Vec<Slot> = sides
            .map(|away| {
                let place = self.place + away;
                let passes = left.iter().find(|(at, _)| *at == place && away != 0);
                let index = passes.map_or_else(|| beside(index, away as isize, count), |it| it.1);
                Slot { place, index, away }
            })
            .collect();
        all.sort_by_key(|slot| slot.away.abs());
        all
    }

    /// The hand takes the row up where it is, also on its way.
    pub fn take(&mut self) {
        let off = self.off_now();
        (self.off, self.base, self.flight) = (off, off, None);
    }

    pub fn pull(&mut self, by: f32, several: bool) {
        let (by, pitch) = (self.base + by, self.pitch.get());
        self.off = if several {
            let most = pitch.max(self.base.abs());
            by.clamp(-most, most)
        } else {
            by.signum() * pitch * GIVE * (1.0 - (-by.abs() / pitch * 4.0).exp())
        };
        self.moved.snap([self.home() - self.off, 0.0]);
    }

    /// Which way a drag goes on that let go at this speed, towards the next picture.
    pub fn thrown(&self, speed: f32) -> i32 {
        let far = self.off.abs() > self.pitch.get() * FAR;
        if speed.abs() > FAST {
            // Thrown back, it stays.
            if speed.signum() == self.off.signum() { speed.signum() as i32 } else { 0 }
        } else if far {
            self.off.signum() as i32
        } else {
            0
        }
    }

    /// Moves on by one place, `way` -1 or 1, or back to its own at 0. `left` is the picture that
    /// was open. Without a speed of the hand it keeps the one it has.
    pub fn go(&mut self, way: i32, left: usize, speed: Option<f32>) {
        let speed = speed.or_else(|| Some(self.flight.as_ref()?.speed())).unwrap_or(0.0);
        let from = self.off_now() - way as f32 * self.pitch.get();
        if way != 0 {
            if self.off_now().abs() < self.pitch.get() * 0.01 {
                self.left.clear();
            }
            self.left.retain(|(at, _)| *at != self.place);
            self.left.push((self.place, left));
            self.place += way;
        }
        self.off = 0.0;
        self.flight = Some(Flight::new(from, speed, SECONDS));
        self.moved.set_with_velocity([self.home(), 0.0], [-speed, 0.0]);
    }

    /// What the hand means, and whether it has just taken the row up.
    pub fn feel(&mut self, wheel: &WheelEvent) -> (Act, bool) {
        let at = wheel.time.map_or_else(|| self.now(), |time| time * 1000.0);
        self.heard = (at, Instant::now());
        let act = self.hand.feel(Event::of(wheel, at));
        // Its first events may be too small to tell, and one push can follow right on another.
        let took = self.flight.is_some() && matches!(act, Act::Pull(_) | Act::Let(..));
        if took {
            self.take();
        }
        (act, took)
    }

    fn now(&self) -> f64 {
        self.heard.0 + self.heard.1.elapsed().as_secs_f64() * 1000.0
    }

    /// How many milliseconds to wait before [`Self::rest`], for hands that do not say they are
    /// off. None while that is waited for already.
    pub fn watch(&mut self) -> Option<u64> {
        let ends = self.hand.ends_at().filter(|_| !self.watching)?;
        self.watching = true;
        Some((ends - self.now()).max(0.0) as u64 + 4)
    }

    /// What the hand meant, if it is off by now.
    pub fn rest(&mut self) -> Option<Act> {
        self.watching = false;
        let over = self.hand.ends_at().is_some_and(|ends| self.now() >= ends);
        over.then(|| self.hand.rest())
    }
}

/// The picture `by` further on, around the ends.
pub(crate) fn beside(index: usize, by: isize, count: usize) -> usize {
    (index as isize + by).rem_euclid(count.max(1) as isize) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(row: &Carousel, index: usize, count: usize) -> Vec<(i32, usize)> {
        let mut all: Vec<_> =
            row.slots(index, count).iter().map(|slot| (slot.place, slot.index)).collect();
        all.sort_unstable();
        all
    }

    #[test]
    fn at_rest_the_neighbours_are_ready_around_the_ends() {
        let row = Carousel::default();
        assert_eq!(drawn(&row, 0, 5), [(-1, 4), (0, 0), (1, 1)]);
        assert_eq!(drawn(&row, 0, 2), [(-1, 1), (0, 0), (1, 1)]);
        assert_eq!(drawn(&row, 0, 1), [(0, 0)]);
    }

    #[test]
    fn a_picture_keeps_its_place_while_the_row_moves() {
        let mut row = Carousel::default();
        row.go(1, 0, None);
        assert_eq!(drawn(&row, 1, 5), [(0, 0), (1, 1), (2, 2)]);
        row.go(1, 1, None);
        let quick = drawn(&row, 2, 5);
        assert!(quick.ends_with(&[(0, 0), (1, 1), (2, 2), (3, 3)]), "{quick:?}");
    }

    #[test]
    fn a_jump_slides_in_beside_the_picture_it_leaves() {
        let mut row = Carousel::default();
        row.go(1, 0, None);
        let all = drawn(&row, 20, 40);
        assert!(all.contains(&(0, 0)) && all.contains(&(1, 20)), "{all:?}");
        // Once there, its real neighbour takes that place.
        row.flight = None;
        assert_eq!(drawn(&row, 20, 40), [(0, 19), (1, 20), (2, 21)]);
    }

    #[test]
    fn a_picture_left_by_a_jump_stays_while_the_next_press_passes_it() {
        let mut row = Carousel::default();
        row.go(1, 0, None);
        row.go(1, 20, None);
        let all = drawn(&row, 21, 40);
        assert!(all.ends_with(&[(0, 0), (1, 20), (2, 21), (3, 22)]), "{all:?}");
    }

    #[test]
    fn a_swipe_in_a_slide_takes_the_row_up_where_it_is() {
        let wheel = |dx: f32, time: f64| WheelEvent::new(dx, 0.0).precise(true).time(Some(time));
        let mut row = Carousel::default();
        row.go(1, 0, None);
        // Too little to tell yet, so the row goes on.
        assert_eq!(row.feel(&wheel(-1.0, 1.0)), (Act::Keep, false));
        let (act, took) = row.feel(&wheel(-20.0, 1.008));
        assert!(matches!(act, Act::Pull(_)) && took);
        assert!(row.flight.is_none() && row.base < 0.0, "{}", row.base);
        assert!(!row.feel(&wheel(-20.0, 1.016)).1);
    }

    #[test]
    fn a_drag_goes_on_when_it_is_far_or_fast() {
        let mut row = Carousel::default();
        row.take();
        row.pull(100.0, true);
        assert_eq!((row.thrown(0.0), row.thrown(900.0), row.thrown(-900.0)), (0, 1, 0));
        row.pull(-400.0, true);
        assert_eq!((row.thrown(0.0), row.thrown(900.0)), (-1, 0));
        row.pull(-4000.0, false);
        assert!(row.off > -130.0);
    }
}

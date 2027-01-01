//! What one push of the hand over a row of pages means: a mouse wheel with Shift, or two fingers
//! sideways. One push moves one page at most, however long the trackpad glides on.
//!
//! Distances are in points, positive towards the next page. Times are in milliseconds.

use std::time::Instant;

use rune::{GesturePhase, WheelEvent};

/// Less than one step of a mouse wheel, and a third of the sidebar's width.
pub const SWITCH: f32 = 80.0;
/// What a step of a mouse wheel counts as, whatever the system makes of it.
pub const STEP: f32 = 100.0;
/// A list that moved this recently is still being scrolled, so Shift does not take it over.
const STILL_SCROLLING: f64 = 400.0;
/// Silence this long ends a push.
const PAD_PAUSE: f64 = 130.0;
/// The steps of a wheel come apart further.
const MOUSE_PAUSE: f64 = 450.0;

#[derive(Clone, Copy, Debug, Default)]
pub struct Event {
    /// Right and down are positive, as the content would scroll.
    pub x: f32,
    pub y: f32,
    pub shift: bool,
    /// Steps of a mouse wheel. 0 for a trackpad.
    pub steps: f32,
    /// The system says that the fingers are gone, and this is the glide.
    pub gliding: bool,
    /// The system says that the fingers were lifted just now.
    pub lifted: bool,
    pub at: f64,
}

impl Event {
    pub fn of(wheel: &WheelEvent, at: f64) -> Self {
        let turned = wheel.ticks.filter(|ticks| *ticks != 0.0).or(wheel.ticks_x);
        Self {
            x: -wheel.dx,
            y: -wheel.dy,
            shift: wheel.mods.shift,
            steps: if wheel.precise { 0.0 } else { turned.unwrap_or(1.0) },
            gliding: wheel.momentum,
            lifted: wheel.phase == GesturePhase::Ended && !wheel.momentum,
            at,
        }
    }
}

/// A row of pages on its way back to its place, as a spring without bounce draws it.
pub struct Flight {
    began: Instant,
    from: f32,
    speed: f32,
    /// How fast the spring is, per second.
    pace: f32,
}

impl Flight {
    /// From this far away and this fast, in points and seconds. `seconds` is the spring's own.
    pub fn new(from: f32, speed: f32, seconds: f32) -> Self {
        Self { began: Instant::now(), from, speed, pace: std::f32::consts::TAU / seconds }
    }

    /// How far it still is.
    pub fn left(&self) -> f32 {
        self.at(self.began.elapsed().as_secs_f32()).0
    }

    /// How fast it is right now.
    pub fn speed(&self) -> f32 {
        self.at(self.began.elapsed().as_secs_f32()).1
    }

    fn at(&self, passed: f32) -> (f32, f32) {
        let push = self.speed + self.pace * self.from;
        let fade = (-self.pace * passed).exp();
        let left = self.from + push * passed;
        (left * fade, (push - self.pace * left) * fade)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    /// The list scrolls. With Shift held the system turned the direction, so it has to be told.
    Scroll,
    /// Too little to tell yet, or the rest of a push that has had its say.
    Keep,
    /// The row follows the hand, this far from where the push began.
    Pull(f32),
    /// The hand let go: switch this way (-1 or 1), or go back at 0. With the speed of the hand, in
    /// points per millisecond.
    Let(i32, f32),
}

#[derive(Clone, Copy, PartialEq)]
enum Use {
    Unknown,
    List,
    Switch,
}

struct Push {
    at: f64,
    mouse: bool,
    meant: Use,
    /// Its say is over. The glide and extra steps are ignored.
    spent: bool,
    sum: f32,
    sx: f32,
    sy: f32,
    dir: f32,
    /// A trackpad without news of the fingers: a glide gets a little slower with every event.
    last: f32,
    top: f32,
    falls: u32,
    tail: bool,
    low: f32,
    rises: u32,
    speed: f32,
}

#[derive(Default)]
pub struct Hand {
    push: Option<Push>,
    listed: Option<f64>,
}

impl Hand {
    pub fn is_pushing(&self) -> bool {
        self.push.is_some()
    }

    /// The list was scrolled then, without this hearing of it.
    pub fn scrolled(&mut self, at: f64) {
        self.listed = Some(self.listed.map_or(at, |known| known.max(at)));
    }

    /// When the push ends if nothing more comes.
    pub fn ends_at(&self) -> Option<f64> {
        let push = self.push.as_ref()?;
        Some(push.at + if push.mouse && !push.spent { MOUSE_PAUSE } else { PAD_PAUSE })
    }

    /// Nothing came for a while, so the hand is off.
    pub fn rest(&mut self) -> Act {
        match self.push.take() {
            Some(push) if push.meant == Use::Switch && !push.spent => push.let_go(),
            _ => Act::Keep,
        }
    }

    pub fn feel(&mut self, event: Event) -> Act {
        let sideways = event.x.abs() > event.y.abs();
        let raw = if sideways { event.x } else { event.y };
        let d = if event.steps == 0.0 { raw } else { raw.signum() * event.steps.abs() * STEP };
        if raw == 0.0 {
            // Only the news that the fingers are gone.
            return match &mut self.push {
                Some(push) if event.lifted && push.meant == Use::Switch && !push.spent => {
                    push.at = event.at;
                    push.tail = true;
                    push.spend()
                }
                _ => Act::Keep,
            };
        }
        if self.ends_at().is_some_and(|ends| event.at > ends)
            || self.push.as_mut().is_some_and(|push| push.is_new(d, event.gliding))
        {
            self.push = None;
        }
        let push = self.push.get_or_insert_with(|| Push::new(event.at, event.steps != 0.0));
        if push.meant == Use::Unknown {
            push.sx += event.x;
            push.sy += event.y;
            let scrolling = self.listed.is_some_and(|at| event.at - at < STILL_SCROLLING);
            push.meant = if event.shift {
                if scrolling { Use::List } else { Use::Switch }
            } else if !push.mouse && push.sx.hypot(push.sy) < 4.0 {
                push.at = event.at;
                return if sideways { Act::Keep } else { Act::Scroll };
            } else if push.sx.abs() > 1.5 * push.sy.abs() {
                Use::Switch
            } else {
                Use::List
            };
        }
        if push.meant == Use::List {
            push.at = event.at;
            self.listed = Some(event.at);
            return Act::Scroll;
        }
        let act = push.add(d, &event);
        push.at = event.at;
        act
    }
}

impl Push {
    fn new(at: f64, mouse: bool) -> Self {
        Self {
            at,
            mouse,
            meant: Use::Unknown,
            spent: false,
            sum: 0.0,
            sx: 0.0,
            sy: 0.0,
            dir: 0.0,
            last: 0.0,
            top: 0.0,
            falls: 0,
            tail: false,
            low: f32::MAX,
            rises: 0,
            speed: 0.0,
        }
    }

    /// Whether the hand started again after this push had its say: it turned around, or a dying
    /// glide speeds up.
    fn is_new(&mut self, d: f32, gliding: bool) -> bool {
        if self.meant != Use::Switch || !self.spent || gliding {
            return false;
        }
        if d.signum() != self.dir {
            return self.mouse || d.abs() > 2.0;
        }
        if self.mouse || !self.tail {
            return false;
        }
        self.rises = if d.abs() > self.low * 1.6 + 6.0 { self.rises + 1 } else { 0 };
        self.low = self.low.min(d.abs());
        self.rises >= 2
    }

    fn add(&mut self, d: f32, event: &Event) -> Act {
        self.dir = d.signum();
        if !self.mouse {
            self.feel_tail(d, event);
        }
        if self.spent {
            return Act::Keep;
        }
        // The first event of a glide says nothing about the hand.
        if event.gliding {
            return self.spend();
        }
        self.sum += d;
        let far = self.sum.abs() >= SWITCH;
        if self.mouse && far || !self.mouse && (self.tail || event.lifted) {
            return self.spend();
        }
        Act::Pull(self.sum)
    }

    fn feel_tail(&mut self, d: f32, event: &Event) {
        let size = d.abs();
        let passed = (event.at - self.at).clamp(4.0, 40.0) as f32;
        self.speed = 0.6 * (d / passed) + 0.4 * self.speed;
        if size <= self.last && size >= self.last * 0.6 {
            self.falls += 1;
        } else {
            self.falls = 0;
            self.top = size;
        }
        self.last = size;
        let falling = self.falls >= 4 && self.top >= 6.0 && size < self.top * 0.9;
        if !self.tail && (falling || event.gliding) {
            self.tail = true;
            self.low = size;
        }
    }

    fn spend(&mut self) -> Act {
        self.spent = true;
        self.let_go()
    }

    fn let_go(&self) -> Act {
        let far = self.sum.abs() >= SWITCH;
        let speed = if self.mouse { 0.0 } else { self.speed };
        Act::Let(if far { self.sum.signum() as i32 } else { 0 }, speed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(x: f32, y: f32, at: f64) -> Event {
        Event { x, y, at, ..Event::default() }
    }

    /// The profiles moved by these events, one every 8 ms, and then silence.
    fn moved(hand: &mut Hand, events: impl IntoIterator<Item = Event>) -> Vec<i32> {
        let acts: Vec<Act> = events.into_iter().map(|event| hand.feel(event)).collect();
        let moves = acts.into_iter().chain([hand.rest()]);
        moves.filter_map(|act| if let Act::Let(way, _) = act { Some(way) } else { None }).collect()
    }

    fn glide(from: f32, start: f64) -> impl Iterator<Item = Event> {
        (0..60).map(move |i| pad(from * 0.94f32.powi(i), 0.0, start + 8.0 * f64::from(i)))
    }

    #[test]
    fn a_flight_starts_with_the_speed_of_the_hand_and_lands() {
        let flight = Flight::new(-300.0, -900.0, 0.34);
        assert_eq!(flight.at(0.0), (-300.0, -900.0));
        // The speed is how the distance changes.
        let ((before, _), (_, speed), (after, _)) =
            (flight.at(0.049), flight.at(0.05), flight.at(0.051));
        assert!(((after - before) / 0.002 - speed).abs() < 5.0, "{speed}");
        let (left, speed) = flight.at(1.0);
        assert!(left.abs() < 0.1 && speed.abs() < 0.1);
    }

    #[test]
    fn one_long_glide_moves_one_profile() {
        let hand = (0..8).map(|i| pad(6.0 + i as f32 * 4.0, 1.0, 8.0 * f64::from(i)));
        assert_eq!(moved(&mut Hand::default(), hand.chain(glide(34.0, 64.0))), [1]);
    }

    #[test]
    fn a_second_push_in_the_glide_of_the_first_moves_one_more() {
        let first = (0..6).map(|i| pad(20.0, 0.0, 8.0 * f64::from(i)));
        let second = (0..8).map(|i| pad(30.0, 0.0, 540.0 + 8.0 * f64::from(i)));
        let events = first.chain(glide(20.0, 48.0)).chain(second);
        assert_eq!(moved(&mut Hand::default(), events), [1, 1]);
    }

    #[test]
    fn a_short_push_or_one_that_turns_back_stays() {
        let short = (0..4).map(|i| pad(10.0, 0.0, 8.0 * f64::from(i)));
        assert_eq!(moved(&mut Hand::default(), short), [0]);
        let back = (0..12).map(|i| pad(if i < 6 { 20.0 } else { -18.0 }, 0.0, 8.0 * f64::from(i)));
        assert_eq!(moved(&mut Hand::default(), back), [0]);
    }

    #[test]
    fn a_step_of_the_wheel_with_shift_moves_one_and_a_fast_wheel_no_more() {
        let step = |at: f64| Event { x: 30.0, steps: 1.0, shift: true, at, ..Event::default() };
        let mut hand = Hand::default();
        assert_eq!(hand.feel(step(0.0)), Act::Let(1, 0.0));
        assert_eq!(hand.feel(step(40.0)), Act::Keep);
        assert_eq!(hand.feel(step(90.0)), Act::Keep);
        // After a pause it is the next push.
        assert_eq!(hand.feel(step(400.0)), Act::Let(1, 0.0));
        let back = Event { x: -30.0, ..step(430.0) };
        assert_eq!(hand.feel(back), Act::Let(-1, 0.0));
    }

    #[test]
    fn a_list_that_is_being_scrolled_goes_on_when_shift_is_pressed() {
        let mut hand = Hand::default();
        assert_eq!(hand.feel(pad(0.0, 12.0, 0.0)), Act::Scroll);
        let shifted = |at| Event { x: 40.0, shift: true, at, ..Event::default() };
        for i in 1..40 {
            assert_eq!(hand.feel(shifted(f64::from(i) * 16.0)), Act::Scroll);
        }
        // The list tells of itself what this does not hear.
        let mut other = Hand::default();
        other.scrolled(900.0);
        assert_eq!(other.feel(shifted(1000.0)), Act::Scroll);
        // Also after a short stop. Once it has been still, Shift switches.
        assert_eq!(hand.feel(shifted(900.0)), Act::Scroll);
        assert_eq!(hand.feel(shifted(1400.0)), Act::Pull(40.0));
    }

    #[test]
    fn scrolling_up_and_down_is_never_a_switch() {
        let slanted = (0..30).map(|i| pad(9.0, 12.0, 8.0 * f64::from(i)));
        assert!(moved(&mut Hand::default(), slanted).is_empty());
    }

    #[test]
    fn lifted_fingers_decide_at_once() {
        let mut hand = Hand::default();
        for i in 0..5 {
            assert!(matches!(hand.feel(pad(20.0, 0.0, 8.0 * f64::from(i))), Act::Pull(_)));
        }
        let lifted = Event { lifted: true, at: 41.0, ..Event::default() };
        assert!(matches!(hand.feel(lifted), Act::Let(1, _)));
        let glide = Event { gliding: true, ..pad(25.0, 0.0, 49.0) };
        assert_eq!(hand.feel(glide), Act::Keep);
    }
}

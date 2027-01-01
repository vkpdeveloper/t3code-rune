//! Keeps one click from doing something to two threads. An answered row leaves, and the next one
//! slides under a pointer that did not move. However long that takes, a click that follows there was
//! not meant for it, so time alone never opens the way again.

use std::time::{Duration, Instant};

use t3_core::ThreadRef;
use t3_store::Id;

/// In points. A hand that rests on the button shakes by less.
const MOVED: f32 = 6.0;
const PAUSE: Duration = Duration::from_millis(600);

type Point = [f32; 2];

/// The last answer a click gave from a row.
#[derive(Default)]
pub struct Guard(Option<Answer>);

struct Answer {
    thread: ThreadRef,
    request: Id,
    at: Instant,
    spot: Point,
    /// The pointer has been elsewhere since. A row that leaves says nothing about that: the pointer
    /// is then off it without having moved.
    moved: bool,
}

impl Guard {
    /// Where the pointer is now, over any row.
    pub fn pointer_at(&mut self, point: Point) {
        if let Some(last) = &mut self.0 {
            last.moved |= (point[0] - last.spot[0]).hypot(point[1] - last.spot[1]) >= MOVED;
        }
    }

    /// Whether a click there is meant for the row under it.
    pub fn takes_click(&mut self, point: Point, now: Instant) -> bool {
        self.pointer_at(point);
        let Some(last) = &self.0 else { return true };
        last.moved && now.saturating_duration_since(last.at) >= PAUSE
    }

    /// Whether a click there answers the thread. Another try at the same request is always meant.
    pub fn takes_answer(
        &mut self,
        thread: &ThreadRef,
        request: &Id,
        point: Point,
        now: Instant,
    ) -> bool {
        let same = |last: &Answer| last.thread == *thread && last.request == *request;
        if !self.takes_click(point, now) && !self.0.as_ref().is_some_and(same) {
            return false;
        }
        let (thread, request) = (thread.clone(), request.clone());
        self.0 = Some(Answer { thread, request, at: now, spot: point, moved: false });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPOT: Point = [190.0, 256.0];

    fn thread(id: &str) -> ThreadRef {
        ThreadRef { environment: "e".into(), thread: id.into() }
    }

    fn answered(start: Instant) -> Guard {
        let mut guard = Guard::default();
        let first = Id::from("first");
        assert!(guard.takes_answer(&thread("a"), &first, SPOT, start), "the first is free");
        guard
    }

    #[test]
    fn a_resting_pointer_never_answers_a_second_thread() {
        let start = Instant::now();
        let mut guard = answered(start);
        let second = Id::from("second");
        for ms in [0, 150, 600, 1_000, 5_000, 60_000, 86_400_000] {
            let now = start + Duration::from_millis(ms);
            // The row slides in under the pointer, which shakes a little.
            guard.pointer_at([SPOT[0] + 2.0, SPOT[1] - 3.0]);
            assert!(!guard.takes_answer(&thread("b"), &second, SPOT, now), "{ms} ms later");
            assert!(!guard.takes_click(SPOT, now), "nor settles it, {ms} ms later");
            // A new request of the thread that was answered is as unread as another thread's.
            assert!(!guard.takes_answer(&thread("a"), &second, SPOT, now), "{ms} ms later");
        }
    }

    #[test]
    fn a_pointer_that_moved_answers_after_a_moment() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let second = Id::from("second");

        let mut guard = answered(start);
        guard.pointer_at([SPOT[0] - 40.0, SPOT[1]]);
        assert!(!guard.takes_answer(&thread("b"), &second, SPOT, after(300)), "too soon");
        assert!(guard.takes_answer(&thread("b"), &second, SPOT, after(700)), "it was away");
        let third = Id::from("third");
        assert!(!guard.takes_answer(&thread("c"), &third, SPOT, after(9_000)), "it rests again");

        // A pen is seen only where it taps.
        let mut guard = answered(start);
        let there = [SPOT[0], SPOT[1] + 46.0];
        assert!(guard.takes_answer(&thread("b"), &second, there, after(700)));
    }

    #[test]
    fn the_same_request_can_be_tried_again() {
        let start = Instant::now();
        let mut guard = answered(start);
        let first = Id::from("first");
        assert!(guard.takes_answer(&thread("a"), &first, SPOT, start), "it may have failed");
        // Two machines can use the same id.
        assert!(!guard.takes_answer(&thread("b"), &first, SPOT, start));
    }
}

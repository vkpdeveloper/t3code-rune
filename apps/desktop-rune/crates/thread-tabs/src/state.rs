//! Which tabs are open and what can be done to them, apart from any drawing.

use t3_core::ThreadRef;

/// A new thread has its id before its first message, so its tab stays the same one when it starts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tabs {
    pub open: Vec<ThreadRef>,
    /// On screen, or the last that was while a page without a tab is.
    pub active: Option<ThreadRef>,
    /// Tabs whose threads show side by side, the left one first. They stand next to each other.
    pub pairs: Vec<[ThreadRef; 2]>,
    /// Small tabs that stand before all others. A split view is pinned whole.
    pub pinned: Vec<ThreadRef>,
}

impl Tabs {
    /// The other half of a tab's split view, and whether it is the right one.
    pub fn partner(&self, thread: &ThreadRef) -> Option<(&ThreadRef, bool)> {
        self.pairs.iter().find_map(|[left, right]| {
            if left == thread {
                return Some((right, true));
            }
            (right == thread).then_some((left, false))
        })
    }

    pub fn is_pinned(&self, thread: &ThreadRef) -> bool {
        self.pinned.contains(thread)
    }

    /// Pins or unpins a tab, with the other half of its split view.
    pub fn set_pinned(&mut self, thread: &ThreadRef, pinned: bool) {
        self.mark_pinned(thread, pinned);
        self.gather(None);
    }

    fn mark_pinned(&mut self, thread: &ThreadRef, pinned: bool) {
        let partner = self.partner(thread).map(|(partner, _)| partner.clone());
        for tab in [Some(thread.clone()), partner].into_iter().flatten() {
            self.pinned.retain(|it| *it != tab);
            if pinned {
                self.pinned.push(tab);
            }
        }
    }

    /// Puts the halves of a split view on each other's side.
    pub fn swap(&mut self, thread: &ThreadRef) {
        for pair in self.pairs.iter_mut().filter(|pair| pair.contains(thread)) {
            pair.swap(0, 1);
        }
        self.gather(None);
    }

    /// Puts two tabs in one split view, where `anchor` stands. What either was in before is over.
    pub fn pair(&mut self, pair: [ThreadRef; 2], anchor: &ThreadRef) {
        let pinned = self.is_pinned(anchor);
        for thread in &pair {
            self.separate(thread);
            self.add(thread, None);
        }
        self.pairs.push(pair);
        self.mark_pinned(anchor, pinned);
        self.gather(Some(anchor));
    }

    pub fn separate(&mut self, thread: &ThreadRef) {
        self.pairs.retain(|pair| !pair.contains(thread));
    }

    /// Brings the tabs of each pair together, beside the `anchor` if it is one of them, and the
    /// pinned ones to the front.
    pub fn gather(&mut self, anchor: Option<&ThreadRef>) {
        let open = &mut self.open;
        self.pairs.retain(|pair| pair.iter().all(|thread| open.contains(thread)));
        for [left, right] in &self.pairs {
            let stays_right = anchor == Some(right);
            let (stays, comes) = if stays_right { (right, left) } else { (left, right) };
            open.retain(|tab| tab != comes);
            let at = open.iter().position(|tab| tab == stays).unwrap_or(open.len());
            open.insert(if stays_right { at } else { at + 1 }, comes.clone());
        }
        self.pinned.retain(|thread| open.contains(thread));
        open.sort_by_key(|tab| !self.pinned.contains(tab));
    }

    pub fn index(&self, thread: &ThreadRef) -> Option<usize> {
        self.open.iter().position(|tab| tab == thread)
    }

    fn after_active(&self) -> usize {
        let active = self.active.as_ref();
        // Not between the halves of a split view.
        let last = active.map(|active| match self.partner(active) {
            Some((right, true)) => right,
            _ => active,
        });
        last.and_then(|last| self.index(last)).map_or(self.open.len(), |at| at + 1)
    }

    pub fn show(&mut self, thread: &ThreadRef) {
        self.add(thread, None);
        self.active = Some(thread.clone());
    }

    /// Opens a tab in the background, beside the active tab unless given a position.
    pub fn add(&mut self, thread: &ThreadRef, at: Option<usize>) {
        if self.index(thread).is_some() {
            return;
        }
        let at = at.unwrap_or_else(|| self.after_active()).min(self.open.len());
        self.open.insert(at, thread.clone());
    }

    /// The other half of an active tab that closes becomes active, or else the tab after it, or the
    /// one before.
    pub fn close(&mut self, closing: &[ThreadRef]) {
        let active = self.active.as_ref().and_then(|active| self.index(active));
        let stays = |tab: &&ThreadRef| !closing.contains(tab);
        if let Some(at) = active.filter(|at| closing.contains(&self.open[*at])) {
            let (before, after) = self.open.split_at(at);
            let partner = self.partner(&self.open[at]).map(|(partner, _)| partner).filter(stays);
            let next = partner.or_else(|| after.iter().find(stays));
            self.active = next.or_else(|| before.iter().rev().find(stays)).cloned();
        }
        self.open.retain(|tab| !closing.contains(tab));
        self.gather(None);
    }

    /// Puts closed tabs back as they were `before`: beside the same neighbour, in the same split
    /// view, and pinned. Tabs that came or went since stay as they are.
    pub fn restore(&mut self, before: &Tabs, back: &[ThreadRef]) {
        for (at, tab) in before.open.iter().enumerate().filter(|(_, tab)| back.contains(tab)) {
            let left = before.open[..at].iter().rev().find_map(|tab| self.index(tab));
            self.add(tab, Some(left.map_or(0, |left| left + 1)));
        }
        for pair in before.pairs.iter().filter(|pair| pair.iter().any(|tab| back.contains(tab))) {
            if pair.iter().all(|tab| self.partner(tab).is_none()) {
                self.pairs.push(pair.clone());
            }
        }
        let pinned = before.pinned.iter().filter(|tab| back.contains(tab));
        let pinned: Vec<_> = pinned.filter(|tab| !self.is_pinned(tab)).cloned().collect();
        self.pinned.extend(pinned);
        self.gather(None);
    }

    pub fn move_to(&mut self, from: usize, to: usize) {
        if from.max(to) < self.open.len() {
            let tab = self.open.remove(from);
            self.open.insert(to, tab.clone());
            let open = &self.open;
            let place = |thread: &ThreadRef| open.iter().position(|tab| tab == thread);
            // Moved to the other side of its own half, they trade places.
            for pair in self.pairs.iter_mut().filter(|pair| pair.contains(&tab)) {
                if place(&pair[1]).map(|at| at + 1) == place(&pair[0]) {
                    pair.swap(0, 1);
                }
            }
            self.gather(Some(&tab));
        }
    }

    /// The tab after or before one, going round at the ends.
    pub fn step(&self, from: Option<&ThreadRef>, forward: bool) -> Option<&ThreadRef> {
        let count = self.open.len();
        let next = match from.and_then(|from| self.index(from)) {
            Some(at) if forward => (at + 1) % count,
            Some(at) => (at + count - 1) % count,
            None => 0,
        };
        self.open.get(next)
    }

    /// The thread in a tab goes on under another id.
    pub fn rename(&mut self, from: &ThreadRef, to: &ThreadRef) {
        if self.index(to).is_some() {
            return self.close(std::slice::from_ref(from));
        }
        let names = self.open.iter_mut().chain(&mut self.active);
        let names = names.chain(self.pairs.iter_mut().flatten()).chain(&mut self.pinned);
        names.filter(|name| *name == from).for_each(|name| *name = to.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(id: &str) -> ThreadRef {
        ThreadRef { environment: "here".into(), thread: id.into() }
    }

    fn tabs(open: &str, active: &str) -> Tabs {
        let open = open.chars().map(|id| at(&id.to_string())).collect();
        Tabs { open, active: Some(at(active)), ..Tabs::default() }
    }

    fn order(tabs: &Tabs) -> String {
        tabs.open.iter().map(|tab| &*tab.thread).collect()
    }

    #[test]
    fn new_tabs_open_after_the_active_tab_and_revisiting_keeps_the_order() {
        let mut tabs = tabs("abc", "a");
        tabs.show(&at("x"));
        tabs.show(&at("y"));
        assert_eq!(order(&tabs), "axybc");
        tabs.show(&at("x"));
        assert_eq!(tabs.active, Some(at("x")));
        assert_eq!(order(&tabs), "axybc");
    }

    #[test]
    fn closed_tabs_go_back_to_their_neighbours_half_and_pin() {
        let mut before = tabs("abcde", "c");
        before.pairs = vec![[at("c"), at("d")]];
        before.pinned = vec![at("a")];
        let mut now = before.clone();
        now.close(&[at("a"), at("d")]);
        // Something else happens before the person takes it back.
        now.show(&at("x"));
        assert_eq!(order(&now), "bcxe");
        now.restore(&before, &[at("a"), at("d")]);
        assert_eq!(order(&now), "abcdxe");
        assert_eq!((now.pairs, now.pinned), (before.pairs.clone(), before.pinned.clone()));
        // A half that is in another split view by now stays there.
        let mut now = before.clone();
        now.close(&[at("d")]);
        now.pair([at("c"), at("e")], &at("c"));
        now.restore(&before, &[at("d")]);
        assert_eq!(now.pairs, [[at("c"), at("e")]]);
        assert!(now.index(&at("d")).is_some());
    }

    #[test]
    fn closing_the_active_tab_goes_right_then_left() {
        let mut tabs = tabs("abcd", "b");
        tabs.close(&[at("b")]);
        assert_eq!(tabs.active, Some(at("c")));
        tabs.close(&[at("a")]);
        assert_eq!(tabs.active, Some(at("c")));
        tabs.active = Some(at("d"));
        tabs.close(&[at("d")]);
        assert_eq!(tabs.active, Some(at("c")));
        tabs.close(&[at("c")]);
        assert_eq!(tabs, Tabs::default());
    }

    #[test]
    fn stepping_goes_round() {
        let tabs = tabs("abc", "c");
        assert_eq!(tabs.step(Some(&at("c")), true), Some(&at("a")));
        assert_eq!(tabs.step(Some(&at("c")), false), Some(&at("b")));
        assert_eq!(Tabs::default().step(None, true), None);
    }

    fn pair(left: &str, right: &str) -> [ThreadRef; 2] {
        [at(left), at(right)]
    }

    #[test]
    fn a_pair_stands_together_wherever_its_tabs_were() {
        let mut tabs = tabs("abcd", "a");
        tabs.pair(pair("a", "d"), &at("a"));
        assert_eq!(order(&tabs), "adbc");
        assert_eq!(tabs.partner(&at("d")), Some((&at("a"), false)));
        // A tab opened next goes after both halves.
        tabs.show(&at("x"));
        assert_eq!(order(&tabs), "adxbc");
        tabs.pair(pair("c", "a"), &at("a"));
        assert_eq!((order(&tabs), tabs.pairs.len()), ("cadxb".into(), 1));
    }

    #[test]
    fn dragging_a_half_takes_the_other_along_or_swaps_them() {
        let mut tabs = tabs("abcd", "a");
        tabs.pair(pair("a", "b"), &at("a"));
        tabs.move_to(1, 3);
        assert_eq!(order(&tabs), "cdab");
        tabs.move_to(2, 3);
        assert_eq!((order(&tabs), tabs.pairs.clone()), ("cdba".into(), vec![pair("b", "a")]));
        // One dropped between them ends up beside them.
        tabs.move_to(0, 2);
        assert_eq!(order(&tabs), "dbac");
    }

    #[test]
    fn closing_half_of_a_pair_leaves_the_other_alone() {
        let mut tabs = tabs("abc", "b");
        tabs.pair(pair("a", "b"), &at("a"));
        tabs.close(&[at("b")]);
        assert_eq!((order(&tabs), tabs.active.clone()), ("ac".into(), Some(at("a"))));
        assert!(tabs.pairs.is_empty());
    }

    #[test]
    fn pinned_tabs_stay_in_front_and_a_split_view_is_pinned_whole() {
        let mut tabs = tabs("abcd", "c");
        tabs.set_pinned(&at("c"), true);
        assert_eq!(order(&tabs), "cabd");
        // One dragged past the pinned ones, or opened from one, ends up after them.
        tabs.move_to(3, 0);
        assert_eq!(order(&tabs), "cdab");
        tabs.show(&at("x"));
        assert_eq!(order(&tabs), "cxdab");

        // What joins a pinned tab is pinned, and what joins another is not.
        tabs.pair(pair("c", "a"), &at("c"));
        assert_eq!((order(&tabs), tabs.is_pinned(&at("a"))), ("caxdb".into(), true));
        tabs.pair(pair("b", "a"), &at("b"));
        assert_eq!((order(&tabs), tabs.is_pinned(&at("a"))), ("cxdba".into(), false));
        tabs.set_pinned(&at("a"), true);
        assert_eq!(order(&tabs), "cbaxd");
        tabs.close(&[at("c"), at("b")]);
        assert_eq!((order(&tabs), tabs.pinned), ("axd".into(), vec![at("a")]));
    }

    #[test]
    fn swapping_moves_both_tabs() {
        let mut tabs = tabs("abc", "a");
        tabs.pair(pair("a", "b"), &at("a"));
        tabs.swap(&at("a"));
        assert_eq!((order(&tabs), tabs.pairs), ("bac".into(), vec![pair("b", "a")]));
    }

    #[test]
    fn a_thread_that_moves_machine_keeps_its_tab() {
        let mut tabs = tabs("abc", "b");
        tabs.rename(&at("b"), &at("x"));
        assert_eq!(order(&tabs), "axc");
        assert_eq!(tabs.active, Some(at("x")));
        tabs.rename(&at("a"), &at("c"));
        assert_eq!(order(&tabs), "xc");
    }
}

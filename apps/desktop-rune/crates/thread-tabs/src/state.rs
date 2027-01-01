//! Which tabs are open and what can be done to them, apart from any drawing.

use t3_core::ThreadRef;

use crate::tree::Tree;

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
    /// Tabs with threads in rows and columns. Without `in_panes` they only wait here, and the first
    /// two threads of each are a pair.
    pub panes: Vec<Panes>,
    /// Whether a tab can hold more than two, which is then the only kind of split view.
    pub in_panes: bool,
}

/// One tab with several threads.
#[derive(Clone, Debug, PartialEq)]
pub struct Panes {
    pub tree: Tree<ThreadRef>,
    /// The thread the tab is named after: the one in use, or that was when the tab was left.
    pub front: ThreadRef,
    /// Only that thread shows, in the whole window.
    pub filled: bool,
}

impl Panes {
    /// Whether these are its first two threads, on either side.
    fn starts_with(&self, pair: &[ThreadRef; 2]) -> bool {
        self.tree.all().iter().take(2).all(|first| pair.contains(first))
    }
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

    /// The tab with several threads that a thread is in.
    pub fn panes_of(&self, thread: &ThreadRef) -> Option<&Panes> {
        self.panes.iter().filter(|_| self.in_panes).find(|panes| panes.tree.has(thread))
    }

    pub fn panes_mut(&mut self, thread: &ThreadRef) -> Option<&mut Panes> {
        let in_panes = self.in_panes;
        self.panes.iter_mut().filter(|_| in_panes).find(|panes| panes.tree.has(thread))
    }

    /// All threads that share a tab with this one, itself among them.
    pub fn together(&self, thread: &ThreadRef) -> Vec<ThreadRef> {
        let panes = self.panes_of(thread).map(|panes| panes.tree.all().into_iter().cloned());
        panes.map_or_else(|| vec![thread.clone()], Iterator::collect)
    }

    /// Whether the thread is behind another one that its tab is named after.
    pub fn is_behind(&self, thread: &ThreadRef) -> bool {
        self.panes_of(thread).is_some_and(|panes| panes.front != *thread)
    }

    /// Changes what a split view can hold. Nothing is lost either way: turned off, the first two
    /// threads stay side by side and the others are tabs of their own, and turned on again they go
    /// back to where they were if those two are still side by side. `share` is the left one's.
    pub fn set_in_panes(&mut self, on: bool, share: f32) {
        if self.in_panes == on {
            return;
        }
        self.in_panes = on;
        if !on {
            self.pairs = self.first_two();
            return self.gather(None);
        }
        let kept = std::mem::take(&mut self.panes);
        for pair in std::mem::take(&mut self.pairs) {
            let taken: Vec<ThreadRef> =
                self.panes.iter().flat_map(|panes| panes.tree.all()).cloned().collect();
            let stays = |it: &ThreadRef| self.open.contains(it) && !taken.contains(it);
            let old = kept.iter().find(|panes| panes.starts_with(&pair)).and_then(|panes| {
                let tree = panes.tree.keep(&stays)?;
                // The two may have traded places since.
                let traded = tree.all()[0] != &pair[0];
                let tree = if traded { tree.swap(&pair[0], &pair[1]) } else { tree };
                let front = Some(&panes.front).filter(|front| tree.has(front));
                let front = front.unwrap_or(&pair[0]).clone();
                Some(Panes { tree, front, filled: panes.filled })
            });
            self.panes.push(old.unwrap_or_else(|| {
                let [left, right] = pair;
                Panes { front: left.clone(), tree: Tree::row(left, right, share), filled: false }
            }));
        }
        self.gather(None);
    }

    /// The pairs to fall back to.
    pub fn first_two(&self) -> Vec<[ThreadRef; 2]> {
        let first = |panes: &Panes| match panes.tree.all()[..] {
            [left, right, ..] => Some([left.clone(), right.clone()]),
            _ => None,
        };
        self.panes.iter().filter_map(first).collect()
    }

    /// Gives the tab `anchor` is in this arrangement. Threads that come from other tabs leave
    /// those, and ones it no longer has get tabs of their own.
    pub fn arrange(&mut self, tree: Tree<ThreadRef>, anchor: &ThreadRef, front: &ThreadRef) {
        let pinned = self.is_pinned(anchor);
        let was = self.together(anchor);
        self.panes.retain(|panes| !panes.tree.has(anchor));
        let all: Vec<ThreadRef> = tree.all().into_iter().cloned().collect();
        for thread in all.iter().filter(|thread| !was.contains(thread)) {
            self.leave_panes(thread);
            self.add(thread, None);
        }
        self.panes.push(Panes { tree, front: front.clone(), filled: false });
        for thread in &all {
            self.pinned.retain(|it| it != thread);
            if pinned {
                self.pinned.push(thread.clone());
            }
        }
        self.gather(Some(anchor));
    }

    /// Takes a thread out of the tab it shares. The others get its room.
    fn leave_panes(&mut self, thread: &ThreadRef) {
        let Some(panes) = self.panes_mut(thread) else { return };
        let Some(tree) = panes.tree.keep(&|it| it != thread) else { return };
        if panes.front == *thread {
            (panes.front, panes.filled) = (tree.all()[0].clone(), false);
        }
        panes.tree = tree;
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
        for tab in self.together(thread).into_iter().chain(partner) {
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
        if self.in_panes {
            self.panes.retain(|panes| !panes.tree.has(thread));
        }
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
        if self.in_panes {
            self.panes.retain(|panes| panes.tree.all().len() > 1);
        } else {
            let pairs = &self.pairs;
            self.panes.retain(|panes| pairs.iter().any(|pair| panes.starts_with(pair)));
        }
        for panes in self.panes.iter().filter(|_| self.in_panes) {
            let all = panes.tree.all();
            let stays = anchor.filter(|anchor| all.contains(anchor)).unwrap_or(all[0]);
            open.retain(|tab| tab == stays || !all.contains(&tab));
            let at = open.iter().position(|tab| tab == stays).unwrap_or(open.len());
            open.splice(at..open.len().min(at + 1), all.into_iter().cloned());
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
        let last = active.map(|active| match (self.partner(active), self.panes_of(active)) {
            (Some((right, true)), _) => right,
            (_, Some(panes)) => panes.tree.all().pop().unwrap_or(active),
            _ => active,
        });
        last.and_then(|last| self.index(last)).map_or(self.open.len(), |at| at + 1)
    }

    pub fn show(&mut self, thread: &ThreadRef) {
        self.add(thread, None);
        self.active = Some(thread.clone());
        if let Some(panes) = self.panes_mut(thread) {
            panes.front = thread.clone();
        }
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
            // The next pane of its tab, or the one before.
            let panes = self.panes_of(&self.open[at]).map(|panes| panes.tree.all());
            let pane = panes.and_then(|all| {
                let own = all.iter().position(|it| **it == self.open[at])?;
                let (before, after) = all.split_at(own);
                after.iter().chain(before.iter().rev()).copied().find(stays)
            });
            let next = partner.or(pane).or_else(|| after.iter().find(stays));
            self.active = next.or_else(|| before.iter().rev().find(stays)).cloned();
        }
        if self.in_panes {
            closing.iter().for_each(|thread| self.leave_panes(thread));
            let gone = |panes: &Panes| closing.iter().any(|thread| panes.tree.has(thread));
            self.panes.retain(|panes| !gone(panes));
        }
        self.open.retain(|tab| !closing.contains(tab));
        self.gather(None);
    }

    /// Puts closed tabs back as they were `before`: beside the same neighbour, in the same split
    /// view with its layout, and pinned. Tabs that came or went since stay as they are.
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
        for was in before.panes.iter().filter(|_| self.in_panes && before.in_panes) {
            let all = was.tree.all();
            let is_free = |tab: &ThreadRef| {
                let now = self.panes_of(tab);
                self.index(tab).is_some()
                    && now.is_none_or(|now| now.tree.all().iter().all(|other| all.contains(other)))
            };
            if all.iter().any(|tab| back.contains(tab)) && all.iter().all(|tab| is_free(tab)) {
                self.panes.retain(|now| !all.iter().any(|tab| now.tree.has(tab)));
                self.panes.push(was.clone());
            }
        }
        let pinned = before.pinned.iter().filter(|tab| back.contains(tab));
        let pinned: Vec<_> = pinned.filter(|tab| !self.is_pinned(tab)).cloned().collect();
        self.pinned.extend(pinned);
        self.gather(None);
    }

    pub fn move_to(&mut self, from: usize, to: usize) {
        if from.max(to) < self.open.len() {
            // Past all threads of a tab, not between them.
            let places = self.together(&self.open[to]);
            let places = places.iter().filter_map(|thread| self.index(thread));
            let to = if to < from { places.min() } else { places.max() }.unwrap_or(to);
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
        // A tab with several threads counts once.
        if let Some(from) = from.filter(|_| self.in_panes) {
            let own = self.panes_of(from).map_or(from, |panes| &panes.front);
            let tabs: Vec<&ThreadRef> = self.open.iter().filter(|it| !self.is_behind(it)).collect();
            let at = tabs.iter().position(|it| *it == own)?;
            let step = if forward { 1 } else { tabs.len() - 1 };
            return Some(tabs[(at + step) % tabs.len()]);
        }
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
        for panes in &mut self.panes {
            let name = |it: &ThreadRef| if it == from { to.clone() } else { it.clone() };
            (panes.tree, panes.front) = (panes.tree.map(&mut { name }), name(&panes.front));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Side;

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
    fn closed_threads_go_back_to_their_place_side_by_side() {
        let mut before = Tabs { in_panes: true, ..tabs("abcde", "a") };
        let tree =
            Tree::row(at("a"), at("b"), 0.5).put(Some(&at("b")), Side::Below, Tree::One(at("c")));
        before.arrange(tree, &at("a"), &at("a"));
        // One of its threads, then the whole tab.
        for closed in [vec![at("b")], vec![at("a"), at("b"), at("c")]] {
            let mut now = before.clone();
            now.close(&closed);
            now.restore(&before, &closed);
            assert_eq!((order(&now).as_str(), &now.panes), ("abcde", &before.panes));
        }
        // What was put beside something else since stays there.
        let mut now = before.clone();
        now.close(&[at("b")]);
        now.arrange(Tree::row(at("c"), at("d"), 0.5), &at("d"), &at("d"));
        let since = now.panes.clone();
        now.restore(&before, &[at("b")]);
        assert_eq!(now.panes, since);
        assert!(now.index(&at("b")).is_some());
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

    /// Tabs with panes on, and `a` beside `b` above `c` in one of them.
    fn in_panes(open: &str) -> Tabs {
        let mut tabs = Tabs { in_panes: true, ..tabs(open, "a") };
        let tree = Tree::row(at("a"), at("b"), 0.5);
        let tree = tree.put(Some(&at("b")), Side::Below, Tree::One(at("c")));
        tabs.arrange(tree, &at("a"), &at("a"));
        tabs
    }

    #[test]
    fn threads_in_panes_are_one_tab() {
        let mut tabs = in_panes("axbcy");
        assert_eq!(order(&tabs), "abcxy");
        assert_eq!(tabs.open.iter().filter(|it| tabs.is_behind(it)).count(), 2);
        // Going on from any of them goes to the next tab, and back to the one left last.
        tabs.show(&at("c"));
        assert_eq!(tabs.step(Some(&at("b")), true), Some(&at("x")));
        assert_eq!(tabs.step(Some(&at("x")), false), Some(&at("c")));
        // The tab moves whole, and another one passes all of it.
        tabs.move_to(2, 3);
        assert_eq!(order(&tabs), "xabcy");
        tabs.move_to(4, 3);
        assert_eq!(order(&tabs), "xyabc");
        tabs.set_pinned(&at("b"), true);
        assert_eq!((order(&tabs), tabs.pinned.len()), ("abcxy".into(), 3));
        tabs.show(&at("z"));
        assert_eq!(order(&tabs), "abczxy");
    }

    #[test]
    fn closing_a_pane_goes_to_another_of_its_tab() {
        let mut tabs = in_panes("abcx");
        tabs.show(&at("b"));
        tabs.close(&[at("b")]);
        assert_eq!((order(&tabs), tabs.active.clone()), ("acx".into(), Some(at("c"))));
        assert_eq!(tabs.panes[0].tree, Tree::row(at("a"), at("c"), 0.5));
        tabs.close(&[at("c")]);
        assert_eq!((tabs.active.clone(), tabs.panes.len()), (Some(at("a")), 0));
    }

    #[test]
    fn a_thread_dropped_from_another_tab_leaves_that_one() {
        let mut tabs = in_panes("abcx");
        tabs.active = Some(at("x"));
        tabs.arrange(Tree::row(at("x"), at("b"), 0.5), &at("x"), &at("b"));
        assert_eq!(order(&tabs), "acxb");
        assert_eq!(tabs.panes.len(), 2);
        assert_eq!(tabs.together(&at("a")), [at("a"), at("c")]);
    }

    #[test]
    fn turning_panes_off_leaves_two_and_forgets_none() {
        let mut tabs = in_panes("abcx");
        let before = tabs.clone();
        tabs.set_in_panes(false, 0.5);
        assert_eq!((order(&tabs), tabs.pairs.clone()), ("abcx".into(), vec![pair("a", "b")]));
        assert_eq!(tabs.together(&at("a")), [at("a")]);
        tabs.set_in_panes(true, 0.5);
        assert_eq!(tabs, before);

        // What changed in between stays changed.
        tabs.set_in_panes(false, 0.5);
        tabs.swap(&at("a"));
        tabs.close(&[at("c")]);
        tabs.set_in_panes(true, 0.5);
        assert_eq!(tabs.panes[0].tree, Tree::row(at("b"), at("a"), 0.5));
        tabs.set_in_panes(false, 0.5);
        tabs.separate(&at("a"));
        tabs.set_in_panes(true, 0.5);
        assert!(tabs.panes.is_empty());
        // A plain split view goes on as one tab with two panes.
        tabs.set_in_panes(false, 0.5);
        tabs.pair(pair("a", "x"), &at("a"));
        tabs.set_in_panes(true, 0.25);
        assert_eq!(tabs.panes[0].tree, Tree::row(at("a"), at("x"), 0.25));
    }
}

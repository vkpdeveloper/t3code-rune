//! Which threads have a tile, and in which order.

use t3_core::{App, ThreadRef};
use t3_store::{Store, Thread, ThreadStatus};

fn waits(thread: &Thread) -> bool {
    thread.wants_approval() || thread.wants_input()
}

/// Every thread that works or waits. Those that wait come first, then those active last.
pub fn fresh(app: &App) -> Vec<ThreadRef> {
    let store = app.get::<Store>();
    // Its turn is over, but it goes on once its helpers are done.
    let has_helpers = |environment: &str, thread: &Thread| {
        store.shell(environment).is_some_and(|it| it.status(thread) == ThreadStatus::Waiting)
    };
    let busy = store.threads().filter(|(environment, thread)| {
        app.environments.contains_key(*environment)
            && thread.is_listed()
            && !thread.is_archived()
            && (thread.is_working() || waits(thread) || has_helpers(environment, thread))
    });
    let mut busy: Vec<_> = busy
        .map(|(environment, thread)| {
            let place = ThreadRef { environment: environment.clone(), thread: thread.id.clone() };
            (!waits(thread), std::cmp::Reverse(thread.active_at()), place)
        })
        .collect();
    busy.sort();
    busy.into_iter().map(|(.., thread)| thread).collect()
}

/// The same tiles in the same places, without threads that are gone. New ones come after them.
pub fn kept(app: &App, before: &[ThreadRef]) -> Vec<ThreadRef> {
    let store = app.get::<Store>();
    let is_here = |it: &&ThreadRef| store.thread(it).is_some_and(|thread| !thread.is_archived());
    joined(before.iter().filter(is_here).cloned().collect(), fresh(app))
}

fn joined(mut before: Vec<ThreadRef>, fresh: Vec<ThreadRef>) -> Vec<ThreadRef> {
    for thread in fresh {
        if !before.contains(&thread) {
            before.push(thread);
        }
    }
    before
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_keep_their_places_and_new_ones_come_last() {
        let all = |names: &[&str]| -> Vec<ThreadRef> {
            let thread = |it: &&str| ThreadRef { environment: "here".into(), thread: (*it).into() };
            names.iter().map(thread).collect()
        };
        // `c` began to wait, which would put it first. `b` is done, and keeps its tile.
        assert_eq!(
            joined(all(&["a", "b", "c"]), all(&["c", "d", "a"])),
            all(&["a", "b", "c", "d"])
        );
    }
}

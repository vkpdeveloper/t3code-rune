//! Which conversations the panel keeps open: those that wait for you, to show what they ask, and
//! the one you peek at. The rows of all others make do with what the thread list says.

use std::collections::{BTreeSet, HashMap};

use t3_core::{App, ThreadRef};
use t3_store::{ShellChanged, Store, Thread, ThreadDetail, Visibility};

use super::for_thread;

#[derive(Default)]
struct Team {
    views: usize,
    stuck: BTreeSet<ThreadRef>,
}

#[derive(Default)]
pub(super) struct Teams {
    /// By the thread whose panel is on screen.
    teams: HashMap<ThreadRef, Team>,
    /// The helper each panel peeks at.
    pub peeked: HashMap<ThreadRef, String>,
    /// The lines a helper had changed when its conversation closed, and how many items it had then.
    changed: HashMap<ThreadRef, (u64, (usize, usize))>,
}

pub(crate) fn register(app: &mut App) {
    app.insert(Teams::default());
    app.on::<ShellChanged>(|app, _, _| {
        // A helper can be on another machine than its thread, so any change may be about one.
        let shown: Vec<_> = app.get::<Teams>().teams.keys().cloned().collect();
        for parent in shown {
            refresh(app, &parent);
        }
    });
}

pub(super) fn start(app: &mut App, parent: &ThreadRef) {
    app.get_mut::<Teams>().teams.entry(parent.clone()).or_default().views += 1;
    refresh(app, parent);
}

pub(super) fn end(app: &mut App, parent: &ThreadRef) {
    let state = app.get_mut::<Teams>();
    let Some(team) = state.teams.get_mut(parent) else { return };
    team.views -= 1;
    if team.views > 0 {
        return;
    }
    let stuck = state.teams.remove(parent).map(|team| team.stuck).unwrap_or_default();
    state.peeked.remove(parent);
    for child in stuck {
        close(app, &child);
    }
}

/// Helpers only the machine of their thread can reach have nothing that could be answered.
fn stuck(app: &App, parent: &ThreadRef) -> BTreeSet<ThreadRef> {
    let overview = for_thread(app.get::<Store>(), parent);
    let stuck = overview.everyone().filter(|agent| agent.status.needs_user());
    let places = stuck.filter_map(|agent| {
        let remote = agent.record.and_then(|record| record.remote_child.as_ref());
        let place = match (agent.thread_id, remote) {
            (Some(id), _) => {
                ThreadRef { environment: parent.environment.clone(), thread: id.into() }
            }
            (None, remote) => {
                let remote = remote?;
                let (environment, thread) =
                    (remote.environment_id.clone(), remote.thread_id.clone());
                ThreadRef { environment, thread }
            }
        };
        app.environments.contains_key(&place.environment).then_some(place)
    });
    places.collect()
}

fn refresh(app: &mut App, parent: &ThreadRef) {
    let wanted = stuck(app, parent);
    let Some(team) = app.get_mut::<Teams>().teams.get_mut(parent) else { return };
    let before = std::mem::replace(&mut team.stuck, wanted.clone());
    for child in wanted.difference(&before) {
        t3_store::open_thread(app, child);
    }
    for child in before.difference(&wanted) {
        close(app, child);
    }
}

/// Opens the conversation of a helper, through its thread's machine when there is no other way.
pub(super) fn open(app: &mut App, parent: &ThreadRef, child: &ThreadRef) {
    t3_store::open_thread(app, child);
    t3_store::read_via(app, child, &parent.environment);
}

pub(super) fn close(app: &mut App, child: &ThreadRef) {
    let store = app.get::<Store>();
    let items = store.thread(child).map(|thread| thread.item_count);
    let lines = store.detail(child).and_then(changed_in);
    if let Some(known) = items.zip(lines) {
        app.get_mut::<Teams>().changed.insert(child.clone(), known);
    }
    t3_store::close_thread(app, child);
}

/// The lines a helper added and removed, when its conversation is open, or was and nothing came
/// since. The thread list does not say.
pub(super) fn changed(
    app: &App,
    child: &ThreadRef,
    thread: Option<&Thread>,
) -> Option<(usize, usize)> {
    if let Some(detail) = app.get::<Store>().detail(child).filter(|detail| detail.is_loaded()) {
        return changed_in(detail);
    }
    let (items, lines) = app.get::<Teams>().changed.get(child)?;
    thread.is_some_and(|thread| thread.item_count == *items).then_some(*lines)
}

fn changed_in(detail: &ThreadDetail) -> Option<(usize, usize)> {
    // Half a conversation would give half the number.
    if detail.has_older() {
        return None;
    }
    // What it was handed from its parent is not its own work.
    let own = detail.rows().iter().filter(|row| row.visibility == Visibility::Local);
    t3_timeline_work::changed_lines(own.filter_map(|row| detail.item(&row.item)).map(|it| &**it))
}

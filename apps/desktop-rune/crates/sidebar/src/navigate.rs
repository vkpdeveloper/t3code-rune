//! Which thread is open in the store as the route changes, visits, and moving along the list. Page
//! history itself lives in `t3_sidebar_chrome`, which hears the same intent first.

use rune::Tx;
use t3_core::intent::Navigate;
use t3_core::{App, ChatPane, Route, Split, ThreadRef};
use t3_prefs::{t, ui_state};
use t3_store::{Store, Timestamp, close_thread, open_thread, quiet, visit};

use crate::list::thread_key;
use crate::state::{self, Sidebar};

/// The thread that was open, as environment and id, so the next launch opens on it.
const LAST: &str = "sidebar.openThread";

pub fn last_open(app: &App) -> Option<ThreadRef> {
    let (environment, thread): (String, String) = ui_state::get(app, LAST)?;
    Some(ThreadRef { environment: environment.into(), thread: thread.into() })
}

/// Opens the thread the app was closed on once its machine has listed it, unless the person went
/// somewhere first.
fn reopen(app: &mut App, tx: &mut Tx, environment: &str) {
    let last = &app.get::<Sidebar>().reopen;
    let Some(thread) = last.clone().filter(|it| &*it.environment == environment) else { return };
    let store = app.get::<Store>();
    let is_there = store.thread(&thread).is_some_and(|it| !it.is_archived());
    // A saved sidebar can predate the last thread. Only the live list can rule it out.
    if !is_there && !store.shell(environment).is_some_and(|it| it.is_loaded() && !it.is_stale()) {
        return;
    }
    if is_there && app.route == Route::Home {
        app.emit(tx, Navigate(Route::Thread(thread)));
    } else {
        app.get_mut::<Sidebar>().reopen = None;
        close_thread(app, &thread);
    }
}

/// Whether the thread from the last launch is yet to open.
pub fn is_reopening(app: &App) -> bool {
    app.get::<Sidebar>().reopen.is_some()
}

#[derive(Default)]
pub struct Open {
    thread: Option<ThreadRef>,
    /// The thread was in the store at some point, so its removal can be told from its launch.
    present: bool,
    /// The finished run it was last marked visited for.
    visited: Option<Timestamp>,
}

pub fn open_thread_of(app: &App) -> Option<&ThreadRef> {
    match &app.route {
        Route::Thread(thread) => Some(thread),
        _ => None,
    }
}

/// Where the open thread continues, when that is on another connected machine.
fn moved_to(app: &App) -> Option<ThreadRef> {
    let thread = app.get::<Store>().thread(open_thread_of(app)?)?;
    let there = t3_machines::continues_at(thread.handoff.as_ref()?)?;
    app.environments.contains_key(&there.environment).then_some(there)
}

pub fn on_navigate(app: &mut App, tx: &mut Tx, route: &Route) {
    app.route = route.clone();
    crate::select::clear(app);
    let sidebar = app.get_mut::<Sidebar>();
    sidebar.cursor = None;
    if let Route::Thread(thread) = route {
        sidebar.returns.opened(thread);
    }
    sidebar.touch();
    tx.animated();
    if let Some(there) = moved_to(app) {
        return app.emit(tx, Navigate(Route::Thread(there)));
    }
    let next = open_thread_of(app).cloned();
    let reserved = app.get_mut::<Sidebar>().reopen.take();
    match (route, &next) {
        (_, Some(it)) => ui_state::set(app, LAST, &(&*it.environment, &*it.thread)),
        (Route::Home, None) => ui_state::remove(app, LAST),
        _ => {}
    }
    let changed = app.get::<Sidebar>().open.thread != next;
    if changed && let Some(thread) = &next {
        open_thread(app, thread);
    }
    // Acquire the regular view first so restoring it never restarts the stream.
    if let Some(thread) = reserved {
        close_thread(app, &thread);
    }
    if !changed {
        return;
    }
    let known = next.as_ref().and_then(|thread| app.get::<Store>().thread(thread));
    let settled = known.is_some_and(|thread| thread.is_settled());
    // A visit does not reach a machine that is away, and is made up for when it is back.
    let visited = known
        .filter(|_| next.as_ref().is_some_and(|it| app.environments.contains_key(&it.environment)));
    let open = Open {
        present: known.is_some(),
        visited: visited.and_then(|thread| thread.latest_run_completed_at),
        thread: next.clone(),
    };
    let present = open.present;
    let before = std::mem::replace(&mut app.get_mut::<Sidebar>().open, open);
    if let Some(thread) = before.thread {
        close_thread(app, &thread);
    }
    let Some(thread) = next else { return };
    if present {
        visit(app, tx, &thread, true, None, quiet);
    }
    // Another profile comes back scrolled as it was left.
    if t3_profiles::is_changing(app) {
        return;
    }
    // Pressing a row it already shows moves nothing; one further away scrolls into view.
    tx.scroll_into_view_in(crate::pager::here(app), thread_key(&thread, settled));
}

/// Keeps the open thread read as it finishes, and leaves it when it is deleted.
pub fn follow_open_thread(app: &mut App, tx: &mut Tx, environment: &str) {
    reopen(app, tx, environment);
    let open = &app.get::<Sidebar>().open;
    let Some(thread) = open.thread.clone().filter(|it| &*it.environment == environment) else {
        return;
    };
    let (was_present, visited) = (open.present, open.visited);
    let store = app.get::<Store>();
    if store.thread(&thread).is_none() {
        if was_present && store.shell(environment).is_none_or(|shell| shell.is_loaded()) {
            app.emit(tx, Navigate(Route::Home));
        }
        return;
    }
    if let Some(there) = moved_to(app) {
        return app.emit(tx, Navigate(Route::Thread(there)));
    }
    let store = app.get::<Store>();
    let Some(shell) = store.thread(&thread) else { return };
    let (completed, unread) = (shell.latest_run_completed_at, shell.is_unread());
    let open = &mut app.get_mut::<Sidebar>().open;
    open.present = true;
    if !app.environments.contains_key(environment) {
        return;
    }
    app.get_mut::<Sidebar>().open.visited = completed;
    // Marking it unread by hand changes no run, so that stays.
    if unread && visited != completed {
        visit(app, tx, &thread, false, None, quiet);
    }
}

fn drafts(app: &App) -> Vec<t3_composer::Unsent> {
    if !t3_sidebar_chrome::search_query(app).is_empty()
        || t3_sidebar_chrome::recent_searches(app).is_some()
    {
        return Vec::new();
    }
    crate::drafts::listed(app)
}

/// Every thread in the sidebar from top to bottom: those that need the person, those not sent yet
/// and the rest.
fn stops(app: &App) -> Vec<ThreadRef> {
    let (list, drafts) = (state::list(app), drafts(app));
    let drafts = drafts.iter().map(|draft| &draft.thread);
    list.waiting().chain(drafts).chain(list.others()).cloned().collect()
}

/// The next or previous row as the list shows them, going round at the ends.
pub fn move_by(app: &mut App, tx: &mut Tx, forward: bool) {
    let stops = stops(app);
    let count = stops.len();
    if count == 0 {
        return;
    }
    let open = t3_composer::current(app);
    let current = stops.iter().position(|thread| Some(thread) == open.as_ref());
    let next = match (current, forward) {
        (None, true) => 0,
        (None, false) => count - 1,
        (Some(at), true) => (at + 1) % count,
        (Some(at), false) => (at + count - 1) % count,
    };
    let next = &stops[next];
    if t3_composer::is_unsent(app, next) {
        crate::select::clear(app);
        t3_composer::resume_draft(app, tx, next);
    } else {
        app.emit(tx, Navigate(Route::Thread(next.clone())));
    }
}

/// The threads where nothing moves until the person does something, on every connected machine
/// and in every project, the one that has waited longest first.
pub fn waiting_threads(app: &App) -> Vec<ThreadRef> {
    let store = app.get::<Store>();
    let bots = t3_bots::chat_threads(app);
    let connected =
        store.shells().filter(|(environment, _)| app.environments.contains_key(*environment));
    let mut waiting: Vec<(Timestamp, ThreadRef)> = connected
        .flat_map(|(environment, shell)| {
            let waits = shell.threads().filter(move |thread| {
                state::is_shown(store, thread) && shell.status(thread).needs_user()
            });
            waits.map(move |thread| {
                let id = ThreadRef { environment: environment.clone(), thread: thread.id.clone() };
                (thread.waiting_since(), id)
            })
        })
        .filter(|(_, thread)| !bots.contains(thread))
        .collect();
    waiting.sort_unstable();
    waiting.into_iter().map(|(_, thread)| thread).collect()
}

/// Goes round the threads that wait for the person, on from the one they are in.
pub fn go_to_waiting(app: &mut App, tx: &mut Tx) {
    let other_half = Split::thread(app).filter(|_| ChatPane::focused(tx) == ChatPane::Side);
    let here = other_half.or_else(|| open_thread_of(app)).cloned();
    let waiting = waiting_threads(app);
    let at = waiting.iter().position(|thread| Some(thread) == here.as_ref());
    let next = waiting.get(at.map_or(0, |at| (at + 1) % waiting.len()));
    let Some(next) = next.filter(|next| Some(*next) != here.as_ref()).cloned() else {
        let words = if at.is_some() {
            "No other agent is waiting for you"
        } else {
            "No agent is waiting for you"
        };
        let title = t(app, words, &[]);
        return t3_ui::toast(app, tx, t3_ui::Toast::info(title).key("next-waiting"));
    };
    let route = Route::Thread(next);
    match app.window_of(&route) {
        Some(window) => tx.focus_window(&**window),
        None => app.emit(tx, Navigate(route)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use t3_store::fixtures;

    #[test]
    fn a_thread_read_while_its_machine_is_away_is_still_to_be_marked_read() {
        let folder = std::env::temp_dir().join(format!("t3-navigate-{}", t3_store::new_id()));
        let (mut app, mut tx) = (App::default(), Tx::default());
        t3_store::register(&mut app);
        t3_prefs::register_in(&mut app, &folder);
        fixtures::fill(&mut app);
        let sidebar = Sidebar::load(&app);
        app.insert(sidebar);
        let thread =
            ThreadRef { environment: fixtures::ENVIRONMENT.into(), thread: "unread".into() };
        on_navigate(&mut app, &mut tx, &Route::Thread(thread));
        follow_open_thread(&mut app, &mut tx, fixtures::ENVIRONMENT);
        let open = &app.get::<Sidebar>().open;
        assert!(open.present && open.visited.is_none());
        drop(app);
        let _ = std::fs::remove_dir_all(folder);
    }
}

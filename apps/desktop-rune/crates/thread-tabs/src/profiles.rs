//! Every profile has its own tabs. Those of the one the person is in are the live ones, saved as
//! they always were, and the others wait here.

use std::collections::HashMap;

use rune::Tx;
use serde::{Deserialize, Serialize};
use t3_core::intent::Navigate;
use t3_core::{App, Route, ThreadRef};
use t3_prefs::{client, ui_state};
use t3_profiles::{At, ProfileChanged, ProfilesEdited};
use t3_store::Store;

use crate::state::Tabs;
use crate::{Saved, ThreadTabs, is_on, show, show_split, tabs};

const AWAY: &str = "threadTabs.profiles";

#[derive(Default)]
struct Place {
    tabs: Tabs,
    closed: Vec<(ThreadRef, usize)>,
    recent: Vec<ThreadRef>,
}

#[derive(Default)]
pub struct Away(HashMap<At, Place>);

#[derive(Serialize, Deserialize)]
struct SavedPlace {
    /// None for All projects.
    profile: Option<String>,
    #[serde(default)]
    active: Option<usize>,
    #[serde(flatten)]
    tabs: Saved,
}

impl Away {
    pub fn load(app: &App) -> Self {
        // One that cannot be read takes no other with it.
        let all: Vec<serde_json::Value> = ui_state::get(app, AWAY).unwrap_or_default();
        let all = all.into_iter().filter_map(|it| serde_json::from_value::<SavedPlace>(it).ok());
        let places = all.map(|saved| {
            let mut tabs = saved.tabs.tabs();
            tabs.active = saved.active.and_then(|at| tabs.open.get(at)).cloned();
            (saved.profile.map(Into::into), Place { tabs, ..Place::default() })
        });
        Self(places.collect())
    }
}

pub fn register(app: &mut App) {
    app.on::<ProfileChanged>(changed);
    app.on::<ProfilesEdited>(|app, _, _| save(app));
}

/// Tabs of a deleted profile are kept until the app closes, for Undo.
fn save(app: &mut App) {
    let away = &app.get::<ThreadTabs>().away.0;
    let places = away.iter().filter(|(at, _)| t3_profiles::exists(app, at));
    let places: Vec<SavedPlace> = places
        .map(|(at, place)| SavedPlace {
            profile: at.as_ref().map(ToString::to_string),
            active: place.tabs.active.as_ref().and_then(|active| place.tabs.index(active)),
            tabs: Saved::of(&place.tabs),
        })
        .collect();
    if places.is_empty() {
        return ui_state::remove(app, AWAY);
    }
    ui_state::set(app, AWAY, &places);
}

/// Changes the tabs of every profile the person is not in.
pub fn everywhere(app: &mut App, change: impl Fn(&mut Tabs)) {
    let away = &mut app.get_mut::<ThreadTabs>().away.0;
    if !away.is_empty() {
        away.values_mut().for_each(|place| change(&mut place.tabs));
        save(app);
    }
}

/// A thread without a tab here may belong to another profile, which then comes with it.
pub fn bring(app: &mut App, tx: &mut Tx, route: &Route) {
    if let Route::Thread(thread) = route
        && is_on(app)
        && tabs(app).index(thread).is_none()
    {
        t3_profiles::follow_thread(app, tx, thread);
    }
}

/// Whether the thread of a tab that waited is still there to open.
fn is_there(app: &App, thread: &ThreadRef) -> bool {
    let store = app.get::<Store>();
    let loaded =
        store.shell(&thread.environment).is_some_and(|it| it.is_loaded() && !it.is_stale());
    !loaded
        || store.thread(thread).is_some_and(|it| !it.is_archived())
        || t3_composer::is_unsent(app, thread)
}

fn changed(app: &mut App, tx: &mut Tx, change: &ProfileChanged) {
    let state = app.get_mut::<ThreadTabs>();
    let mut next = state.away.0.remove(&change.to).unwrap_or_default();
    let left = Place {
        tabs: std::mem::take(&mut state.tabs),
        closed: std::mem::take(&mut state.closed),
        recent: std::mem::take(&mut state.recent),
    };
    state.away.0.insert(change.from.clone(), left);
    // What was closed there cannot come back here.
    state.undo = None;
    // The switch may have been turned since they were on screen.
    let share = app.get::<ThreadTabs>().share;
    next.tabs.set_in_panes(client::settings(app).thread_panes_enabled, share);
    let open = next.tabs.open.iter();
    let gone: Vec<ThreadRef> = open.filter(|tab| !is_there(app, tab)).cloned().collect();
    next.tabs.close(&gone);
    let active = next.tabs.active.clone().or_else(|| next.tabs.open.first().cloned());
    let saved = Saved::of(&next.tabs);
    let state = app.get_mut::<ThreadTabs>();
    state.listed.extend(next.tabs.open.iter().cloned());
    (state.tabs, state.closed, state.recent) = (next.tabs, next.closed, next.recent);
    ui_state::set(app, crate::SAVED, &saved);
    save(app);
    tx.animated();
    if change.opening {
        return;
    }
    match active {
        Some(thread) => show(app, tx, &thread),
        None => begin(app, tx, &change.to),
    }
    show_split(app, tx);
}

/// A profile without tabs starts with a new thread in its first project.
fn begin(app: &mut App, tx: &mut Tx, at: &At) {
    let scope = t3_profiles::scope_of(app, at);
    let first = scope.pickable().flat_map(|group| &group.members);
    let first = first.map(|it| (it.environment.clone(), it.project.id.clone()));
    let first =
        first.into_iter().find(|(environment, _)| app.environments.contains_key(environment));
    match first {
        Some((environment, project)) => crate::begin(app, tx, &environment, &project, None),
        None => app.emit(tx, Navigate(Route::Home)),
    }
}

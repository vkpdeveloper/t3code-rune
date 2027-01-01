//! Profiles: a name, an icon and the projects somebody put together. The sidebar shows the
//! projects of one profile at a time, and every profile has its own open tabs. Without any, or on
//! All projects, the sidebar shows everything, as it always did.
//!
//! Nothing here needs a server. Profiles are kept on this computer.

mod faces;
mod marks;
mod push;
mod saved;
mod sheet;
mod title;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rune::Tx;
use serde_json::Value;
use t3_core::intent::Disconnected;
use t3_core::{App, EnvironmentId, Slot, ThreadRef};
use t3_prefs::{keys, t, ui_state};
use t3_sidebar_chrome::{self as chrome, ProjectGroup, Scope};
use t3_store::{Id, ShellChanged, Store};
use t3_ui::{Toast, toast};

pub use marks::{marks, waiting_in};
pub use push::{Act, Event as HandEvent, Hand};
pub use saved::Profile;
pub use sheet::{edit, is_open as is_making, make};
pub use title::{drop_rename, title};

const SAVED: &str = "profiles";

/// A profile, or None for All projects.
pub type At = Option<Id>;

/// The person is in another profile now. Sent after it happened.
pub struct ProfileChanged {
    pub from: At,
    pub to: At,
    /// A thread of the new profile is on its way to the screen, so nothing else should open.
    pub opening: bool,
}

/// Profiles were added, changed, moved or deleted.
pub struct ProfilesEdited;

#[derive(Default)]
pub(crate) struct Profiles {
    list: Vec<Profile>,
    unread: Vec<Value>,
    current: At,
    /// A switch is being told to everyone, and the new tabs open.
    changing: bool,
    /// Counts edits, for what is kept between frames.
    edits: u64,
    sheet: Option<sheet::Sheet>,
    lift: Option<marks::Lift>,
    rename: Option<title::Rename>,
    /// The profile whose menu was last open, and the control it was opened on.
    menu: Option<(Id, String)>,
    /// The project filter each profile had when it was left.
    filters: HashMap<At, Vec<String>>,
    /// The checkout of every project, per machine, since it was last connected.
    known: HashMap<EnvironmentId, HashMap<Id, String>>,
    scopes: RefCell<HashMap<At, Kept>>,
    /// Where the sidebar ends, 0 while it is hidden. The sheet opens beside it.
    side: Cell<f32>,
}

struct Kept {
    whole: Rc<Scope>,
    edits: u64,
    scope: Rc<Scope>,
}

pub fn register(app: &mut App) {
    let saved = saved::Saved::read(ui_state::get(app, SAVED));
    app.insert(Profiles {
        list: saved.list,
        unread: saved.unread,
        current: saved.current,
        ..Profiles::default()
    });
    offer(app);
    app.fill(Slot::Overlay("profiles"), sheet::overlay);
    app.on::<ShellChanged>(|app, tx, ShellChanged(environment)| look(app, tx, environment));
    app.on::<Disconnected>(|app, _, Disconnected(environment)| {
        app.get_mut::<Profiles>().known.remove(environment);
    });
    app.command("profile.new", |app, tx| {
        if !tx.key_repeat() {
            make(app, tx);
        }
    });
    app.command("profile.all", |app, tx| go(app, tx, None));
    app.command("profile.next", |app, tx| step(app, tx, 1));
    app.command("profile.previous", |app, tx| step(app, tx, -1));
    app.command("profile.jump.1", |app, tx| jump(app, tx, 0));
    app.command("profile.jump.2", |app, tx| jump(app, tx, 1));
    app.command("profile.jump.3", |app, tx| jump(app, tx, 2));
    app.command("profile.jump.4", |app, tx| jump(app, tx, 3));
    app.command("profile.jump.5", |app, tx| jump(app, tx, 4));
    app.command("profile.jump.6", |app, tx| jump(app, tx, 5));
    app.command("profile.jump.7", |app, tx| jump(app, tx, 6));
    app.command("profile.jump.8", |app, tx| jump(app, tx, 7));
    app.command("profile.jump.9", |app, tx| jump(app, tx, 8));
    // Without profiles these keys go where they always went.
    for command in JUMPS.into_iter().chain(["profile.all", "profile.next", "profile.previous"]) {
        keys::only_when(app, command, |app, _| has_any(app) && app.window().is_none());
    }
}

const JUMPS: [&str; 9] = [
    "profile.jump.1",
    "profile.jump.2",
    "profile.jump.3",
    "profile.jump.4",
    "profile.jump.5",
    "profile.jump.6",
    "profile.jump.7",
    "profile.jump.8",
    "profile.jump.9",
];

pub(crate) fn state(app: &App) -> &Profiles {
    app.get::<Profiles>()
}

pub fn has_any(app: &App) -> bool {
    app.try_get::<Profiles>().is_some_and(|state| !state.list.is_empty())
}

/// The profile the person is in.
pub fn current(app: &App) -> At {
    app.try_get::<Profiles>()?.current.clone()
}

/// The profile the sidebar shows. One that is being made shows there before it is created.
pub fn on_sidebar(app: &App) -> At {
    let state = app.try_get::<Profiles>()?;
    state.sheet.as_ref().map_or_else(|| state.current.clone(), |sheet| Some(sheet.id.clone()))
}

/// Whether a page that opens now comes with its profile, so the list stays as it was left.
pub fn is_changing(app: &App) -> bool {
    app.try_get::<Profiles>().is_some_and(|state| state.changing)
}

pub fn exists(app: &App, at: &At) -> bool {
    at.as_ref().is_none_or(|id| find(app, id).is_some())
}

pub(crate) fn find<'a>(app: &'a App, id: &str) -> Option<&'a Profile> {
    state(app).list.iter().find(|profile| &*profile.id == id)
}

/// What the sidebar shows: the filter, and the projects of the profile on it.
pub fn scope(app: &App) -> Rc<Scope> {
    scope_of(app, &on_sidebar(app))
}

/// What the sidebar would show in a profile. The same one until something in it changes.
pub fn scope_of(app: &App, at: &At) -> Rc<Scope> {
    let whole = chrome::scope(app);
    let Some(profile) = at.as_ref().and_then(|id| find(app, id)) else { return whole };
    let state = state(app);
    if let Some(kept) = state.scopes.borrow().get(at)
        && Rc::ptr_eq(&kept.whole, &whole)
        && kept.edits == state.edits
    {
        return kept.scope.clone();
    }
    let scope = Rc::new(whole.within(&profile.projects.iter().cloned().collect()));
    let kept = Kept { whole, edits: state.edits, scope: scope.clone() };
    state.scopes.borrow_mut().insert(at.clone(), kept);
    scope
}

/// Whether the person sees the threads of this project where they are.
pub fn holds(app: &App, at: &At, environment: &str, project: &str) -> bool {
    let Some(id) = at else { return true };
    let whole = chrome::scope(app);
    let Some(group) = whole.group_of(environment, project) else { return true };
    find(app, id).is_none_or(|profile| holds_group(profile, group))
}

pub(crate) fn holds_group(profile: &Profile, group: &ProjectGroup) -> bool {
    group.members.iter().any(|member| profile.projects.contains(&member.key))
}

/// Goes to a profile that has this thread, or to All projects, unless it is in this one. Call
/// before opening a thread that has no tab here.
pub fn follow_thread(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    if current(app).is_none() {
        return;
    }
    let Some(project) = app.get::<Store>().thread(thread).map(|it| it.project_id.clone()) else {
        return;
    };
    let has = |at: &At| holds(app, at, &thread.environment, &project);
    if has(&current(app)) {
        return;
    }
    let ids = state(app).list.iter().map(|profile| Some(profile.id.clone()));
    let to = ids.into_iter().find(has).flatten();
    change(app, tx, to, true);
}

/// The profile beside this one, as the marks show them. None at the ends.
pub fn beside(app: &App, way: i32) -> Option<At> {
    let list = &state(app).list;
    let here = place(list, &current(app)) as i32 + way;
    match here {
        0 => Some(None),
        _ => Some(Some(list.get(usize::try_from(here - 1).ok()?)?.id.clone())),
    }
}

/// 0 for All projects, which always comes first.
fn place(list: &[Profile], at: &At) -> usize {
    let found = list.iter().position(|profile| Some(&profile.id) == at.as_ref());
    found.map_or(0, |found| found + 1)
}

/// Which way `to` lies from `from`: -1 or 1.
pub fn way(app: &App, from: &At, to: &At) -> i32 {
    let list = &state(app).list;
    if place(list, to) < place(list, from) { -1 } else { 1 }
}

fn jump(app: &mut App, tx: &mut Tx, index: usize) {
    if let Some(profile) = state(app).list.get(index) {
        let to = Some(profile.id.clone());
        go(app, tx, to);
    }
}

/// A key at either end does nothing.
fn step(app: &mut App, tx: &mut Tx, way: i32) {
    if let Some(to) = beside(app, way) {
        go(app, tx, to);
    }
}

/// Goes to a profile the person chose.
pub fn go(app: &mut App, tx: &mut Tx, to: At) {
    if sheet::is_open(app) {
        sheet::dismiss(app, tx);
    }
    change(app, tx, to, false);
}

fn change(app: &mut App, tx: &mut Tx, to: At, opening: bool) {
    if !exists(app, &to) || to == current(app) || app.window().is_some() {
        return;
    }
    title::drop_rename(app);
    let filter = chrome::scope(app).selected.clone();
    let state = app.get_mut::<Profiles>();
    let from = std::mem::replace(&mut state.current, to.clone());
    state.filters.insert(from.clone(), filter.clone());
    let theirs = state.filters.remove(&to).unwrap_or_default();
    save(app);
    offer(app);
    if theirs != filter {
        chrome::set_scope(app, tx, theirs);
    }
    tx.animated();
    app.get_mut::<Profiles>().changing = true;
    app.emit(tx, ProfileChanged { from, to, opening });
    app.get_mut::<Profiles>().changing = false;
}

fn save(app: &mut App) {
    let state = state(app);
    // One that is still being made is not a profile yet.
    let draft = state.sheet.as_ref().filter(|sheet| sheet.draft).map(|sheet| &sheet.id);
    let list: Vec<&Profile> =
        state.list.iter().filter(|profile| Some(&profile.id) != draft).collect();
    if list.is_empty() && state.unread.is_empty() {
        return ui_state::remove(app, SAVED);
    }
    let value = saved::Saved::write(&list, state.current.as_ref(), &state.unread);
    ui_state::set(app, SAVED, &value);
}

/// The filter menu only offers what the profile has.
fn offer(app: &mut App) {
    let inside = on_sidebar(app);
    let inside = inside.and_then(|id| find(app, &id).map(|it| it.projects.iter().cloned()));
    let inside: Option<HashSet<String>> = inside.map(Iterator::collect);
    chrome::offer_only(app, inside);
}

/// Every change to the profiles goes through here, so it is saved and seen.
pub(crate) fn edit_list(app: &mut App, tx: &mut Tx, change: impl FnOnce(&mut Vec<Profile>)) {
    let state = app.get_mut::<Profiles>();
    change(&mut state.list);
    state.edits += 1;
    save(app);
    offer(app);
    tx.animated();
    app.emit(tx, ProfilesEdited);
}

pub(crate) fn edit_one(app: &mut App, tx: &mut Tx, id: &str, change: impl FnOnce(&mut Profile)) {
    edit_list(app, tx, |list| {
        if let Some(profile) = list.iter_mut().find(|profile| &*profile.id == id) {
            change(profile);
        }
    });
}

/// Puts every checkout of a project in a profile, or takes them all out.
pub(crate) fn put(profile: &mut Profile, group: &ProjectGroup, inside: bool) {
    profile.projects.retain(|key| group.members.iter().all(|member| member.key != *key));
    if inside {
        profile.projects.extend(group.members.iter().map(|member| member.key.clone()));
    }
}

/// Puts a project in the profile the person is in, and offers to take it out again.
pub fn join(app: &mut App, tx: &mut Tx, environment: &str, project: &str) {
    let Some(id) = current(app) else { return };
    let scope = chrome::scope(app);
    let Some(group) = scope.group_of(environment, project).cloned() else { return };
    let Some(before) = find(app, &id).map(|profile| profile.projects.clone()) else { return };
    edit_one(app, tx, &id, |profile| put(profile, &group, true));
    say_joined(app, tx, id, before, &group.title);
}

fn say_joined(app: &mut App, tx: &mut Tx, id: Id, before: Vec<String>, project: &str) {
    let Some(profile) = find(app, &id) else { return };
    let words = [("project", project.into()), ("profile", profile.name.as_str().into())];
    let title = t(app, "Added {project} to {profile}", &words);
    let undo = move |app: &mut App, tx: &mut Tx| {
        edit_one(app, tx, &id, |profile| profile.projects.clone_from(&before));
    };
    let notice = Toast::info(title).key("profile-joined").action(t(app, "Undo", &[]), undo);
    toast(app, tx, notice);
}

/// Notices projects that are new on a machine that was connected already, and ones that moved.
fn look(app: &mut App, tx: &mut Tx, environment: &EnvironmentId) {
    let Some(shell) = app.get::<Store>().shell(environment) else { return };
    if !shell.is_loaded() || shell.is_stale() {
        return;
    }
    let now: HashMap<Id, String> = shell
        .projects()
        .map(|it| (it.id.clone(), chrome::checkout_key(environment, &it.workspace_root)))
        .collect();
    let Some(before) = app.get::<Profiles>().known.get(environment) else {
        app.get_mut::<Profiles>().known.insert(environment.clone(), now);
        return;
    };
    if *before == now {
        return;
    }
    let (mut new, mut moved) = (Vec::new(), Vec::new());
    for (id, key) in &now {
        match before.get(id) {
            Some(old) if old != key => moved.push((old.clone(), key.clone())),
            None => new.push((id.clone(), key.clone())),
            _ => {}
        }
    }
    app.get_mut::<Profiles>().known.insert(environment.clone(), now);
    if !moved.is_empty() && has_any(app) {
        edit_list(app, tx, |list| {
            for key in list.iter_mut().flat_map(|profile| &mut profile.projects) {
                if let Some((_, new)) = moved.iter().find(|(old, _)| old == key) {
                    key.clone_from(new);
                }
            }
        });
    }
    let Some(id) = current(app) else { return };
    let Some(before) = find(app, &id).map(|profile| profile.projects.clone()) else { return };
    new.retain(|(_, key)| !before.contains(key));
    let Some((first, _)) = new.first() else { return };
    let name = app.get::<Store>().project(environment, first).map(|it| it.title.clone());
    edit_one(app, tx, &id, |profile| {
        profile.projects.extend(new.iter().map(|(_, key)| key.clone()));
    });
    say_joined(app, tx, id, before, &name.unwrap_or_default());
}

/// Copies a profile, without its tabs, and lets the person name it.
pub(crate) fn duplicate(app: &mut App, tx: &mut Tx, id: &str) {
    let Some(profile) = find(app, id).cloned() else { return };
    let name = t(app, "{name} copy", &[("name", profile.name.as_str().into())]);
    let copy = Profile {
        id: t3_store::new_id(),
        name,
        color: sheet::free_color(&state(app).list).unwrap_or(profile.color),
        ..profile
    };
    let new = copy.id.clone();
    edit_list(app, tx, |list| {
        let at = list.iter().position(|it| &*it.id == id).map_or(list.len(), |at| at + 1);
        list.insert(at, copy);
    });
    go(app, tx, Some(new.clone()));
    title::rename(app, tx, &new);
}

/// Deletes a profile. Its projects and threads stay, and Undo brings it back as it was.
pub(crate) fn delete(app: &mut App, tx: &mut Tx, id: &str) {
    let list = &state(app).list;
    let Some(at) = list.iter().position(|profile| &*profile.id == id) else { return };
    let profile = list[at].clone();
    let was_here = current(app).as_deref() == Some(id);
    if was_here {
        let next = list.get(at + 1).or_else(|| at.checked_sub(1).and_then(|at| list.get(at)));
        let next = next.map(|next| next.id.clone());
        go(app, tx, next);
    }
    edit_list(app, tx, |list| list.retain(|known| known.id != profile.id));
    let name = [("name", profile.name.as_str().into())];
    let title = t(app, "{name} deleted", &name);
    let body = t(app, "Its projects and threads stay.", &[]);
    let undo = move |app: &mut App, tx: &mut Tx| {
        let back = profile.clone();
        let to = Some(back.id.clone());
        edit_list(app, tx, |list| {
            if list.iter().all(|known| known.id != back.id) {
                list.insert(at.min(list.len()), back);
            }
        });
        if was_here {
            go(app, tx, to);
        }
    };
    let notice = Toast::info(title).description(body).key("profile-deleted");
    toast(app, tx, notice.action(t(app, "Undo", &[]), undo));
}

#[cfg(test)]
mod tests;

//! Each thread you open gets its own tab above the conversation.
//!
//! Two tabs can share a split view. Going to either shows both, and going to another tab leaves
//! them together for later.

mod panes;
mod profiles;
mod split;
mod state;
#[cfg(test)]
mod tests;
mod tree;
mod view;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use rune::Tx;
use serde::{Deserialize, Serialize};
use t3_branch::DraftMoved;
use t3_composer::NewThreadShown;
use t3_core::intent::{Navigate, NewTab};
use t3_core::{App, ChatPane, EnvironmentId, Route, Split, ThreadRef};
use t3_prefs::{client, keys, ui_state};
use t3_sidebar::PageDrop;
use t3_sidebar_row::{Leaving, OpenBehind, OpenBeside};
use t3_store::{Id, ShellChanged, Store, Timestamp, quiet, visit};

pub use split::page;
use state::{Panes, Tabs};
use tree::{Side, Tree};
pub use view::{HEIGHT, header, strip};

const SAVED: &str = "threadTabs";
/// How many closed tabs can be opened again.
const MOST_CLOSED: usize = 25;
/// How long the strip offers to take a close back.
const OFFERED: Duration = Duration::from_secs(5);

#[derive(Default)]
struct ThreadTabs {
    tabs: Tabs,
    /// With the place each had, the last closed at the end.
    closed: Vec<(ThreadRef, usize)>,
    undo: Option<Undo>,
    /// Counts offers, so only the last one's timer ends it.
    offers: u64,
    /// Threads a server has listed, so one that is deleted can be told from one that is starting.
    listed: HashSet<ThreadRef>,
    /// Tabs in the order they were on screen, the latest first.
    recent: Vec<ThreadRef>,
    strip: view::Strip,
    /// The tabs of the profiles the person is not in.
    away: profiles::Away,
    /// The left half's share of a split view.
    share: f32,
    /// The finished run each thread beside the page's own was last marked visited for.
    visited: HashMap<ThreadRef, Option<Timestamp>>,
}

/// What the last close by hand took away.
struct Undo {
    before: Tabs,
    closed: Vec<ThreadRef>,
    /// The thread that was on screen, when it was one of them.
    shown: Option<ThreadRef>,
    /// The new thread that took the place of the last tab.
    filler: Option<ThreadRef>,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    open: Vec<(EnvironmentId, Id)>,
    #[serde(default)]
    pairs: Vec<[(EnvironmentId, Id); 2]>,
    #[serde(default)]
    pinned: Vec<(EnvironmentId, Id)>,
    /// Tabs with threads in rows and columns. The first two of each are among the pairs as well.
    #[serde(default)]
    panes: Vec<SavedPanes>,
}

#[derive(Serialize, Deserialize)]
struct SavedPanes {
    tree: Tree<(EnvironmentId, Id)>,
    front: (EnvironmentId, Id),
    #[serde(default)]
    filled: bool,
}

impl Saved {
    fn of(tabs: &Tabs) -> Self {
        let name = |thread: &ThreadRef| (thread.environment.clone(), thread.thread.clone());
        // With panes on there are no pairs, but whoever reads this without them needs some.
        let first = if tabs.in_panes { tabs.first_two() } else { tabs.pairs.clone() };
        let panes = tabs.panes.iter().map(|panes| SavedPanes {
            tree: panes.tree.map(&mut { name }),
            front: name(&panes.front),
            filled: panes.filled,
        });
        Self {
            open: tabs.open.iter().map(name).collect(),
            pairs: first.iter().map(|pair| pair.each_ref().map(name)).collect(),
            pinned: tabs.pinned.iter().map(name).collect(),
            panes: panes.collect(),
        }
    }

    /// Without panes, until [`Tabs::set_in_panes`] says otherwise.
    fn tabs(self) -> Tabs {
        let thread = |(environment, thread)| ThreadRef { environment, thread };
        let open = self.open.into_iter().map(thread).collect();
        let pairs = self.pairs.into_iter().map(|pair| pair.map(thread)).collect();
        let pinned = self.pinned.into_iter().map(thread).collect();
        let panes = self.panes.into_iter().map(|SavedPanes { tree, front, filled }| Panes {
            tree: tree.map(&mut |it| thread(it.clone())),
            front: thread(front),
            filled,
        });
        Tabs { open, active: None, pairs, pinned, panes: panes.collect(), in_panes: false }
    }
}

pub fn register(app: &mut App) {
    let saved: Saved = ui_state::get(app, SAVED).unwrap_or_default();
    let mut tabs = saved.tabs();
    let listed = tabs.open.iter().cloned().collect();
    let share = ui_state::get(app, split::SHARE).unwrap_or(0.5);
    tabs.set_in_panes(client::settings(app).thread_panes_enabled, share);
    let away = profiles::Away::load(app);
    app.insert(ThreadTabs { tabs, listed, share, away, ..ThreadTabs::default() });
    app.insert_per_window::<Split>();
    app.insert(PageDrop { hold: view::hold_thread, drop: view::drop_thread });

    profiles::register(app);
    app.on::<Navigate>(|app, tx, Navigate(route)| {
        profiles::bring(app, tx, route);
        follow(app, tx);
    });
    app.on::<NewThreadShown>(|app, tx, _| follow(app, tx));
    app.on::<ShellChanged>(|app, tx, ShellChanged(environment)| {
        close_deleted(app, tx, environment);
        follow(app, tx);
        read_other_half(app, tx, environment);
    });
    app.on::<client::ClientSettingsChanged>(|app, tx, _| {
        let on = client::settings(app).thread_panes_enabled;
        let share = app.get::<ThreadTabs>().share;
        update(app, tx, |tabs| tabs.set_in_panes(on, share));
    });
    app.on::<DraftMoved>(|app, tx, moved| {
        update(app, tx, |tabs| tabs.rename(&moved.from, &moved.to));
        profiles::everywhere(app, |tabs| tabs.rename(&moved.from, &moved.to));
    });
    app.on::<Leaving>(|app, tx, Leaving(threads)| {
        leave(app, tx, threads);
        profiles::everywhere(app, |tabs| tabs.close(threads));
    });
    app.on::<OpenBehind>(|app, tx, OpenBehind(thread)| {
        if is_on(app) {
            update(app, tx, |tabs| tabs.add(thread, None));
        }
    });
    app.on::<OpenBeside>(|app, tx, OpenBeside(thread)| {
        if is_on(app) {
            split(app, tx, thread, true);
        }
    });
    app.on::<NewTab>(|app, tx, NewTab { environment, project }| {
        if is_on(app) {
            begin(app, tx, environment, project, None);
        } else {
            t3_composer::new_thread(app, tx, environment, project);
        }
    });

    app.insert(t3_right_panel::ButtonAbove(view::has_tools));
    app.insert(t3_bots::ToolsAbove(view::has_tools));
    keys::when(app, "threadTabs", |app, _| is_on(app));
    app.command("tabs.new", new_tab);
    app.command("tabs.newIn", t3_palette::open_new_tab_in);
    app.command("tabs.close", |app, tx| {
        // Holding the key would otherwise close them all.
        if !tx.focus_within("sidebar")
            && let Some(thread) = focused(app, tx).filter(|_| !tx.key_repeat())
        {
            close_by_hand(app, tx, &[thread]);
        }
    });
    app.command("tabs.reopen", reopen);
    app.command("tabs.next", |app, tx| step(app, tx, true));
    app.command("tabs.previous", |app, tx| step(app, tx, false));
    app.command("tabs.split", toggle_split);
    app.command("tabs.pin", |app, tx| {
        if let Some(thread) = focused(app, tx).filter(|_| !tx.key_repeat()) {
            toggle_pinned(app, tx, &thread);
        }
    });
    // Rune remembers the last live control per landmark, including in split chats.
    app.command("workspace.focusNext", |app, tx| keys::cycle_area(app, tx, false));
    app.command("workspace.focusPrevious", |app, tx| keys::cycle_area(app, tx, true));
    app.command("tabs.focusLeft", |app, tx| focus_side(app, tx, false));
    app.command("tabs.focusRight", |app, tx| focus_side(app, tx, true));
    app.command("tabs.moveLeft", |app, tx| move_side(app, tx, false));
    app.command("tabs.moveRight", |app, tx| move_side(app, tx, true));
    app.command("tabs.focusUp", |app, tx| focus_pane_on(app, tx, Side::Above));
    app.command("tabs.focusDown", |app, tx| focus_pane_on(app, tx, Side::Below));
    app.command("tabs.moveUp", |app, tx| move_pane(app, tx, Side::Above));
    app.command("tabs.moveDown", |app, tx| move_pane(app, tx, Side::Below));
    app.command("tabs.fillPane", |app, tx| {
        if let Some(thread) = focused(app, tx).filter(|_| !tx.key_repeat()) {
            panes::fill(app, tx, &thread);
        }
    });
    keys::only_when(app, "tabs.fillPane", |app, _| has_panes(app));
    keys::when(app, "paneAbove", |app, tx| pane_on(app, tx, Side::Above).is_some());
    keys::when(app, "paneBelow", |app, tx| pane_on(app, tx, Side::Below).is_some());
    keys::when(app, "overviewEnabled", |app, _| client::settings(app).overview_enabled);
    for command in ["tabs.focusLeft", "tabs.focusRight"] {
        keys::only_when(app, command, |app, _| can_cycle(app));
    }
    for command in ["tabs.moveLeft", "tabs.moveRight"] {
        keys::only_when(app, command, |app, _| Split::thread(app).is_some());
    }
    app.command("tabs.jump.1", |app, tx| jump(app, tx, 0));
    app.command("tabs.jump.2", |app, tx| jump(app, tx, 1));
    app.command("tabs.jump.3", |app, tx| jump(app, tx, 2));
    app.command("tabs.jump.4", |app, tx| jump(app, tx, 3));
    app.command("tabs.jump.5", |app, tx| jump(app, tx, 4));
    app.command("tabs.jump.6", |app, tx| jump(app, tx, 5));
    app.command("tabs.jump.7", |app, tx| jump(app, tx, 6));
    app.command("tabs.jump.8", |app, tx| jump(app, tx, 7));
    // As in a browser, the last one however many there are.
    app.command("tabs.jump.9", |app, tx| jump(app, tx, usize::MAX));
}

/// Another window is on one thread, so only the main one has tabs.
fn is_on(app: &App) -> bool {
    app.window().is_none()
}

fn tabs(app: &App) -> &Tabs {
    &app.get::<ThreadTabs>().tabs
}

/// Whether the tab on screen has several threads in panes.
fn has_panes(app: &App) -> bool {
    shown(app).is_some_and(|here| tabs(app).panes_of(&here).is_some())
}

/// The thread on screen, which has a tab.
fn shown(app: &App) -> Option<ThreadRef> {
    t3_composer::current(app).filter(|thread| tabs(app).index(thread).is_some())
}

/// The thread the keyboard is in, in either half.
fn focused(app: &App, tx: &Tx) -> Option<ThreadRef> {
    let other = Split::in_pane(app, ChatPane::focused(tx));
    other.cloned().or_else(|| shown(app))
}

/// Shows the other half of the thread on screen beside it, or nothing.
fn show_split(app: &mut App, tx: &mut Tx) {
    let here = t3_composer::current(app).filter(|_| is_on(app));
    let pair = here.as_ref().and_then(|here| tabs(app).partner(here));
    let other = pair.map(|(thread, _)| thread.clone());
    let other_is_right = pair.is_some_and(|(_, right)| right);
    let mut wanted: Vec<ThreadRef> = other.into_iter().collect();
    if let Some(panes) = here.as_ref().and_then(|here| tabs(app).panes_of(here)) {
        wanted =
            panes.tree.all().into_iter().filter(|it| Some(*it) != here.as_ref()).cloned().collect();
    }
    let in_panes = tabs(app).in_panes;
    let split = app.get_mut::<Split>();
    (split.other_is_right, split.in_panes) = (other_is_right, in_panes);
    // Each keeps its place while others come and go, so its conversation stays as it is.
    let [third, fourth] = split.more.clone();
    let before = [split.other.clone(), third, fourth];
    let mut places = before.clone().map(|it| it.filter(|thread| wanted.contains(thread)));
    wanted.retain(|thread| !before.iter().flatten().any(|it| it == thread));
    for (place, new) in places.iter_mut().filter(|place| place.is_none()).zip(&wanted) {
        *place = Some(new.clone());
    }
    if places == before {
        return;
    }
    // First, as marking one visited is news that leads back here.
    let [other, third, fourth] = places;
    (split.other, split.more) = (other, [third, fourth]);
    tx.animated();
    for thread in wanted {
        see(app, tx, &thread);
    }
}

/// Marks a thread that comes on screen beside the page's own as visited.
fn see(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let known = app.get::<Store>().thread(thread);
    if let Some(completed) = known.map(|thread| thread.latest_run_completed_at) {
        app.get_mut::<ThreadTabs>().visited.insert(thread.clone(), completed);
        visit(app, tx, thread, true, None, quiet);
    }
}

/// Keeps the thread in the other half read as it finishes. The sidebar does so for the page's own.
fn read_other_half(app: &mut App, tx: &mut Tx, environment: &EnvironmentId) {
    // Nobody sees them behind a thread that fills the window.
    let here = t3_composer::current(app);
    if here.and_then(|here| tabs(app).panes_of(&here)).is_some_and(|panes| panes.filled) {
        return;
    }
    let others = Split::others(app).filter(|it| it.environment == *environment);
    for other in others.cloned().collect::<Vec<_>>() {
        let Some(thread) = app.get::<Store>().thread(&other) else { continue };
        let (completed, unread) = (thread.latest_run_completed_at, thread.is_unread());
        let visited = app.get_mut::<ThreadTabs>().visited.insert(other.clone(), completed);
        // Marking it unread by hand finishes no run, so that stays.
        if unread && visited != Some(completed) {
            visit(app, tx, &other, false, None, quiet);
        }
    }
}

/// Every change goes through here, so it is saved and seen.
fn update(app: &mut App, tx: &mut Tx, change: impl FnOnce(&mut Tabs)) {
    let tabs = &mut app.get_mut::<ThreadTabs>().tabs;
    let before = tabs.clone();
    change(tabs);
    tabs.gather(None);
    if *tabs == before {
        return;
    }
    if let Some(active) = tabs.active.as_ref().filter(|_| tabs.active != before.active) {
        tx.scroll_into_view_in(view::STRIP, view::tab_key(active));
    }
    let moved_on = tabs.active != before.active;
    let (active, open) = (tabs.active.clone(), tabs.open.clone());
    let recent = &mut app.get_mut::<ThreadTabs>().recent;
    recent.retain(|tab| Some(tab) != active.as_ref() && open.contains(tab));
    recent.splice(0..0, active);
    let menu = app.get::<ThreadTabs>().strip.menu.as_ref();
    if moved_on || menu.is_some_and(|thread| !open.contains(thread)) {
        t3_ui::close(app, tx, view::MENU);
    }
    save(app);
    show_split(app, tx);
    tx.animated();
}

fn save(app: &mut App) {
    let saved = Saved::of(tabs(app));
    ui_state::set(app, SAVED, &saved);
}

/// Gives the thread on screen the active tab, and the other half of its split view a place.
fn follow(app: &mut App, tx: &mut Tx) {
    activate(app, tx);
    show_split(app, tx);
}

fn activate(app: &mut App, tx: &mut Tx) {
    // The page is empty for a moment before the thread of the last launch opens on it.
    if !is_on(app) || app.route == Route::Home && t3_sidebar::is_reopening(app) {
        return;
    }
    let Some(thread) = t3_composer::current(app) else { return };
    if tabs(app).active.as_ref() == Some(&thread) {
        return;
    }
    update(app, tx, |tabs| tabs.show(&thread));
}

fn show(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    if t3_composer::is_unsent(app, thread) {
        t3_composer::resume_draft(app, tx, thread);
    } else {
        app.emit(tx, Navigate(Route::Thread(thread.clone())));
    }
}

fn step(app: &mut App, tx: &mut Tx, forward: bool) {
    let from = focused(app, tx).or_else(|| tabs(app).active.clone());
    if let Some(next) = tabs(app).step(from.as_ref(), forward).cloned() {
        show(app, tx, &next);
    }
}

/// Counts the tabs in the row, not those in its menu.
fn jump(app: &mut App, tx: &mut Tx, index: usize) {
    let folded = app.get::<ThreadTabs>().strip.folded.borrow();
    let in_row = |tab: &&ThreadRef| !folded.contains(tab) && !tabs(app).is_behind(tab);
    let mut row = tabs(app).open.iter().filter(in_row);
    let tab = if index == usize::MAX { row.next_back() } else { row.nth(index) };
    let tab = tab.cloned();
    drop(folded);
    if let Some(tab) = tab {
        show(app, tx, &tab);
    }
}

/// Closes the split view the keyboard is in, keeping both tabs, or opens one with a new thread.
/// With panes on it adds a new thread while there is room.
fn toggle_split(app: &mut App, tx: &mut Tx) {
    let Some(thread) = focused(app, tx).filter(|_| !tx.key_repeat()) else { return };
    if tabs(app).partner(&thread).is_some() {
        separate(app, tx, &thread);
    } else {
        split_with_new(app, tx, &thread);
    }
}

/// Ends a split view and stays on `thread`.
fn separate(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    update(app, tx, |tabs| tabs.separate(thread));
    show(app, tx, thread);
}

/// Goes to a thread on screen in either half. Shortcuts and the tools above act on the page's own
/// thread, so the other half trades places with it and both stay where they are on screen.
fn focus_pane(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    if Split::holds(app, thread) {
        show(app, tx, thread);
    }
    // Read-only chats and pending approvals have no composer. Never focus an approval button.
    tx.focus(view::tab_key(thread), false);
    if t3_requests::waiting(app, thread) {
        t3_requests::focus_question(app, tx, thread);
    } else {
        t3_composer::focus(app, tx, thread);
    }
}

/// The thread on one side of the split view on screen.
fn on_side(app: &App, right: bool) -> Option<ThreadRef> {
    let here = shown(app)?;
    let (other, other_is_right) = tabs(app).partner(&here)?;
    Some(if other_is_right == right { other.clone() } else { here })
}

fn can_cycle(app: &App) -> bool {
    let Some(here) = shown(app) else { return false };
    if tabs(app).panes_of(&here).is_some() {
        return true;
    }
    if t3_right_panel::is_open_beside(app, &here) {
        return !t3_right_panel::covers_chats(app, &here);
    }
    let split = app.get::<Split>();
    split.other.is_some() && !split.collapsed.get()
}

/// The right panel is the last stop after the visible chats. Neither direction visits the sidebar.
fn focus_side(app: &mut App, tx: &mut Tx, right: bool) {
    if !can_cycle(app) {
        return;
    }
    let Some(here) = shown(app) else { return };
    if tabs(app).panes_of(&here).is_some() {
        return step_pane(app, tx, &here, right);
    }
    let split = app.get::<Split>();
    let other = split.other.as_ref().filter(|_| !split.collapsed.get());
    let target = if tx.focus_within(keys::RIGHT_PANEL) {
        // From the panel, forward wraps to the leftmost chat and back goes to the rightmost.
        other.filter(|_| split.other_is_right != right).cloned().unwrap_or(here)
    } else if let Some(other) = other
        && (split.other_is_right == right || !t3_right_panel::is_open_beside(app, &here))
    {
        other.clone()
    } else {
        return t3_right_panel::focus_panel(app, tx);
    };
    focus_pane(app, tx, &target);
}

/// To the pane on that side. Past the last one the others follow in order, above and below too,
/// with the right panel after them.
fn step_pane(app: &mut App, tx: &mut Tx, here: &ThreadRef, right: bool) {
    let all = tabs(app).together(here);
    let has_panel = t3_right_panel::is_open_beside(app, here);
    if tx.focus_within(keys::RIGHT_PANEL) {
        let target = if right { &all[0] } else { &all[all.len() - 1] };
        return focus_pane(app, tx, target);
    }
    if has_panel && t3_right_panel::covers_chats(app, here) {
        return;
    }
    let from = focused(app, tx).unwrap_or_else(|| here.clone());
    let side = if right { Side::Right } else { Side::Left };
    let at = all.iter().position(|it| *it == from).unwrap_or(0);
    let is_end = at == if right { all.len() - 1 } else { 0 };
    match panes::beside(app, &from, side) {
        Some(next) => focus_pane(app, tx, &next),
        None if is_end && has_panel => t3_right_panel::focus_panel(app, tx),
        None => {
            let next = (at + if right { 1 } else { all.len() - 1 }) % all.len();
            focus_pane(app, tx, &all[next]);
        }
    }
}

/// The pane above or below the one the keyboard is in.
fn pane_on(app: &App, tx: &Tx, side: Side) -> Option<ThreadRef> {
    panes::beside(app, &focused(app, tx)?, side)
}

fn focus_pane_on(app: &mut App, tx: &mut Tx, side: Side) {
    if let Some(next) = pane_on(app, tx, side) {
        focus_pane(app, tx, &next);
    }
}

/// Trades places with the pane on that side. The places keep their sizes.
fn move_pane(app: &mut App, tx: &mut Tx, side: Side) {
    let Some(thread) = focused(app, tx) else { return };
    let Some(other) = panes::beside(app, &thread, side) else { return };
    update(app, tx, |tabs| {
        if let Some(panes) = tabs.panes_mut(&thread) {
            panes.tree = panes.tree.swap(&thread, &other);
        }
    });
}

/// Moves the half the keyboard is in to a side, and the other half to the other.
fn move_side(app: &mut App, tx: &mut Tx, right: bool) {
    if tabs(app).in_panes {
        return move_pane(app, tx, if right { Side::Right } else { Side::Left });
    }
    if let Some(thread) = focused(app, tx).filter(|it| on_side(app, right).as_ref() != Some(it)) {
        swap(app, tx, &thread);
    }
}

/// Each keeps its width.
fn swap(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    update(app, tx, |tabs| tabs.swap(thread));
    let share = 1.0 - app.get::<ThreadTabs>().share;
    split::set_share(app, share, true);
}

fn toggle_pinned(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let pinned = !tabs(app).is_pinned(thread);
    update(app, tx, |tabs| tabs.set_pinned(thread, pinned));
}

/// Shows an open tab where an empty new thread is, which goes.
fn take_place(app: &mut App, tx: &mut Tx, blank: &ThreadRef, thread: &ThreadRef) {
    if let Some(panes) = tabs(app).panes_of(blank) {
        let tree = panes.tree.replace(blank, &Tree::One(thread.clone()));
        update(app, tx, |tabs| tabs.arrange(tree, blank, thread));
        show(app, tx, thread);
        return close(app, tx, std::slice::from_ref(blank));
    }
    let Some((other, is_right)) = tabs(app).partner(blank) else { return };
    let other = other.clone();
    let pair = [other.clone(), thread.clone()];
    let pair = if is_right { [thread.clone(), other.clone()] } else { pair };
    update(app, tx, |tabs| tabs.pair(pair, &other));
    show(app, tx, thread);
    close(app, tx, std::slice::from_ref(blank));
}

/// Puts a new thread, set up like this one, on its right.
fn split_with_new(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let Some(project) = project_of(app, thread) else { return };
    if tabs(app).in_panes && !shown(app).is_some_and(|here| panes::has_room(app, tx, &here)) {
        return;
    }
    let new = t3_composer::begin_in_tab(app, tx, &thread.environment, &project, Some(thread));
    split(app, tx, &new, true);
}

/// Shows a thread in one half, beside the one on screen. That one is asked for itself when it is
/// dragged, and then goes beside the tab next to it.
fn split(app: &mut App, tx: &mut Tx, thread: &ThreadRef, right: bool) {
    if tabs(app).in_panes {
        return panes::open(app, tx, thread);
    }
    let on_screen = shown(app).filter(|shown| shown != thread);
    let own = || tabs(app).partner(thread).map(|(other, _)| other.clone());
    let next = || {
        let after = tabs(app).step(Some(thread), true);
        after.filter(|after| *after != thread).cloned()
    };
    let Some(other) = on_screen.or_else(own).or_else(next) else {
        return split_with_new(app, tx, thread);
    };
    put_beside(app, tx, thread, &other, right);
}

/// Shows a thread in the half it was dropped on. In a split view the other half stays, whichever
/// of them the keyboard is in.
fn drop_on(app: &mut App, tx: &mut Tx, thread: &ThreadRef, right: bool) {
    match on_side(app, !right).filter(|other| other != thread) {
        Some(other) => put_beside(app, tx, thread, &other, right),
        None => split(app, tx, thread, right),
    }
}

fn put_beside(app: &mut App, tx: &mut Tx, thread: &ThreadRef, other: &ThreadRef, right: bool) {
    let pair = [other.clone(), thread.clone()];
    let pair = if right { pair } else { [thread.clone(), other.clone()] };
    update(app, tx, |tabs| tabs.pair(pair, other));
    show(app, tx, thread);
}

fn project_of(app: &App, thread: &ThreadRef) -> Option<Id> {
    let started = app.get::<Store>().thread(thread).map(|thread| &thread.project_id);
    started.or_else(|| t3_composer::unsent_project(app, thread)).cloned()
}

/// A new thread in the project of the open one, set up as that one is.
fn new_tab(app: &mut App, tx: &mut Tx) {
    if tx.key_repeat() {
        return;
    }
    let like = focused(app, tx).or_else(|| t3_composer::current(app));
    let like = like.or_else(|| tabs(app).active.clone());
    match like.and_then(|like| Some((project_of(app, &like)?, like))) {
        Some((project, like)) => begin(app, tx, &like.environment, &project, Some(&like)),
        None => _ = app.run_command("chat.new", tx),
    }
}

fn begin(
    app: &mut App,
    tx: &mut Tx,
    environment: &EnvironmentId,
    project: &Id,
    like: Option<&ThreadRef>,
) {
    let thread = t3_composer::begin_in_tab(app, tx, environment, project, like);
    update(app, tx, |tabs| tabs.add(&thread, Some(usize::MAX)));
    t3_composer::resume_draft(app, tx, &thread);
}

fn is_blank(app: &App, thread: &ThreadRef) -> bool {
    t3_composer::is_unsent(app, thread) && t3_composer::is_blank(app, thread)
}

/// Closes tabs. What is written in a new thread stays with the unsent ones in the sidebar.
fn close(app: &mut App, tx: &mut Tx, closing: &[ThreadRef]) {
    let on_screen = shown(app).filter(|thread| closing.contains(thread));
    let is_last = tabs(app).open.iter().all(|tab| closing.contains(tab));
    if let Some(thread) = on_screen.as_ref().filter(|_| is_last) {
        if tabs(app).open.len() == 1 && is_blank(app, thread) {
            return;
        }
        // Leave a new thread in the same project when the last tab closes.
        if let Some(project) = project_of(app, thread) {
            let next =
                t3_composer::begin_in_tab(app, tx, &thread.environment, &project, Some(thread));
            update(app, tx, |tabs| tabs.add(&next, None));
        }
    }
    remember(app, closing);
    update(app, tx, |tabs| tabs.close(closing));
    if on_screen.is_some() {
        match tabs(app).active.clone() {
            Some(next) => show(app, tx, &next),
            None => app.emit(tx, Navigate(Route::Home)),
        }
    }
    for thread in closing {
        t3_composer::discard_if_blank(app, tx, thread);
    }
}

/// Closes tabs for the person, and offers to take it back for a while.
fn close_by_hand(app: &mut App, tx: &mut Tx, closing: &[ThreadRef]) {
    let before = tabs(app).clone();
    let on_screen = shown(app).filter(|thread| closing.contains(thread));
    close(app, tx, closing);
    let gone = closing.iter().filter(|tab| before.index(tab).is_some() && can_reopen(app, tab));
    let closed: Vec<_> = gone.cloned().collect();
    if closed.is_empty() {
        return;
    }
    let is_last = before.open.iter().all(|tab| closing.contains(tab));
    let filler = tabs(app).open.first().filter(|_| is_last).cloned();
    let state = app.get_mut::<ThreadTabs>();
    state.undo = Some(Undo { before, closed, shown: on_screen, filler });
    state.offers += 1;
    let offer = state.offers;
    t3_ui::after(app, OFFERED, move |app, tx| {
        let state = app.get_mut::<ThreadTabs>();
        if state.offers == offer {
            state.undo = None;
            state.strip.release();
            tx.animated();
        }
    });
}

/// Whether the last close can still be taken back. Its tabs may be open again by other means.
fn can_undo(app: &App) -> bool {
    let undo = app.get::<ThreadTabs>().undo.as_ref();
    undo.is_some_and(|undo| undo.closed.iter().any(|tab| can_reopen(app, tab)))
}

fn undo_close(app: &mut App, tx: &mut Tx) {
    let Some(undo) = app.get_mut::<ThreadTabs>().undo.take() else { return };
    let back: Vec<_> = undo.closed.into_iter().filter(|tab| can_reopen(app, tab)).collect();
    update(app, tx, |tabs| tabs.restore(&undo.before, &back));
    let state = app.get_mut::<ThreadTabs>();
    state.closed.retain(|(tab, _)| !back.contains(tab));
    state.strip.release();
    if let Some(thread) = undo.shown.filter(|thread| back.contains(thread)) {
        show(app, tx, &thread);
    }
    if let Some(filler) = undo.filler.filter(|filler| is_blank(app, filler)) {
        close(app, tx, &[filler]);
    }
}

fn remember(app: &mut App, closing: &[ThreadRef]) {
    let open = tabs(app).open.iter().enumerate();
    let gone = open.filter(|(_, tab)| closing.contains(tab) && !is_blank(app, tab));
    // From the right, so that opening them again from the left puts each back in its place.
    let gone: Vec<_> = gone.map(|(at, tab)| (tab.clone(), at)).rev().collect();
    let closed = &mut app.get_mut::<ThreadTabs>().closed;
    closed.extend(gone);
    let extra = closed.len().saturating_sub(MOST_CLOSED);
    closed.drain(..extra);
}

fn can_reopen(app: &App, thread: &ThreadRef) -> bool {
    tabs(app).index(thread).is_none()
        && (t3_composer::is_unsent(app, thread) || app.get::<Store>().thread(thread).is_some())
}

fn reopen(app: &mut App, tx: &mut Tx) {
    while let Some((thread, at)) = app.get_mut::<ThreadTabs>().closed.pop() {
        if can_reopen(app, &thread) {
            update(app, tx, |tabs| tabs.add(&thread, Some(at)));
            return show(app, tx, &thread);
        }
    }
}

/// Threads that are settled, snoozed, archived or deleted take their tabs with them. When no other
/// tab is left the sidebar, which hears this next, chooses where to go.
fn leave(app: &mut App, tx: &mut Tx, threads: &[ThreadRef]) {
    if !is_on(app) || tabs(app).open.iter().all(|tab| threads.contains(tab)) {
        remember(app, threads);
        update(app, tx, |tabs| tabs.close(threads));
    } else {
        close(app, tx, threads);
    }
}

fn close_deleted(app: &mut App, tx: &mut Tx, environment: &EnvironmentId) {
    let store = app.get::<Store>();
    if !store.shell(environment).is_some_and(|shell| shell.is_loaded()) {
        return;
    }
    let mut listed = Vec::new();
    let mut gone = Vec::new();
    for tab in tabs(app).open.iter().filter(|tab| tab.environment == *environment) {
        let is_listed = store.thread(tab).is_some();
        if is_listed || t3_composer::is_unsent(app, tab) {
            listed.push((tab.clone(), is_listed));
        } else if app.get::<ThreadTabs>().listed.contains(tab) {
            gone.push(tab.clone());
        }
    }
    let known = &mut app.get_mut::<ThreadTabs>().listed;
    for (tab, is_listed) in listed {
        if is_listed {
            known.insert(tab)
        } else {
            known.remove(&tab)
        };
    }
    if gone.is_empty() {
        return;
    }
    if is_on(app) {
        close(app, tx, &gone);
    } else {
        update(app, tx, |tabs| tabs.close(&gone));
    }
}

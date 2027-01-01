//! The sidebar's own state and the cached list built from it and the store.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::time::Duration;

use rune::Tx;
use t3_core::{App, EnvironmentId, ThreadRef, motion};
use t3_prefs::{client, ui_state};
use t3_profiles::At;
use t3_sidebar_chrome::Scope;
use t3_store::{Id, Status, Store, ThreadStatus, Timestamp};

use crate::drafts::OnHome;
use crate::drag::Dragging;
use crate::frame::Frame;
use crate::list::{self, Entry, FolderInput, Input, List, SETTLED_FIRST};
use crate::navigate::Open;
use crate::select::Selection;

/// Key of the scrolling list of All projects. See [`crate::pager::here`].
pub const LIST: &str = "sidebar-list";

const TOGGLED: &str = "sidebar.toggled";
/// Headings of deleted groups would otherwise pile up.
const TOGGLED_LIMIT: usize = 200;

/// The profiles with a thread that waits, for the projects they were counted in.
type Waiting = (Rc<Scope>, Rc<HashSet<At>>);

pub struct Sidebar {
    pub frame: Frame,
    pub open: Open,
    /// The thread from the last launch, until it opens or something else does.
    pub reopen: Option<ThreadRef>,
    pub selection: Selection,
    /// The row the arrow keys are on. The open thread when None.
    pub cursor: Option<String>,
    pub drag: Option<Dragging>,
    pub sweep: Option<crate::sweep::Sweep>,
    pub drop_target: Option<crate::drop_files::Target>,
    /// The unsent thread on the home page, as it was when it came there.
    pub on_home: RefCell<OnHome>,
    /// The unsent thread whose menu was last open.
    pub draft_menu: Option<ThreadRef>,
    /// The project whose menu was last open.
    pub folder_menu: String,
    pub settled_shown: usize,
    /// Oldest first, so the limit drops the stalest.
    toggled: Vec<String>,
    toggled_set: HashSet<String>,
    expanded: HashSet<String>,
    pub returns: Returns,
    edits: u64,
    /// The rows with a second line, as one number.
    speaking: u64,
    armed: Option<Timestamp>,
    cache: RefCell<Option<Cache>>,
    /// The list of the profile in sight beside this one.
    beside: RefCell<Option<Cache>>,
    pub pager: crate::pager::Pager,
    waiting: RefCell<Option<Waiting>>,
}

/// Differs whenever something the list reads has changed.
#[derive(Clone)]
pub struct Stamp {
    /// Another one whenever a project, the filter or a sort order changes.
    scope: Rc<Scope>,
    rest: u64,
}

impl PartialEq for Stamp {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.scope, &other.scope) && self.rest == other.rest
    }
}

struct Cache {
    stamp: Stamp,
    /// When a snooze or a grace period ends and the list changes by itself.
    until: Option<Timestamp>,
    list: Rc<List>,
}

impl Sidebar {
    pub fn load(app: &App) -> Self {
        let toggled: Vec<String> = ui_state::get(app, TOGGLED).unwrap_or_default();
        Self {
            frame: Frame::load(app),
            open: Open::default(),
            reopen: crate::navigate::last_open(app),
            selection: Selection::default(),
            cursor: None,
            drag: None,
            sweep: None,
            drop_target: None,
            on_home: RefCell::default(),
            draft_menu: None,
            folder_menu: String::new(),
            settled_shown: SETTLED_FIRST,
            toggled_set: toggled.iter().cloned().collect(),
            toggled,
            expanded: HashSet::new(),
            returns: Returns::default(),
            edits: 0,
            speaking: 0,
            armed: None,
            cache: RefCell::default(),
            beside: RefCell::default(),
            pager: crate::pager::Pager::load(app),
            waiting: RefCell::default(),
        }
    }

    /// Call after changing anything the list is built from.
    pub fn touch(&mut self) {
        self.edits += 1;
    }

    pub fn toggle_all_in_folder(&mut self, folder: &str) {
        if !self.expanded.remove(folder) {
            self.expanded.insert(folder.to_owned());
        }
        self.touch();
    }
}

/// Lets the rows move to their new places.
pub fn glide(tx: &mut Tx) {
    tx.animated();
    tx.motion(motion::ROWS);
}

/// Opens or closes a heading and remembers it.
pub fn toggle(app: &mut App, tx: &mut Tx, key: &str) {
    let sidebar = app.get_mut::<Sidebar>();
    if sidebar.toggled_set.remove(key) {
        sidebar.toggled.retain(|known| known != key);
    } else {
        sidebar.toggled_set.insert(key.to_owned());
        sidebar.toggled.push(key.to_owned());
        if sidebar.toggled.len() > TOGGLED_LIMIT {
            let oldest = sidebar.toggled.remove(0);
            sidebar.toggled_set.remove(&oldest);
        }
    }
    sidebar.touch();
    let toggled = sidebar.toggled.clone();
    ui_state::set(app, TOGGLED, &toggled);
    glide(tx);
}

fn stamp(app: &App, scope: Rc<Scope>) -> Stamp {
    let mut hasher = DefaultHasher::new();
    // Scope identity already tracks every environment and shell revision, but not this setting.
    let mut groups: Vec<_> = app
        .get::<Store>()
        .shells()
        .map(|(id, _)| (id, t3_sidebar_row::shows_groups(app, id)))
        .collect();
    groups.sort_unstable();
    (groups, app.get::<Sidebar>().edits, t3_bots::chat_threads(app)).hash(&mut hasher);
    Stamp { scope, rest: hasher.finish() }
}

/// The rows to show now. Built again only when something it reads has changed.
pub fn list(app: &App) -> Rc<List> {
    kept(app, t3_profiles::scope(app), false)
}

/// The rows of a profile that is only in sight beside the one the person is in.
pub fn list_beside(app: &App, at: &At) -> Rc<List> {
    kept(app, t3_profiles::scope_of(app, at), true)
}

fn kept(app: &App, scope: Rc<Scope>, beside: bool) -> Rc<List> {
    let sidebar = app.get::<Sidebar>();
    let cache = if beside { &sidebar.beside } else { &sidebar.cache };
    let (now, stamp) = (Timestamp::now(), stamp(app, scope));
    if let Some(cache) = &*cache.borrow()
        && cache.stamp == stamp
        && cache.until.is_none_or(|until| now < until)
    {
        return cache.list.clone();
    }
    let (mut list, until) = build(app, sidebar, &stamp.scope, now);
    list.beside = beside;
    let list = Rc::new(list);
    *cache.borrow_mut() = Some(Cache { stamp, until, list: list.clone() });
    list
}

/// The profiles with a thread that waits for the person.
pub fn waiting(app: &App) -> Rc<HashSet<At>> {
    let scope = t3_profiles::scope(app);
    let kept = &app.get::<Sidebar>().waiting;
    if let Some((from, waiting)) = &*kept.borrow()
        && Rc::ptr_eq(from, &scope)
    {
        return waiting.clone();
    }
    let store = app.get::<Store>();
    let threads = crate::navigate::waiting_threads(app);
    let projects = threads.iter().filter_map(|id| {
        store.thread(id).map(|thread| (id.environment.clone(), thread.project_id.clone()))
    });
    let waiting = Rc::new(t3_profiles::waiting_in(app, &projects.collect()));
    *kept.borrow_mut() = Some((scope, waiting.clone()));
    waiting
}

/// [`list`] as it would be with nothing being dragged.
pub fn list_at_rest(app: &mut App) -> List {
    let drag = app.get_mut::<Sidebar>().drag.take();
    let scope = t3_profiles::scope(app);
    let list = build(app, app.get::<Sidebar>(), &scope, Timestamp::now()).0;
    app.get_mut::<Sidebar>().drag = drag;
    list
}

/// Every thread the project and environment filters let through, and when that or a snooze next
/// changes by itself.
fn gather(
    app: &App,
    sidebar: &Sidebar,
    scope: &Scope,
    now: Timestamp,
) -> (Vec<Entry>, Option<Timestamp>) {
    let store = app.get::<Store>();
    let bots = t3_bots::chat_threads(app);
    let mut until = sidebar.returns.next_deadline(now);
    let mut entries = Vec::new();
    for (environment, shell) in store.shells() {
        let groups_on = t3_sidebar_row::shows_groups(app, environment);
        for thread in shell.threads() {
            if !scope.contains(environment, &thread.project_id)
                || !t3_sidebar_row::has_row(store, thread)
            {
                continue;
            }
            let id = ThreadRef { environment: environment.clone(), thread: thread.id.clone() };
            if bots.contains(&id) {
                continue;
            }
            let snoozed = shell.is_snoozed(thread, now);
            if let Some(wakes) = thread.snoozed_until.filter(|_| snoozed) {
                until = Some(until.map_or(wakes, |at| at.min(wakes)));
            }
            entries.push(Entry {
                needs_user: shell.status(thread).needs_user(),
                working: is_at_work(shell, thread) || sidebar.returns.is_waiting(&id, now),
                returned: sidebar.returns.returned(&id, thread.active_order_at),
                snoozed,
                groups_on,
                shell: thread.clone(),
                thread: id,
            });
        }
    }
    (entries, until)
}

fn build(app: &App, sidebar: &Sidebar, scope: &Scope, now: Timestamp) -> (List, Option<Timestamp>) {
    let settings = client::settings(app);
    let (entries, until) = gather(app, sidebar, scope, now);
    let boring = settings.boring_sidebar_enabled;
    let open_thread = crate::navigate::open_thread_of(app);
    let folders = boring.then(|| folders(scope, sidebar.drag.as_ref()));
    let list = list::arrange(Input {
        entries,
        working_shelf: settings.sidebar_working_shelf_enabled && !boring,
        folders,
        toggled: &sidebar.toggled_set,
        expanded: &sidebar.expanded,
        settled_shown: sidebar.settled_shown,
        open_thread,
        drag: sidebar.drag.as_ref().and_then(Dragging::shown),
    });
    (list, until)
}

fn is_at_work(shell: &t3_store::Shell, thread: &t3_store::Thread) -> bool {
    // Offline preserves the last known active or waiting state during a disconnect.
    let status = shell.status(thread);
    status.is_busy() || status == ThreadStatus::Offline
}

fn folders(scope: &Scope, drag: Option<&Dragging>) -> Vec<FolderInput> {
    let narrowed = !scope.selected.is_empty();
    let shown = scope.groups.iter();
    let shown = shown.filter(|group| !narrowed || scope.selected.contains(&group.key));
    let mut folders: Vec<(bool, FolderInput)> = shown
        .map(|group| {
            let members = group.members.iter();
            let projects = members.map(|it| (it.environment.clone(), it.project.id.clone()));
            let folder = FolderInput {
                key: group.key.clone(),
                label: group.title.clone(),
                pinned: group.pinned,
                projects: projects.collect(),
                keep_empty: group.pinned || narrowed,
            };
            (group.archived, folder)
        })
        .collect();
    folders.sort_by_key(|(archived, folder)| (*archived, !folder.pinned));
    let mut folders: Vec<FolderInput> = folders.into_iter().map(|(_, folder)| folder).collect();
    if let Some((moved, (near, after))) = drag.and_then(Dragging::folder_move)
        && let Some(from) = folders.iter().position(|folder| folder.key == *moved)
    {
        let folder = folders.remove(from);
        let at = folders.iter().position(|folder| folder.key == *near);
        folders.insert(at.map_or(from, |at| at + usize::from(*after)), folder);
    }
    folders
}

/// A finished run can be followed by the next one at once, so a thread keeps its place among the
/// working ones this long.
const GRACE: i64 = 2_000;
/// Nothing follows a run that ended this long ago; it finished while this window was away.
const STALE: i64 = 60_000;

/// How long to show Done after the thread leaves Working.
const DONE: i64 = 5_000;

struct Work {
    /// Only a run seen live can announce its result, and only until it is read.
    run: Option<Id>,
    waiting_for_task: bool,
    return_at: Option<Timestamp>,
}

#[derive(Default)]
pub struct Returns {
    working: HashMap<ThreadRef, Work>,
    /// When a thread was seen to finish, with the move it had then.
    finished: HashMap<ThreadRef, (Timestamp, Option<Timestamp>)>,
}

impl Returns {
    fn is_waiting(&self, thread: &ThreadRef, now: Timestamp) -> bool {
        self.working.get(thread).and_then(|work| work.return_at).is_some_and(|at| now < at)
    }

    fn next_deadline(&self, now: Timestamp) -> Option<Timestamp> {
        self.working.values().filter_map(|work| work.return_at).filter(|at| *at > now).min()
    }

    pub fn done_until(&self, thread: &ThreadRef, now: Timestamp) -> Option<Timestamp> {
        let work = self.working.get(thread)?;
        let at = work.return_at?;
        let until = at.plus(DONE);
        (work.run.is_some() && at <= now && now < until).then_some(until)
    }

    pub fn opened(&mut self, thread: &ThreadRef) {
        if let Some(work) = self.working.get_mut(thread)
            && work.return_at.is_some()
        {
            work.run = None;
        }
    }

    /// A later move of the thread wins over its return.
    fn returned(&self, thread: &ThreadRef, moved: Option<Timestamp>) -> Option<Timestamp> {
        self.finished.get(thread).filter(|(_, then)| *then == moved).map(|(at, _)| *at)
    }

    fn observe(&mut self, app: &App, environment: &EnvironmentId, now: Timestamp) {
        let shell = app.get::<Store>().shell(environment);
        let open = crate::navigate::open_thread_of(app);
        self.working.retain(|id, work| {
            if id.environment != *environment {
                return true;
            }
            let Some(shell) = shell else { return false };
            let Some(thread) = shell.thread(&id.thread) else { return false };
            if is_at_work(shell, thread) {
                return true;
            }
            let status = shell.status(thread);
            if work.return_at.is_none() {
                // The parent can finish long before its last awaited task releases it.
                let finished_wait = work.waiting_for_task
                    && !shell.is_stale()
                    && work.run.is_some()
                    && work.run == thread.latest_run_id;
                let ended =
                    if finished_wait { now } else { thread.latest_run_completed_at.unwrap_or(now) };
                self.finished.insert(id.clone(), (ended, thread.active_order_at));
                if now.0 - ended.0 > STALE {
                    return false;
                }
            }
            if status.needs_user()
                || status == ThreadStatus::Failed
                || thread.is_settled()
                || thread.is_pinned()
            {
                return false;
            }
            let at = *work.return_at.get_or_insert(now.plus(GRACE));
            if shell.is_stale()
                || status != ThreadStatus::Ready
                || thread.status != Status::Completed
                || thread.latest_run_id != work.run
                || thread.latest_run_quiet == Some(true)
                || !thread.is_unread()
                || t3_sidebar_row::shown_group(app, environment, thread).is_some()
                || shell.is_snoozed(thread, now)
                || open == Some(id)
            {
                work.run = None;
            }
            now < at || (work.run.is_some() && now < at.plus(DONE))
        });
        let Some(shell) = shell else { return };
        let live = !shell.is_stale() && client::settings(app).sidebar_working_shelf_enabled;
        // Few of the threads are at work, so only those cost more than a look.
        for thread in shell.threads().filter(|thread| is_at_work(shell, thread)) {
            let id = ThreadRef { environment: environment.clone(), thread: thread.id.clone() };
            self.finished.remove(&id);
            let run = thread.latest_run_id.clone().filter(|_| live);
            let waiting_for_task =
                thread.pending_background_tasks.iter().any(|task| task.is_waited_for());
            self.working.insert(id, Work { run, waiting_for_task, return_at: None });
        }
    }
}

/// Takes in a store change: rows glide when their order changed.
pub fn on_shell_changed(app: &mut App, tx: &mut Tx, environment: &EnvironmentId) {
    let before = app.get::<Sidebar>().cache.borrow().as_ref().map(|cache| cache.list.version);
    let mut returns = std::mem::take(&mut app.get_mut::<Sidebar>().returns);
    returns.observe(app, environment, Timestamp::now());
    app.get_mut::<Sidebar>().returns = returns;
    crate::navigate::follow_open_thread(app, tx, environment);
    crate::select::forget_missing(app);
    let moved = before.is_some_and(|before| before != list(app).version);
    // Both, since this also remembers the rows.
    if grew(app) || moved {
        glide(tx);
    }
    arm(app);
}

/// Most new lines take the place of the last. The rows below move when a row gains or loses its own.
pub fn on_line_changed(app: &mut App, tx: &mut Tx) {
    if grew(app) {
        glide(tx);
    }
}

/// Whether other rows than before have a second line.
fn grew(app: &mut App) -> bool {
    let speaking = speaking(app, &list(app));
    std::mem::replace(&mut app.get_mut::<Sidebar>().speaking, speaking) != speaking
}

fn speaking(app: &App, list: &List) -> u64 {
    let mut hasher = DefaultHasher::new();
    let speaking = list.threads().filter(|thread| t3_sidebar_row::speaks(app, thread));
    speaking.for_each(|thread| thread.hash(&mut hasher));
    hasher.finish()
}

/// Wakes the list for the next snooze or grace period that ends.
fn arm(app: &mut App) {
    let until = app.get::<Sidebar>().cache.borrow().as_ref().and_then(|cache| cache.until);
    let sidebar = app.get_mut::<Sidebar>();
    let Some(until) = until.filter(|until| sidebar.armed.is_none_or(|armed| *until < armed)) else {
        return;
    };
    // A long sleep can outlive a suspended machine's clock, so look again now and then.
    let wait = (until.0 - Timestamp::now().0).clamp(0, 15 * 60_000) as u64 + 20;
    let wakes = Timestamp::now().plus(wait as i64);
    sidebar.armed = Some(wakes);
    t3_ui::after(app, Duration::from_millis(wait), move |app, tx| {
        let sidebar = app.get_mut::<Sidebar>();
        if sidebar.armed == Some(wakes) {
            sidebar.armed = None;
        }
        list(app);
        glide(tx);
        arm(app);
    });
}

#[cfg(test)]
#[path = "returns_tests.rs"]
mod returns_tests;

#[test]
fn waiting_for_a_subagent_keeps_the_parent_at_work() {
    use t3_store::{BackgroundTask, Shell, Status, TaskKind, Thread};

    let shell = Shell::default();
    let mut parent = Thread {
        status: Status::Completed,
        latest_run_id: Some("run".into()),
        pending_background_tasks: vec![BackgroundTask {
            kind: TaskKind::Subagent,
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(shell.status(&parent), ThreadStatus::Waiting);
    assert!(is_at_work(&shell, &parent));

    parent.pending_background_tasks[0].needs_user_action = Some(true);
    assert!(!is_at_work(&shell, &parent));

    parent.pending_background_tasks.clear();
    assert!(!is_at_work(&shell, &parent));
}

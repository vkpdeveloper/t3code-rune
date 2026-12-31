//! The command palette: every action, thread, project, file, setting and page in one field, and
//! adding a project. It also hands the app its shortcuts.

mod actions;
mod add_project;
mod bots;
mod browse;
mod clone;
mod content;
mod files;
mod item;
mod keys;
mod link;
mod link_text;
mod new_thread;
mod pages;
mod paths;
mod ports;
mod rank;
mod recent;
mod row_view;
mod search;
mod snoozes;
mod state;
mod themes;
mod threads;
mod triage;
mod view;

use rune::Tx;
use t3_core::intent::{Connected, Disconnected, Navigate};
use t3_core::{App, EnvironmentId, Route, Slot, ThreadRef};
use t3_store::ShellChanged;

pub use add_project::open_folder;
pub use link::open_new_thread_link;
pub use new_thread::{new_thread, new_thread_without_project};
use state::{Page, Palette, Purpose, open_at, palette, palette_mut, place, refresh};

pub fn is_open(app: &App) -> bool {
    palette(app).open
}

pub fn register(app: &mut App) {
    app.on::<t3_composer::MissingWorkspace>(|app, tx, request| {
        let home = request.thread.environment.clone();
        let page = Page::Folder(home, Purpose::Recover(request.clone()));
        let parent = paths::parent(&paths::as_folder(&request.path)).unwrap_or_else(|| "~/".into());
        open_at(app, tx, page, &parent);
    });
    app.insert(Palette::default());
    app.fill(Slot::Overlay("palette"), view::view);
    app.on_key = Some(keys::on_key);
    link::register(app);
    recent::register(app);

    app.command("commandPalette.toggle", |app, tx| state::toggle(app, tx, Page::Root));
    app.command("filePicker.toggle", |app, tx| state::toggle(app, tx, Page::Files));
    app.command("projectSearch.toggle", |app, tx| state::toggle(app, tx, Page::Content));
    app.command("project.add", add_project::start);
    app.command("chat.new", new_chat);
    app.command("chat.newLocal", new_chat);
    app.command("chat.newWithoutProject", |app, tx| match new_thread::scratch_environment(app) {
        Some(environment) => new_thread_without_project(app, tx, &environment),
        None => open_new_thread_in(app, tx),
    });
    app.command("theme.select", |app, tx| state::toggle(app, tx, Page::Themes));
    app.command("usage.open", |app, tx| app.emit(tx, Navigate(Route::Page("usage"))));

    app.on::<t3_prefs::server::ServerConfigChanged>(|app, _, _| refresh(app, false));
    // A notification or another window can navigate while a thread action
    // is highlighted. Drop the old rows before Enter can run one of them.
    app.on::<Navigate>(|app, tx, _| {
        if is_open(app)
            && matches!(palette(app).page(), Page::Root | Page::AutoSettle(_) | Page::Snooze(_))
        {
            state::close(app, tx);
        }
    });
    app.on::<ShellChanged>(|app, _, _| refresh(app, false));
    // Progress alone can reorder the recent threads.
    app.on::<t3_store::ShellProgress>(|app, _, _| refresh(app, false));
    t3_settings_connections::bots::on_change(app, |app, _, environment| {
        if !t3_bots::enabled(app, environment) {
            palette_mut(app).bots.remove(environment);
        } else if palette(app).open {
            bots::follow(app);
        }
        refresh(app, false);
    });
    app.on::<Connected>(|app, tx, _| {
        if !palette(app).open {
            return;
        }
        if palette(app).moved {
            refresh(app, false);
        } else {
            // What was typed before there was a server to ask.
            state::edited(app, tx);
        }
    });
    app.on::<t3_port_forward::Changed>(|app, _, _| refresh(app, false));
    app.on::<Disconnected>(|app, _, Disconnected(environment)| {
        let state = palette_mut(app);
        state.hosts.remove(environment);
        refresh(app, false);
    });
}

fn new_chat(app: &mut App, tx: &mut Tx) {
    match new_thread::current_project(app) {
        Some((environment, project)) => new_thread(app, tx, &environment, &project.id),
        None => add_project::start(app, tx),
    }
}

/// Opens the palette with `query` typed. `>` before it finds only actions.
pub fn open_search(app: &mut App, tx: &mut Tx, query: &str) {
    open_at(app, tx, Page::Root, query);
}

/// Opens the first step of adding a project. Also the command `project.add`.
pub fn open_add_project(app: &mut App, tx: &mut Tx) {
    add_project::start(app, tx);
}

/// Opens the list of projects a new thread can start in.
pub fn open_new_thread_in(app: &mut App, tx: &mut Tx) {
    open_at(app, tx, Page::NewThreadIn, "");
}

/// Opens the list of projects a new tab can start in.
pub fn open_new_tab_in(app: &mut App, tx: &mut Tx) {
    open_at(app, tx, Page::NewTabIn, "");
}

/// Lets a person choose another folder for one thread.
pub fn open_thread_folder(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let row = app.get::<t3_store::Store>().thread(thread).cloned();
    let store = app.get::<t3_store::Store>();
    let Some(row) = row else { return };
    let project = store.project(&thread.environment, &row.project_id);
    let root = project.map(|project| project.workspace_root.clone());
    let now = row.worktree_path.as_ref().map(|path| path.to_string()).or(root);
    let typed = now.map_or_else(|| "~/".to_owned(), |path| paths::as_folder(&path));
    let page = Page::Folder(thread.environment.clone(), Purpose::Thread(thread.clone()));
    open_at(app, tx, page, &typed);
}

/// Lets a person point a project at another folder.
pub fn open_project_folder(
    app: &mut App,
    tx: &mut Tx,
    environment: &EnvironmentId,
    project: &t3_store::Id,
) {
    let known = app.get::<t3_store::Store>().project(environment, project);
    let typed = known.map_or_else(|| "~/".into(), |it| paths::as_folder(&it.workspace_root));
    let page = Page::Folder(environment.clone(), Purpose::Project(project.clone()));
    open_at(app, tx, page, &typed);
}

/// Opens the search for files of the open project, or for text in them.
pub fn open_files(app: &mut App, tx: &mut Tx) {
    open_at(app, tx, Page::Files, "");
}

pub fn open_content_search(app: &mut App, tx: &mut Tx, query: &str) {
    open_at(app, tx, Page::Content, query);
}

/// Whether file and text search have a project to look in.
pub fn has_project(app: &App) -> bool {
    place(app).is_some()
}

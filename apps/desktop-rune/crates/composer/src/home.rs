//! The threads written on the home page before they exist on a server: one per project and group,
//! and any number that were begun in tabs of their own.

use rune::Tx;
use serde::{Deserialize, Serialize};
use t3_branch::DraftMoved;
use t3_core::{App, EnvironmentId, Route, ThreadRef};
use t3_prefs::ui_state;
use t3_store::{Id, ShellChanged, Store, ThreadGroup, new_id};

use crate::Composer;

const SAVED: &str = "composer.homes";
const LAST_PROJECT: &str = "composer.lastProject";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Home {
    pub environment: EnvironmentId,
    pub thread: Id,
    pub project: Id,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<ThreadGroup>,
    /// Its machine has listed the project. A new one is answered for before it is listed, so only
    /// a project that was there can be gone.
    #[serde(default)]
    listed: bool,
    /// Begun in a tab of its own, so only that tab leads to it.
    #[serde(default)]
    pub tab: bool,
}

impl Home {
    fn in_group(&self, group: Option<&ThreadGroup>) -> bool {
        self.group.as_ref().map(|it| &it.id) == group.map(|it| &it.id)
    }

    pub fn thread_ref(&self) -> ThreadRef {
        ThreadRef { environment: self.environment.clone(), thread: self.thread.clone() }
    }
}

pub(crate) fn load(app: &App) -> Vec<Home> {
    ui_state::get(app, SAVED).unwrap_or_default()
}

fn save(app: &mut App) {
    let homes = app.get::<Composer>().homes.clone();
    ui_state::set(app, SAVED, &homes);
}

pub(crate) fn register(app: &mut App) {
    app.on::<ShellChanged>(|app, tx, _| ensure(app, tx));
    app.on::<DraftMoved>(|app, tx, moved| {
        let listed = app.get::<Store>().project(&moved.to.environment, &moved.project).is_some();
        let composer = app.get_mut::<Composer>();
        // A move ends the old project's pending work, even when the thread id stays the same.
        composer.checks.remove(&moved.from);
        composer.finding.remove(&moved.from);
        composer.held.remove(&moved.from);
        if let Some(draft) = composer.drafts.get_mut(&moved.from) {
            draft.pending_threads.clear();
            draft.preview = None;
            draft.stuck = None;
        }
        if moved.from != moved.to
            && let Some(mut draft) = composer.drafts.remove(&moved.from)
        {
            draft.unsaved = false;
            composer.drafts.insert(moved.to.clone(), draft);
        }
        for home in &mut composer.homes {
            if home.thread_ref() == moved.from {
                home.environment = moved.to.environment.clone();
                home.project = moved.project.clone();
                home.listed = listed;
            }
        }
        if moved.from != moved.to {
            crate::saved::forget(app, &moved.from);
            crate::saved::touch(app, &moved.to);
            if app.route == Route::Home {
                crate::focus(app, tx, &moved.to);
            }
        }
        if moved.from.environment != moved.to.environment {
            t3_model_picker::discard_draft(app, &moved.from);
        }
        t3_model_picker::start_draft(app, &moved.to, &moved.project, None);
        remember(app, &moved.to.environment, &moved.project);
        save(app);
    });
}

pub(crate) fn current(app: &App) -> Option<&Home> {
    app.try_get::<Composer>()?.homes.first()
}

/// Makes sure the home page has a thread to write, in a project that exists.
pub(crate) fn ensure(app: &mut App, tx: &mut Tx) {
    let store = app.get::<Store>();
    if let Some(home) = current(app) {
        let listed = store.project(&home.environment, &home.project).is_some();
        // A connected machine may still be loading its projects or showing a cached list.
        let caught_up = store.shell(&home.environment).is_some_and(|shell| shell.is_synchronized());
        if listed || !home.listed || !caught_up {
            if listed && !home.listed {
                app.get_mut::<Composer>().homes[0].listed = true;
                save(app);
            }
            return;
        }
    }
    let last: Option<(EnvironmentId, Id)> = ui_state::get(app, LAST_PROJECT);
    let last = last.filter(|(environment, project)| store.project(environment, project).is_some());
    let project = last.or_else(|| {
        let mut open = store.projects().filter(|(_, project)| project.archived_at.is_none());
        open.next().map(|(environment, project)| (environment.clone(), project.id.clone()))
    });
    let Some((environment, project)) = project else { return };
    // What was written for a project that is gone goes on in the next one.
    if let Some(gone) = current(app).map(Home::thread_ref)
        && t3_branch::move_draft(app, tx, &gone, &environment, &project)
    {
        return;
    }
    start(app, tx, &environment, &project, None, false);
    if app.route == Route::Home
        && let Some(home) = current(app)
    {
        crate::focus(app, tx, &home.thread_ref());
        app.emit(tx, crate::NewThreadShown);
    }
}

/// Brings the project's unsent thread to the home page, or begins one.
pub(crate) fn start(
    app: &mut App,
    tx: &mut Tx,
    environment: &EnvironmentId,
    project: &Id,
    group: Option<&ThreadGroup>,
    exact: bool,
) -> ThreadRef {
    let listed = app.get::<Store>().project(environment, project).is_some();
    // Load balancing may have taken what was written for it to another machine.
    let homes = &app.get::<Composer>().homes;
    let balanced = homes.iter().position(|home| {
        let there = (&*home.environment, &*home.project);
        !exact
            && !home.tab
            && home.in_group(group)
            && t3_branch::draft(app, &home.thread_ref())
                .is_some_and(|draft| draft.machine == t3_branch::Machine::Balanced)
            && t3_branch::is_same_repository(app, there, (&**environment, &**project))
    });
    let own = |home: &Home| {
        !home.tab
            && home.environment == *environment
            && home.project == *project
            && home.in_group(group)
    };
    let at = homes.iter().position(own).or(balanced);
    let homes = &mut app.get_mut::<Composer>().homes;
    let home = match at {
        Some(at) => Home { group: group.cloned(), ..homes.remove(at) },
        None => {
            let (environment, project) = (environment.clone(), project.clone());
            let (thread, group) = (new_id(), group.cloned());
            Home { environment, thread, project, group, listed, tab: false }
        }
    };
    open(app, tx, home)
}

/// Begins one more new thread in the project, whatever else waits there.
pub(crate) fn start_in_tab(
    app: &mut App,
    tx: &mut Tx,
    environment: &EnvironmentId,
    project: &Id,
) -> ThreadRef {
    let listed = app.get::<Store>().project(environment, project).is_some();
    let (environment, project) = (environment.clone(), project.clone());
    let home = Home { environment, thread: new_id(), project, group: None, listed, tab: true };
    open(app, tx, home)
}

pub(crate) fn open(app: &mut App, tx: &mut Tx, home: Home) -> ThreadRef {
    let thread = home.thread_ref();
    let (environment, project) = (home.environment.clone(), home.project.clone());
    // Going from tab to tab must not change what a tab runs on.
    let is_settled = home.tab && t3_branch::draft(app, &thread).is_some();
    app.get_mut::<Composer>().homes.insert(0, home);
    let (environment, project) = (&environment, &project);
    t3_branch::begin_draft(app, tx, &thread, project.clone());
    let from = match &app.route {
        Route::Thread(from) => Some(from.clone()),
        _ => None,
    };
    if !is_settled {
        t3_model_picker::start_draft(app, &thread, project, from.as_ref());
    }
    remember(app, environment, project);
    save(app);
    tx.animated();
    thread
}

pub(crate) fn is_in_tab(app: &App, thread: &ThreadRef) -> bool {
    app.get::<Composer>().homes.iter().any(|home| home.tab && home.thread_ref() == *thread)
}

/// The thread was sent, so the page needs another one.
pub(crate) fn finish(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let homes = &mut app.get_mut::<Composer>().homes;
    let Some(at) = homes.iter().position(|home| home.thread_ref() == *thread) else { return };
    let Home { environment, project, .. } = homes.remove(at);
    if at > 0 {
        // It was sent from the other half, and the page keeps its own.
        return save(app);
    }
    start(app, tx, &environment, &project, None, false);
}

/// Drops a new thread. The one on the home page is replaced by an empty one.
pub(crate) fn remove(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    if current(app).is_some_and(|home| home.thread_ref() == *thread) {
        return finish(app, tx, thread);
    }
    app.get_mut::<Composer>().homes.retain(|home| home.thread_ref() != *thread);
    save(app);
}

/// Where the text of a thread that could not start goes: the project's new thread. It is that
/// thread again unless something else has been written there since.
pub(crate) fn reopen(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    project: &Id,
    group: Option<ThreadGroup>,
    tab: bool,
) -> ThreadRef {
    let homes = &app.get::<Composer>().homes;
    let own = |home: &&Home| {
        !tab && !home.tab
            && home.environment == thread.environment
            && home.project == *project
            && home.in_group(group.as_ref())
    };
    let other = homes.iter().find(own).map(Home::thread_ref);
    // A failed launch must recover its original shell even if the replacement draft is in use.
    let mut tab = tab;
    if let Some(other) = other {
        if !crate::is_blank(app, &other) {
            if !t3_terminal::has_sessions(app, thread) {
                return other;
            }
            tab = true;
        } else {
            app.get_mut::<Composer>().homes.retain(|home| home.thread_ref() != other);
            t3_branch::end_draft(app, &other);
            t3_model_picker::discard_draft(app, &other);
        }
    }
    let (environment, id) = (thread.environment.clone(), thread.thread.clone());
    let listed = app.get::<Store>().project(&environment, project).is_some();
    let home = Home { environment, thread: id, project: project.clone(), group, listed, tab };
    app.get_mut::<Composer>().homes.insert(0, home);
    t3_branch::begin_draft(app, tx, thread, project.clone());
    save(app);
    thread.clone()
}

fn remember(app: &mut App, environment: &EnvironmentId, project: &Id) {
    ui_state::set(app, LAST_PROJECT, &(environment, project));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_handoff_leaves_the_old_draft_and_skips_the_default_worktree() {
        let mut app = App::default();
        let mut tx = Tx::default();
        let dir = std::env::temp_dir().join(&*new_id());
        t3_prefs::register_in(&mut app, &dir);
        t3_store::register(&mut app);
        t3_branch::register(&mut app);
        t3_model_picker::register(&mut app);
        t3_composer_menus::register(&mut app);
        t3_attachments::register(&mut app);
        t3_queue::register(&mut app);
        t3_requests::register(&mut app);
        crate::register(&mut app);
        let environment: EnvironmentId = "here".into();
        let project: Id = "atlas".into();
        let projects = serde_json::json!([{
            "id": "atlas", "title": "Atlas", "workspaceRoot": "/atlas",
            "defaultThreadEnvMode": "worktree"
        }]);
        t3_store::fixtures::fill_machine(&mut app, &environment, projects);
        let old = crate::new_thread(&mut app, &mut tx, &environment, &project);
        assert_eq!(t3_branch::draft(&app, &old).unwrap().mode, t3_branch::Mode::Worktree);
        crate::set_text(&mut app, &mut tx, &old, "Keep this");
        app.emit(
            &mut tx,
            t3_core::intent::ComposeTask {
                target: t3_core::intent::DraftTarget::Project {
                    environment: environment.clone(),
                    project: project.clone(),
                },
                context: vec![("PR #42".into(), "Review".into())],
                prompt: "Explain this pull request.".into(),
            },
        );
        let thread = crate::current(&app).unwrap();
        assert_eq!(crate::text(&app, &old), "Keep this");
        assert_eq!(thread.environment, environment);
        assert_eq!(crate::unsent_project(&app, &thread), Some(&project));
        assert!(app.get::<Store>().thread(&thread).is_none());
        let draft = t3_branch::draft(&app, &thread).unwrap();
        assert_eq!(draft.mode, t3_branch::Mode::Local);
        assert_eq!(draft.machine, t3_branch::Machine::Picked);
        assert!(draft.explicit && draft.branch.is_none() && draft.worktree_path.is_none());
        let text = crate::text(&app, &thread);
        assert!(text.contains("PR #42") && text.ends_with("Explain this pull request."));
        let edit = &mut app.get_mut::<Composer>().draft_mut(&old).edit;
        edit.set_selection(0, edit.text.len());
        app.emit(
            &mut tx,
            t3_core::intent::ComposeTask {
                target: t3_core::intent::DraftTarget::Thread(old.clone()),
                context: vec![("PR #42".into(), "Review".into())],
                prompt: "Why?".into(),
            },
        );
        let appended = crate::text(&app, &old);
        assert!(appended.starts_with("Keep this ") && appended.ends_with("Why?"));
        assert!(appended.contains("PR #42"));
        assert_eq!(crate::text(&app, &thread), text);
        drop(app);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_restored_draft_waits_for_its_machine_to_finish_listing_projects() {
        use t3_core::intent::Connected;
        use t3_store::fixtures::fill_machine;

        let dir = std::env::temp_dir().join(&*new_id());
        let launch = || {
            let mut app = App::default();
            t3_prefs::register_in(&mut app, &dir);
            t3_store::register(&mut app);
            t3_branch::register(&mut app);
            t3_model_picker::register(&mut app);
            let homes = load(&app);
            app.insert(Composer { homes, ..Composer::default() });
            register(&mut app);
            app
        };
        let tx = &mut Tx::default();
        let scratch = |id: &str| serde_json::json!([{ "id": id, "title": "No project", "workspaceRoot": "/scratch" }]);
        let remote = EnvironmentId::from("remote");
        let project = Id::from("away");
        let mut app = launch();
        fill_machine(&mut app, &remote, scratch(&project));
        let thread = start(&mut app, tx, &remote, &project, None, false);
        t3_prefs::flush(&app);
        drop(app);

        let mut app = launch();
        fill_machine(&mut app, "studio", scratch("local"));
        app.emit(tx, Connected(remote.clone()));
        app.emit(tx, ShellChanged("studio".into()));
        assert_eq!(current(&app).unwrap().thread_ref(), thread);

        fill_machine(&mut app, &remote, serde_json::json!([]));
        app.emit(tx, ShellChanged(remote.clone()));
        fill_machine(&mut app, &remote, scratch(&project));
        app.emit(tx, ShellChanged(remote));
        assert_eq!(current(&app).unwrap().thread_ref(), thread);
        assert_eq!(t3_branch::draft(&app, &thread).unwrap().project, project);
        drop(app);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn moving_within_a_machine_cancels_the_pending_send() {
        let mut app = App::default();
        let mut tx = Tx::default();
        let dir = std::env::temp_dir().join(&*new_id());
        t3_prefs::register_in(&mut app, &dir);
        t3_store::register(&mut app);
        t3_model_picker::register(&mut app);
        t3_branch::register(&mut app);
        app.insert(Composer::default());
        register(&mut app);
        let thread = ThreadRef { environment: "a".into(), thread: "t".into() };
        t3_branch::begin_draft(&mut app, &mut tx, &thread, "one".into());
        app.get_mut::<Composer>().finding.insert(thread.clone(), new_id());
        t3_branch::move_draft(&mut app, &mut tx, &thread, &thread.environment, &"two".into());
        assert!(!app.get::<Composer>().finding.contains_key(&thread));
        drop(app);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_drawer_stays_with_its_draft_and_follows_it_to_the_sent_thread() {
        let mut app = App::default();
        let tx = &mut Tx::default();
        let dir = std::env::temp_dir().join(&*new_id());
        t3_prefs::register_in(&mut app, &dir);
        t3_store::register(&mut app);
        t3_attachments::register(&mut app);
        t3_model_picker::register(&mut app);
        t3_branch::register(&mut app);
        t3_terminal::register(&mut app);
        t3_queue::register(&mut app);
        t3_requests::register(&mut app);
        crate::register(&mut app);
        let fixtures = t3_store::fixtures::fill(&mut app);
        let first = start_in_tab(&mut app, tx, &fixtures.long.environment, &fixtures.project);
        app.run_command("terminal.toggle", tx);
        assert!(t3_terminal::is_open(&app));
        assert_eq!(
            crate::keeps_machine(&app, &first),
            Some("Close this draft’s terminal sessions to switch machines.")
        );
        assert_eq!(
            crate::keeps_project(&app, &first),
            Some("Close this draft’s terminal sessions to switch projects.")
        );
        let second = start_in_tab(&mut app, tx, &fixtures.long.environment, &fixtures.project);
        assert!(!t3_terminal::is_open(&app));
        assert_eq!(crate::keeps_machine(&app, &second), None);
        assert_eq!(crate::keeps_project(&app, &second), None);
        crate::discard_if_blank(&mut app, tx, &first);
        assert!(crate::is_unsent(&app, &first));
        assert_eq!(crate::unsent(&app)[0].thread, first);
        finish(&mut app, tx, &first);
        app.route = Route::Thread(first);
        assert!(t3_terminal::is_open(&app));
        drop(app);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn shells_pin_the_project_and_survive_a_failed_send_and_offline_discard() {
        let mut app = App::default();
        let tx = &mut Tx::default();
        let dir = std::env::temp_dir().join(&*new_id());
        t3_prefs::register_in(&mut app, &dir);
        t3_store::register(&mut app);
        t3_attachments::register(&mut app);
        t3_model_picker::register(&mut app);
        t3_branch::register(&mut app);
        t3_terminal::register(&mut app);
        t3_queue::register(&mut app);
        t3_requests::register(&mut app);
        crate::register(&mut app);
        let fixtures = t3_store::fixtures::fill(&mut app);
        let env = &fixtures.long.environment;
        let first = start(&mut app, tx, env, &fixtures.project, None, false);
        t3_terminal::new_in_panel(&mut app, tx, &first);
        assert!(!t3_branch::move_draft(&mut app, tx, &first, env, &"harbor".into()));
        assert!(!t3_branch::move_draft(&mut app, tx, &first, &"away".into(), &"two".into()));
        finish(&mut app, tx, &first);
        let other = current(&app).unwrap().thread_ref();
        t3_terminal::open(&mut app, tx, &other);
        assert_eq!(reopen(&mut app, tx, &first, &fixtures.project, None, false), first);
        assert!(crate::is_unsent(&app, &other));
        t3_prefs::client::update(&mut app, tx, |settings| settings.confirm_terminal_close = false);
        crate::discard_unsent(&mut app, tx, &first);
        assert!(crate::is_unsent(&app, &first));
        assert!(t3_terminal::has_sessions(&app, &first));
        assert!(t3_terminal::has_sessions(&app, &other));
        t3_prefs::flush(&app);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pending_keys_and_saved_secrets_explain_the_machine_lock() {
        let mut app = App::default();
        t3_attachments::register(&mut app);
        app.insert(Composer::default());
        let thread = ThreadRef { environment: "a".into(), thread: "t".into() };
        let draft = app.get_mut::<Composer>().draft_mut(&thread);
        draft.keys.intercept(&format!("ghp_{}", "aB3dEF".repeat(6)));
        assert_eq!(
            crate::keeps_machine(&app, &thread),
            Some("Remove pending keys from this draft to switch machines.")
        );

        let file = "/secrets/files/0123456789abcdef0123456789abcdef";
        let prompt = t3_store::saved_secret_text("API_KEY", file);
        *app.get_mut::<Composer>().draft_mut(&thread) = crate::Draft::new(&prompt, vec![], true);
        assert_eq!(
            crate::keeps_machine(&app, &thread),
            Some("This draft uses secrets saved on the current machine.")
        );
        assert_eq!(crate::keeps_project(&app, &thread), None);
    }

    #[test]
    fn an_upload_pins_the_draft_to_its_machine() {
        let mut app = App::default();
        let mut tx = Tx::default();
        t3_store::register(&mut app);
        t3_attachments::register(&mut app);
        t3_branch::register(&mut app);
        t3_branch::keep_machine_while(&mut app, crate::keeps_machine);
        app.insert(Composer::default());
        let thread = ThreadRef { environment: "a".into(), thread: "t".into() };
        t3_branch::begin_draft(&mut app, &mut tx, &thread, "one".into());
        let file =
            t3_store::Attachment { id: "upload".into(), kind: "file".into(), ..Default::default() };
        t3_attachments::put_back(&mut app, &mut tx, &thread, vec![file]);
        assert_eq!(
            crate::keeps_machine(&app, &thread),
            Some("Remove attachments from this draft to switch machines.")
        );
        assert_eq!(crate::keeps_project(&app, &thread), None);
        t3_branch::move_draft(&mut app, &mut tx, &thread, &"b".into(), &"two".into());
        assert!(t3_branch::draft(&app, &thread).is_some());
        assert_eq!(t3_attachments::count(&app, &thread), 1);
    }
}

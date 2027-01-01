//! A failed turn can point at a folder which has since come back, or been replaced.

use std::collections::HashMap;
use std::time::Instant;

use rune::{El, Tx, el, text};
use serde_json::json;
use t3_composer_layer::{Action, Item, Order};
use t3_core::{App, RpcError, ThreadRef, intent};
use t3_prefs::{server, t};
use t3_store::{Id, Store};
use t3_ui::{Confirm, Icon, Toast, Tone, confirm, font, toast};

pub(crate) const ROW: &str = "workspace";

const PREFIX: &str = "This thread's workspace folder no longer exists or is not a directory: ";
const LEGACY: &str = ". Restore the folder at this path before retrying.";

/// Also the request for the palette to choose a replacement on the thread's machine.
#[derive(Clone, Debug, PartialEq)]
pub struct MissingWorkspace {
    pub thread: ThreadRef,
    pub path: String,
    run: Option<Id>,
    project: Option<Id>,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Checking(Instant),
    Missing,
    Clear,
    Moving(Instant),
}

#[derive(Default)]
struct Recovery(HashMap<ThreadRef, (MissingWorkspace, State)>);

pub(crate) fn register(app: &mut App) {
    app.insert(Recovery::default());
    // The folder might return while the machine is away. Recheck it on reconnect.
    app.on::<intent::Disconnected>(|app, _, intent::Disconnected(environment)| {
        app.get_mut::<Recovery>().0.retain(|thread, _| &thread.environment != environment);
    });
}

fn checked(answer: Result<serde_json::Value, RpcError>) -> State {
    match answer {
        // A lost connection says nothing about whether the missing folder came back.
        Err(RpcError::Disconnected(_) | RpcError::Interrupted) => State::Missing,
        // A connection without filesystem read permission must still be able to send.
        Err(_) => State::Clear,
        Ok(value) if value["entries"][0]["kind"] == "directory" => State::Clear,
        Ok(_) => State::Missing,
    }
}

fn failure(app: &App, thread: &ThreadRef) -> Option<MissingWorkspace> {
    let store = app.get::<Store>();
    let row = store.thread(thread)?;
    let path = row.last_error.as_deref()?.strip_prefix(PREFIX)?;
    let path = path.strip_suffix(LEGACY).unwrap_or(path);
    let project = store.project(&thread.environment, &row.project_id)?;
    let root = &project.workspace_root;
    if path.is_empty() || row.worktree_path.as_deref().unwrap_or(root) != path {
        return None;
    }
    let change_project =
        row.worktree_path.is_none() && !server::is_scratch(app, &thread.environment, root);
    Some(MissingWorkspace {
        thread: thread.clone(),
        path: path.to_owned(),
        run: row.latest_run_id.clone(),
        project: change_project.then(|| row.project_id.clone()),
    })
}

impl MissingWorkspace {
    fn state(&self, app: &App) -> Option<State> {
        let (known, state) = app.get::<Recovery>().0.get(&self.thread)?;
        (known == self).then_some(*state)
    }

    fn set(&self, app: &mut App, state: State) {
        app.get_mut::<Recovery>().0.insert(self.thread.clone(), (self.clone(), state));
    }

    fn check(&self, app: &mut App, tx: &mut Tx) {
        if !app.environments.contains_key(&self.thread.environment)
            || failure(app, &self.thread).as_ref() != Some(self)
            || matches!(self.state(app), Some(State::Checking(_) | State::Moving(_)))
        {
            return;
        }
        let checking = State::Checking(Instant::now());
        self.set(app, checking);
        tx.animated();
        let request = self.clone();
        let input = json!({"paths":[self.path]});
        app.call(
            &self.thread.environment,
            "filesystem.getMetadata",
            input,
            move |app, tx, answer| {
                if request.state(app) != Some(checking) {
                    return;
                }
                request.set(app, checked(answer));
                tx.animated();
            },
        );
    }

    fn can_move(&self, app: &App) -> bool {
        let Some(row) = app.get::<Store>().thread(&self.thread) else { return false };
        app.environments.contains_key(&self.thread.environment)
            && !row.is_archived()
            && !row.is_subagent()
            && row.handoff.as_ref().is_none_or(|it| &*it.state == "failed")
            && server::capability(app, &self.thread.environment, "threadWorkspaceMoves")
    }

    fn confirm_leave(&self, app: &mut App, tx: &mut Tx) {
        let request = self.clone();
        let body = "This thread will continue in an empty folder. Its conversation stays here.";
        let question = Confirm::new(t(app, "Continue without project", &[]))
            .body(t(app, body, &[]))
            .action(t(app, "Continue", &[]))
            .on_confirm(move |app, tx| request.choose(app, tx, None));
        confirm(app, tx, question);
    }

    /// The picker can outlive the failure that opened it.
    pub fn choose(&self, app: &mut App, tx: &mut Tx, folder: Option<String>) {
        if failure(app, &self.thread).as_ref() != Some(self)
            || !self.can_move(app)
            || self.state(app) != Some(State::Missing)
        {
            return;
        }
        let success = if self.project.is_some() && folder.is_some() {
            "Project folder updated"
        } else {
            "Thread workspace updated"
        };
        let target = match folder {
            Some(path) if self.project.is_some() => json!({"type":"project-directory","path":path}),
            Some(path) => json!({"type":"directory","path":path}),
            None if app
                .get::<Store>()
                .thread(&self.thread)
                .is_some_and(|it| it.lineage.side_chat) =>
            {
                return;
            }
            None => json!({"type":"scratch"}),
        };
        let moving = State::Moving(Instant::now());
        self.set(app, moving);
        tx.animated();
        let request = self.clone();
        let input = json!({"threadId":self.thread.thread,"target":target});
        app.call(
            &self.thread.environment,
            "threads.moveWorkspace",
            input,
            move |app, tx, result| {
                if request.state(app) != Some(moving) {
                    return;
                }
                let message = match result {
                    Ok(_) => {
                        request.set(app, State::Clear);
                        Toast::success(t(app, success, &[]))
                    }
                    Err(why) => {
                        request.set(app, State::Missing);
                        Toast::error(t(app, "Could not change the workspace.", &[]))
                            .description(why.to_string())
                    }
                };
                toast(app, tx, message);
                tx.animated();
            },
        );
    }
}

pub(crate) fn blocked(app: &App, thread: &ThreadRef) -> bool {
    failure(app, thread).is_some_and(|it| it.state(app) != Some(State::Clear))
}

/// Looks whether the folder is still gone, once for each failure on screen.
pub(crate) fn watch(app: &App, thread: &ThreadRef) -> Option<El> {
    let request = failure(app, thread)?;
    let is_new = app.environments.contains_key(&thread.environment) && request.state(app).is_none();
    let key = format!("check-workspace-{}", request.run.as_deref().unwrap_or_default());
    is_new.then(|| {
        el().key(key)
            .absolute(0.0, 0.0)
            .on_mount(move |app: &mut App, tx: &mut Tx| request.check(app, tx))
    })
}

pub(crate) fn item(app: &App, thread: &ThreadRef) -> Option<Item> {
    if !app.environments.contains_key(&thread.environment) {
        return None;
    }
    let request = failure(app, thread)?;
    let state = request.state(app).filter(|it| *it != State::Clear)?;
    let off = match state {
        State::Moving(_) => Some(t(app, "Moving the thread", &[])),
        State::Checking(_) => Some(t(app, "Checking…", &[])),
        State::Missing | State::Clear => None,
    };
    type Press = Box<dyn Fn(&mut App, &mut Tx)>;
    let action = |label: &str, press: Press| {
        Action::new(t(app, label, &[]), press).disabled_because(off.clone())
    };
    let title = t(app, "Workspace folder missing", &[]);
    let path = text(request.path.clone()).font(font::MONO).color(app.colors.text_muted).wrap();
    let item = Item::new(ROW, Order::Stops, Icon::TriangleAlert, title)
        .tone(Tone::Warning)
        .short(t(app, "a missing folder", &[]))
        .body(path);
    let check = if matches!(state, State::Checking(_)) { "Checking…" } else { "Check again" };
    let again = request.clone();
    let item = item.action(action(check, Box::new(move |app, tx| again.check(app, tx))));
    if !request.can_move(app) {
        return Some(item);
    }
    let item = if app.get::<Store>().thread(thread)?.lineage.side_chat {
        item
    } else {
        let leave = request.clone();
        let leave = Box::new(move |app: &mut App, tx: &mut Tx| leave.confirm_leave(app, tx));
        item.action(action("Continue without project", leave))
    };
    let label = if request.project.is_some() { "Change project folder" } else { "Choose folder" };
    let choose = Box::new(move |app: &mut App, tx: &mut Tx| app.emit(tx, request.clone()));
    Some(item.action(action(label, choose).main()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use t3_store::fixtures;

    #[test]
    fn checking_distinguishes_a_returned_folder_from_a_lost_connection() {
        assert!(checked(Ok(json!({"entries":[null]}))) == State::Missing);
        assert!(checked(Ok(json!({"entries":[{"kind":"file"}]}))) == State::Missing);
        assert!(checked(Err(RpcError::Disconnected("offline".into()))) == State::Missing);
        assert!(checked(Err(RpcError::Failed(json!({})))) == State::Clear);
        assert!(checked(Ok(json!({"entries":[{"kind":"directory"}]}))) == State::Clear);
    }

    #[test]
    fn only_the_current_failure_blocks_its_folder_until_recovery() {
        let mut app = App::default();
        t3_store::register(&mut app);
        t3_prefs::register_in(&mut app, &std::env::temp_dir().join(t3_store::new_id().as_ref()));
        register(&mut app);
        let thread = fixtures::fill(&mut app).long;
        let mut tx = Tx::default();
        let path = "/home/dev/.worktrees/atlas/search";
        let patch = json!({"lastError":format!("{PREFIX}{path}{LEGACY}")});
        fixtures::patch(&mut app, &mut tx, &thread.thread, patch);
        let missing = failure(&app, &thread).unwrap();
        assert_eq!(missing.path, path);
        assert!(missing.project.is_none());
        assert!(blocked(&app, &thread));
        missing.set(&mut app, State::Clear);
        assert!(!blocked(&app, &thread));
        app.emit(&mut tx, intent::Disconnected("another".into()));
        assert!(!blocked(&app, &thread));
        app.emit(&mut tx, intent::Disconnected(thread.environment.clone()));
        assert!(blocked(&app, &thread));
        missing.set(&mut app, State::Clear);
        fixtures::patch(&mut app, &mut tx, &thread.thread, json!({"latestRunId":"new"}));
        assert!(blocked(&app, &thread));
        fixtures::patch(&mut app, &mut tx, &thread.thread, json!({"worktreePath":null}));
        assert!(!blocked(&app, &thread));
        fixtures::patch(
            &mut app,
            &mut tx,
            &thread.thread,
            json!({"lastError":format!("{PREFIX}/home/dev/atlas")}),
        );
        assert_eq!(failure(&app, &thread).unwrap().project.as_deref(), Some("atlas"));
    }
}

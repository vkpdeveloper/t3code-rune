//! Deleting a thread, and with the last one in a worktree the worktree itself, by the rules of the
//! web app's `useThreadActions.ts`.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use rune::Tx;
use serde_json::{Value, json};
use t3_core::{App, RpcError, ThreadRef};
use t3_machines::live::grants;
use t3_prefs::server::{self, WorktreeCleanup};
use t3_prefs::t;
use t3_store::{Done, Store};
use t3_ui::{Confirm, Toast, after, confirm, is_confirming, toast};

const ANOTHER_QUESTION: Duration = Duration::from_millis(200);

#[derive(Clone)]
struct Worktree {
    thread: ThreadRef,
    /// The project's own folder, which Git is run in.
    project: String,
    path: String,
    /// The thread, and the side chats and subagents the server deletes with it.
    leaving: HashSet<String>,
}

/// Deletes a thread. When nothing else uses its worktree, this first asks whether to delete that
/// too. `leave` runs once nothing is left to ask, `done` when the server has answered. Neither runs
/// when the person cancels, which deletes nothing.
pub fn delete_thread(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    leave: impl FnOnce(&mut App, &mut Tx) + Send + 'static,
    done: impl Done + Send,
) {
    let target = thread.clone();
    let delete = move |app: &mut App, tx: &mut Tx, worktree: Option<Worktree>| {
        leave(app, tx);
        t3_store::delete_thread(app, tx, &target, move |app: &mut App, tx: &mut Tx, result| {
            if let Some(worktree) = worktree.filter(|_| result.is_ok()) {
                // Another thread may have moved in while the question was open.
                if_unused(app, tx, worktree, |app, _, worktree| {
                    if let Some(worktree) = worktree {
                        remove(app, worktree);
                    }
                });
            }
            done(app, tx, result);
        });
    };
    let Some(mut worktree) = deletable(app, thread) else { return delete(app, tx, None) };
    let family = json!({ "threadId": &*thread.thread });
    let method = "orchestration.getThreadFamily";
    app.call(&thread.environment, method, family, move |app, tx, reply| {
        worktree.leaving = leaving(&worktree.thread.thread, &reply.unwrap_or_default());
        if_unused(app, tx, worktree, move |app, tx, worktree| match worktree {
            Some(worktree) => ask(app, tx, worktree, delete),
            None => delete(app, tx, None),
        });
    });
}

/// The thread's worktree, unless this connection may not remove it or the server does so itself.
fn deletable(app: &App, thread: &ThreadRef) -> Option<Worktree> {
    let store = app.get::<Store>();
    let row = store.thread(thread)?;
    let path = row.worktree_path.as_deref()?.trim();
    let project = store.project(&thread.environment, &row.project_id)?;
    let allowed = grants(app, &thread.environment).source_control;
    if path.is_empty()
        || !allowed
        || server::is_scratch(app, &thread.environment, &project.workspace_root)
    {
        return None;
    }
    let settings = server::project_settings(app, &thread.environment, &project.id);
    let automatic = match &settings.worktree_cleanup {
        Some(WorktreeCleanup::Custom { rules }) => rules.worktree_on_delete,
        Some(WorktreeCleanup::Off) => false,
        None => settings.storage_cleanup.worktrees.worktree_on_delete,
    };
    (!automatic).then(|| Worktree {
        thread: thread.clone(),
        project: project.workspace_root.clone(),
        path: path.to_owned(),
        leaving: HashSet::new(),
    })
}

/// The server deletes a thread's side chats and subagents with it, and theirs.
fn leaving(thread: &str, family: &Value) -> HashSet<String> {
    let rows = family["threads"].as_array().map_or(&[][..], Vec::as_slice);
    let mut all = HashSet::from([thread.to_owned()]);
    loop {
        let before = all.len();
        for row in rows {
            let lineage = &row["lineage"];
            let goes = lineage["sideChat"] == true || lineage["relationshipToParent"] == "subagent";
            let parent = lineage["parentThreadId"].as_str();
            if goes
                && parent.is_some_and(|parent| all.contains(parent))
                && let Some(id) = row["id"].as_str()
            {
                all.insert(id.to_owned());
            }
        }
        if all.len() == before {
            return all;
        }
    }
}

/// Hands the worktree on if no project is in it and no thread stays in it. Only the server knows
/// every thread, archived ones too, so without its answer the worktree counts as used.
fn if_unused(
    app: &mut App,
    tx: &mut Tx,
    worktree: Worktree,
    then: impl FnOnce(&mut App, &mut Tx, Option<Worktree>) + Send + 'static,
) {
    let environment = worktree.thread.environment.clone();
    let shell = app.get::<Store>().shell(&environment);
    let holds_project = shell.is_none_or(|shell| {
        shell.projects().any(|project| is_inside(&worktree.path, &project.workspace_root))
    });
    if holds_project {
        return then(app, tx, None);
    }
    let payload = json!({ "worktreePath": &worktree.path });
    let method = "orchestration.getWorktreeThreadIds";
    app.call(&environment, method, payload, move |app, tx, reply| {
        let unused = reply.is_ok_and(|reply| all_leave(&reply, &worktree.leaving));
        then(app, tx, unused.then_some(worktree));
    });
}

fn all_leave(reply: &Value, leaving: &HashSet<String>) -> bool {
    let leaves = |id: &Value| id.as_str().is_some_and(|id| leaving.contains(id));
    reply["threadIds"].as_array().is_some_and(|ids| ids.iter().all(leaves))
}

/// Whether `path` is `folder` or in it.
fn is_inside(folder: &str, path: &str) -> bool {
    let plain = |path: &str| {
        let path = path.trim();
        let windows = path.starts_with(r"\\") || path.as_bytes().get(1) == Some(&b':');
        let path = if windows { path.replace('\\', "/").to_lowercase() } else { path.to_owned() };
        format!("{}/", path.trim_end_matches('/'))
    };
    plain(path).starts_with(&plain(folder))
}

/// Hands `None` on to delete the thread and keep the worktree. Cancel hands nothing on.
fn ask(
    app: &mut App,
    tx: &mut Tx,
    worktree: Worktree,
    then: impl FnOnce(&mut App, &mut Tx, Option<Worktree>) + Send + 'static,
) {
    if is_confirming(app) {
        return after(app, ANOTHER_QUESTION, move |app, tx| ask(app, tx, worktree, then));
    }
    let only = t(app, "This thread is the only one linked to this worktree:", &[]);
    let body = format!("{only}\n{}", folder_name(&worktree.path));
    let then = Rc::new(Cell::new(Some(then)));
    let answer = move |worktree: Option<Worktree>| {
        let then = then.clone();
        move |app: &mut App, tx: &mut Tx| {
            if let Some(then) = then.take() {
                then(app, tx, worktree.clone());
            }
        }
    };
    // It can follow another question, so Enter must not agree to this one by accident.
    let question = Confirm::new(t(app, "Delete the worktree too?", &[]))
        .body(body)
        .action(t(app, "Delete", &[]))
        .cancel_label(t(app, "Cancel", &[]))
        .danger()
        .unasked()
        .other(t(app, "Keep worktree", &[]), answer(None))
        .on_confirm(answer(Some(worktree)));
    confirm(app, tx, question);
}

fn folder_name(path: &str) -> &str {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Uncommitted work in it goes too: the person has just agreed to delete the folder.
fn remove(app: &mut App, worktree: Worktree) {
    let environment = worktree.thread.environment.clone();
    let payload = json!({ "cwd": &worktree.project, "path": &worktree.path, "force": true });
    app.call(&environment, "vcs.removeWorktree", payload, move |app, tx, reply| {
        if let Err(error) = reply {
            let title = t(app, "Failed to delete worktree", &[]);
            let why = error.to_string();
            let values =
                [("path", folder_name(&worktree.path).into()), ("message", why.as_str().into())];
            let why = t(app, "Could not remove {path}. {message}", &values);
            return toast(app, tx, Toast::error(title).description(why));
        }
        let payload = json!({ "cwd": worktree.project });
        let refreshed = |app: &mut App, tx: &mut Tx, reply: Result<Value, RpcError>| {
            if let Err(error) = reply {
                let title = t(app, "Worktree deleted, but Git status refresh failed", &[]);
                toast(app, tx, Toast::error(title).description(error.to_string()));
            }
        };
        app.call(&worktree.thread.environment, "vcs.refreshStatus", payload, refreshed);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_holds_itself_and_what_is_below_it() {
        assert!(is_inside("/w/one", "/w/one/"));
        assert!(is_inside("/w/one/", "/w/one/app"));
        assert!(!is_inside("/w/one", "/w/one-more"));
        assert!(!is_inside("/w/one", "/w"));
        assert!(is_inside(r"C:\W\One", "c:/w/one/app"));
        assert!(!is_inside("/w/One", "/w/one"));
    }

    #[test]
    fn side_chats_and_subagents_leave_with_their_thread_but_forks_stay() {
        let row = |id: &str, parent: &str, side: bool, relation: &str| {
            json!({ "id": id, "lineage": {
                "parentThreadId": parent, "sideChat": side, "relationshipToParent": relation,
            } })
        };
        let family = json!({ "threads": [
            row("deeper", "agent", false, "subagent"),
            row("agent", "main", false, "subagent"),
            row("chat", "main", true, "fork"),
            row("fork", "main", false, "fork"),
        ] });
        let leaving = leaving("main", &family);
        assert_eq!(leaving, ["main", "agent", "deeper", "chat"].map(String::from).into());

        assert!(all_leave(&json!({ "threadIds": ["main", "chat"] }), &leaving));
        assert!(all_leave(&json!({ "threadIds": [] }), &leaving));
        assert!(!all_leave(&json!({ "threadIds": ["main", "fork"] }), &leaving));
        // A server that does not say keeps the folder.
        assert!(!all_leave(&json!({}), &leaving));
    }
}

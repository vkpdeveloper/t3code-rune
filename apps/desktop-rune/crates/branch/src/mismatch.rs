//! A thread remembers its branch even when another checkout changes the project folder.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use rune::Tx;
use serde_json::json;
use t3_composer_layer::{Action, Item, Order};
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_ui::{Icon, Toast, Tone, toast};

use crate::{Branches, actions, checkout, place::Place};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Change {
    thread: ThreadRef,
    cwd: String,
    previous: String,
    current: String,
}

#[derive(Default)]
pub(crate) struct Notices {
    revealed: RefCell<HashMap<ThreadRef, Change>>,
    dismissed: HashSet<Change>,
    pub(super) restoring: HashSet<ThreadRef>,
}

fn mismatch(app: &App, thread: &ThreadRef) -> Option<Change> {
    let place = Place::of(app, thread)?;
    if !place.started
        || place.draft.is_some()
        || place.worktree.is_some()
        || !app.environments.contains_key(place.environment())
        || app.get::<Branches>().holds.contains_key(thread)
    {
        return None;
    }
    let status = checkout::status(app, place.environment(), place.root())?;
    let current = status.branch.as_ref()?;
    let previous = place.branch?;
    if !status.is_repo || current.is_empty() || previous.is_empty() || current == previous {
        return None;
    }
    Some(Change {
        thread: thread.clone(),
        cwd: place.root().to_owned(),
        previous: previous.to_owned(),
        current: current.clone(),
    })
}

/// Reveal on the first words or attachment, and keep it visible if the draft is cleared.
pub fn branch_notice(app: &App, thread: &ThreadRef, has_content: bool) -> Option<Item> {
    let notices = &app.get::<Branches>().notices;
    let mut revealed = notices.revealed.borrow_mut();
    let Some(change) = mismatch(app, thread) else {
        // A later change back to the same branch should wait for a draft again.
        revealed.remove(thread);
        return None;
    };
    if notices.dismissed.contains(&change) {
        return None;
    }
    if revealed.get(thread) != Some(&change) {
        if !has_content {
            return None;
        }
        revealed.insert(thread.clone(), change.clone());
    }
    let busy = notices.restoring.contains(thread);
    let args = [
        ("previous", change.previous.as_str().into()),
        ("current", change.current.as_str().into()),
    ];
    let title = t(app, "Branch changed from {previous}", &args);
    let help =
        t(app, "This thread last ran on {previous}. Sending will continue on {current}.", &args);
    let label = t(app, if busy { "Restoring..." } else { "Restore branch" }, &[]);
    let key = format!("branch-{}-{}", change.previous, change.current);
    let pick = change.clone();
    let restore = Action::new(label.clone(), move |app, tx| restore(app, tx, &pick));
    Some(
        Item::new(key, Order::Stops, Icon::GitBranch, title)
            .tone(Tone::Warning)
            .short(t(app, "another branch", &[]))
            .detail(help)
            .action(restore.main().disabled_because(busy.then_some(label)))
            .close(move |app, tx| {
                app.get_mut::<Branches>().notices.dismissed.insert(change.clone());
                tx.animated();
            }),
    )
}

/// Require an explicit clean result from the same checkout, even if the live status was clean.
fn blocked(status: &serde_json::Value, current: &str) -> Option<&'static str> {
    if status["refName"] != current {
        Some("Branch changed")
    } else if status["hasWorkingTreeChanges"] != false {
        Some("Commit or stash your changes before switching branches.")
    } else {
        None
    }
}

fn restore(app: &mut App, tx: &mut Tx, change: &Change) {
    if mismatch(app, &change.thread).as_ref() != Some(change)
        || !app.get_mut::<Branches>().notices.restoring.insert(change.thread.clone())
    {
        return;
    }
    tx.animated();
    let input = json!({"cwd":change.cwd,"localOnly":true});
    let requested = change.clone();
    actions::request(
        app,
        tx,
        &change.thread.environment,
        "vcs.refreshStatus",
        input,
        move |app, tx, answer| {
            let change = requested;
            let thread = &change.thread;
            if mismatch(app, thread).as_ref() != Some(&change) {
                app.get_mut::<Branches>().notices.restoring.remove(thread);
                return;
            }
            let error = match answer {
                Err(error) => Some(error.to_string()),
                Ok(status) => blocked(&status, &change.current).map(|reason| t(app, reason, &[])),
            };
            if let Some(error) = error {
                app.get_mut::<Branches>().notices.restoring.remove(thread);
                let title = t(app, "Failed to switch checkout", &[]);
                return toast(app, tx, Toast::error(title).description(error));
            }
            // The thread is already on this branch. Only the checkout needs to move.
            let payload = json!({"cwd":change.cwd,"refName":change.previous});
            let picked = thread.clone();
            actions::request(
                app,
                tx,
                &thread.environment,
                "vcs.switchRef",
                payload,
                move |app, tx, result| {
                    app.get_mut::<Branches>().notices.restoring.remove(&picked);
                    if let Err(error) = result {
                        let title = t(app, "Failed to switch checkout", &[]);
                        toast(app, tx, Toast::error(title).description(error.to_string()));
                    }
                    checkout::refresh(app, &picked.environment, &change.cwd);
                    tx.animated();
                },
            );
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_restore_over_work_or_an_unexpected_checkout() {
        let clean = json!({"refName":"main","hasWorkingTreeChanges":false});
        assert!(blocked(&clean, "main").is_none());
        assert!(blocked(&clean, "another").is_some());
        assert!(blocked(&json!({"refName":"main","hasWorkingTreeChanges":true}), "main").is_some());
        assert!(blocked(&json!({"refName":"main"}), "main").is_some());
        assert!(blocked(&json!({"refName":null,"hasWorkingTreeChanges":false}), "main").is_some());
    }
}

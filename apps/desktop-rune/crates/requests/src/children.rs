//! The subagents and side chats below a thread that wait for the person.

use std::collections::HashSet;

use rune::{El, col, row, text};
use t3_core::{App, Route, ThreadRef, intent};
use t3_prefs::t;
use t3_store::{Store, Thread, ThreadStatus};
use t3_ui::{Button, ButtonSize, font};

use crate::{approval, question, state};

#[derive(Clone, Debug, PartialEq)]
pub struct WaitingChild {
    pub thread: ThreadRef,
    pub title: String,
    pub side_chat: bool,
    /// It waits for an approval, else for an answer.
    pub approval: bool,
}

/// All that a helper waits for, with what answers it, for a list that names the helper itself. None
/// until its conversation is here: it has to be open, see [`t3_store::open_thread`].
pub fn helper_requests(app: &App, helper: &ThreadRef, room: f32) -> Option<El> {
    let detail = app.get::<Store>().detail(helper)?;
    let approvals = detail.pending_requests();
    let mut parts: Vec<El> =
        approvals.iter().filter_map(|pending| approval::brief(app, helper, pending)).collect();
    let questions = detail.pending_questions();
    parts.extend(questions.first().map(|it| question::brief(app, helper, it, room)));
    let items = state::waiting_items(detail);
    parts.extend((!items.is_empty()).then(|| on_its_own_box(app, helper)));
    (!parts.is_empty()).then(|| col().w_full().gap(12.0).children(parts))
}

/// A secret or a machine link is answered on the helper's own message box, which protects what is
/// typed into it.
fn on_its_own_box(app: &App, helper: &ThreadRef) -> El {
    let of = helper.clone();
    let words = text(t(app, "Asks for a secret or a machine link", &[]));
    let open = Button::new(t(app, "Open thread", &[]))
        .key(format!("helper-open-{}", helper.thread))
        .size(ButtonSize::Sm)
        .on_press(move |app, tx| app.emit(tx, intent::Navigate(Route::Thread(of.clone()))));
    row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(words.font(font::SMALL).color(app.colors.text_muted).grow(1.0).w(0.0))
        .child(open.build(app))
}

/// Every thread at any depth below this one that waits for the person, the nearest first. Tasks
/// handed to another environment are below it too.
pub fn waiting_children(app: &App, thread: &ThreadRef) -> Vec<WaitingChild> {
    let store = app.get::<Store>();
    let all = store.shells().flat_map(|(id, shell)| shell.threads().map(move |it| (id, it)));
    let asking =
        all.filter(|(_, child)| !child.is_archived() && child.request_to_parent().is_some());
    let mut found: Vec<_> = asking
        .filter_map(|(environment, child)| {
            let at = ThreadRef { environment: environment.clone(), thread: child.id.clone() };
            let depth = depth_below(store, &at, child, thread)?;
            let approval = store.status(&at) == ThreadStatus::Approval;
            let side_chat = child.lineage.side_chat;
            let shown =
                WaitingChild { thread: at, title: child.title.clone(), side_chat, approval };
            Some(((depth, child.created_at), shown))
        })
        .collect();
    found.sort_by_key(|(key, _)| *key);
    found.into_iter().map(|(_, child)| child).collect()
}

/// How many threads up from `child` the other one is.
fn depth_below(store: &Store, at: &ThreadRef, child: &Thread, above: &ThreadRef) -> Option<usize> {
    let mut seen = HashSet::new();
    let mut next = parent(at, child)?;
    while next != *at && seen.insert(next.clone()) {
        if next == *above {
            return Some(seen.len());
        }
        next = parent(&next, store.thread(&next)?)?;
    }
    None
}

fn parent(at: &ThreadRef, child: &Thread) -> Option<ThreadRef> {
    let lineage = &child.lineage;
    if (child.is_subagent() || lineage.side_chat)
        && let Some(parent) = &lineage.parent_thread_id
    {
        return Some(ThreadRef { environment: at.environment.clone(), thread: parent.clone() });
    }
    let from = child.delegated_from.as_ref()?;
    let environment = from.environment_id.as_ref().unwrap_or(&at.environment);
    Some(ThreadRef { environment: environment.clone(), thread: from.thread_id.clone() })
}

#[cfg(test)]
mod tests {
    use rune::Tx;
    use serde_json::{Value, json};
    use t3_store::fixtures;

    use super::*;

    #[test]
    fn finds_who_waits_below_a_thread() {
        let mut app = App::default();
        t3_store::register(&mut app);
        let thread = fixtures::fill(&mut app).long;
        let mut patch = |id: &str, patch: Value| {
            fixtures::patch(&mut app, &mut Tx::default(), id, patch);
        };
        let request = |kind: &str| json!({ "id": "r", "kind": kind, "createdAt": "2026-12-25T01:36:03.127Z" });
        let below = |parent: &str| json!({ "parentThreadId": parent, "relationshipToParent": "subagent", "rootThreadId": "long" });
        patch("agent", json!({ "pendingRuntimeRequest": request("user_input") }));
        // A subagent of the subagent.
        patch(
            "waiting",
            json!({ "lineage": below("agent"), "pendingRuntimeRequest": request("command") }),
        );
        patch(
            "issue",
            json!({
                "lineage": { "parentThreadId": "long", "sideChat": true, "rootThreadId": "long" },
                "pendingRuntimeRequest": request("user_input"),
            }),
        );
        // A provider's own subagent asks through its parent, and a fork asks for itself.
        patch(
            "plan",
            json!({
                "lineage": below("long"), "creationSource": "provider",
                "pendingRuntimeRequest": request("command"),
            }),
        );
        patch("fork", json!({ "pendingRuntimeRequest": request("command") }));
        let remote = ThreadRef { environment: "other".into(), thread: "long".into() };
        patch("long", json!({ "delegatedFrom": { "environmentId": "other", "threadId": "long" } }));

        let found = waiting_children(&app, &thread);
        assert_eq!(waiting_children(&app, &remote), found);
        let found: Vec<_> =
            found.iter().map(|it| (&*it.thread.thread, it.approval, it.side_chat)).collect();
        // The agent's own subagent wants an approval, which outranks the agent's question.
        assert_eq!(
            found,
            [("issue", false, true), ("agent", true, false), ("waiting", true, false)]
        );
    }
}

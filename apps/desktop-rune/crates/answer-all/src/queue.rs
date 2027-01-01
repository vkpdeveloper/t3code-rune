//! Who waits for the person, and what each of them asks.

use std::sync::Arc;

use t3_core::{App, ThreadRef};
use t3_requests::{waiting_children, waiting_items};
use t3_store::{Id, InteractionMode, Item, ItemBody, ProposedPlan, Store, ThreadDetail};

/// A request, by the thread it is in and its own id.
pub type Key = (ThreadRef, Id);

const PLAN: &str = "plan:";
/// Stands for whatever a thread asks while that is not known.
pub const ANY: &str = "any";

/// A thread to answer. What a helper or a side chat asks is answered in its own thread.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub thread: ThreadRef,
    /// The thread in the list it belongs to, when that is another one.
    pub above: Option<ThreadRef>,
    pub side_chat: bool,
    /// Nothing is blocked, but its plan is ready.
    plan: bool,
}

impl Target {
    pub fn of(thread: ThreadRef) -> Self {
        Self { thread, above: None, side_chat: false, plan: false }
    }
}

/// Why a request needs its whole thread.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Why {
    Secret,
    Link,
    Form,
    Guest,
    /// The agent that asked is gone.
    Gone,
    Other,
}

#[derive(Clone, Debug)]
pub enum Ask {
    /// The id of a request and the item that says what it asks.
    Approval(Id, Arc<Item>),
    Question(Id, Arc<Item>),
    Plan(Arc<Item>),
    Elsewhere(Id, Why),
    /// The conversation is still on its way.
    Loading,
}

impl Ask {
    pub fn id(&self) -> Id {
        match self {
            Self::Approval(id, _) | Self::Question(id, _) | Self::Elsewhere(id, _) => id.clone(),
            Self::Plan(item) => plan(item).map_or(ANY.into(), |plan| plan_key(&plan.plan_id)),
            Self::Loading => ANY.into(),
        }
    }
}

pub fn plan(item: &Item) -> Option<&ProposedPlan> {
    match &item.body {
        ItemBody::ProposedPlan(plan) => Some(plan),
        _ => None,
    }
}

fn plan_key(id: &str) -> Id {
    format!("{PLAN}{id}").into()
}

/// The plan a request id stands for.
pub fn plan_id(request: &str) -> Option<&str> {
    request.strip_prefix(PLAN)
}

/// Every thread to answer: those where an agent is stopped, the longest wait first, then those
/// whose plan is ready.
pub fn targets(app: &App) -> Vec<Target> {
    let store = app.get::<Store>();
    let mut found: Vec<Target> = Vec::new();
    for thread in t3_sidebar::waiting_threads(app) {
        let Some(shell) = store.thread(&thread) else { continue };
        let own =
            shell.wants_approval() || shell.wants_input() || shell.pending_guest_message_count > 0;
        let itself = own.then(|| Target::of(thread.clone()));
        let below = waiting_children(app, &thread).into_iter().map(|child| Target {
            above: Some(thread.clone()),
            side_chat: child.side_chat,
            ..Target::of(child.thread)
        });
        for target in itself.into_iter().chain(below) {
            if !found.iter().any(|known| known.thread == target.thread) {
                found.push(target);
            }
        }
    }
    let mut plans: Vec<_> = store
        .threads()
        .filter(|(environment, thread)| {
            app.environments.contains_key(*environment)
                && thread.has_actionable_proposed_plan
                && thread.interaction_mode == InteractionMode::Plan
                && thread.is_listed()
                && !thread.is_archived()
                && !thread.is_settled()
                && thread.snoozed_until.is_none()
                && !thread.is_working()
        })
        .map(|(environment, thread)| {
            let id = ThreadRef { environment: environment.clone(), thread: thread.id.clone() };
            (thread.active_at(), id)
        })
        .filter(|(_, thread)| !found.iter().any(|known| known.thread == *thread))
        .collect();
    plans.sort();
    let plans = plans.into_iter().map(|(_, thread)| Target { plan: true, ..Target::of(thread) });
    found.extend(plans);
    found
}

/// The first thing a thread asks that `is_done` does not know, or `shown` while that is open. None
/// when all of it is done.
pub fn ask(
    app: &App,
    target: &Target,
    shown: Option<&str>,
    is_done: impl Fn(&str) -> bool,
) -> Option<Ask> {
    if is_done(ANY) {
        return None;
    }
    let store = app.get::<Store>();
    let shell = store.thread(&target.thread)?;
    let detail = store.detail(&target.thread).filter(|detail| detail.is_loaded());
    if target.plan {
        let Some(detail) = detail else { return Some(Ask::Loading) };
        let ready = detail.items().rev().find(|item| {
            plan(item).is_some_and(|plan| {
                t3_timeline_cards::can_implement_plan(app, &target.thread, plan)
            })
        });
        return ready.map(|item| Ask::Plan(item.clone())).filter(|ask| !is_done(&ask.id()));
    }
    let pending = shell.pending_runtime_request.as_ref().map(|request| request.id.clone());
    let Some(detail) = detail else {
        let known = pending.is_some_and(|id| is_done(&id));
        return (!known).then_some(Ask::Loading);
    };
    let mut open = asks(detail);
    open.retain(|ask| !is_done(&ask.id()));
    if !open.is_empty() {
        let at = open.iter().position(|ask| Some(&*ask.id()) == shown);
        return Some(open.swap_remove(at.unwrap_or(0)));
    }
    // The list can be a moment behind the conversation, or ask for what this cannot read.
    let is_over = |id: &Id| {
        is_done(id) || detail.request(id).is_some_and(|request| &*request.status != "pending")
    };
    let other: Option<(Id, Why)> = if let Some(id) = pending.filter(|id| !is_over(id)) {
        Some((id, Why::Other))
    } else if shell.pending_guest_message_count > 0 {
        Some(("guest".into(), Why::Guest))
    } else {
        let waits = shell.pending_runtime_request.is_none() && shell.wants_input();
        waits.then(|| ("action".into(), Why::Other))
    };
    other.filter(|(id, _)| !is_done(id)).map(|(id, why)| Ask::Elsewhere(id, why))
}

fn asks(detail: &ThreadDetail) -> Vec<Ask> {
    let approvals = detail.pending_requests().into_iter().map(|pending| {
        if t3_requests::is_live(&pending) {
            Ask::Approval(pending.id, pending.item)
        } else {
            Ask::Elsewhere(pending.id, Why::Gone)
        }
    });
    let questions = detail.pending_questions().into_iter().map(|pending| {
        let request = detail.request(&pending.id);
        if request.is_some_and(|it| &*it.response_capability.kind == "not_resumable") {
            Ask::Elsewhere(pending.id, Why::Gone)
        } else if is_form(&pending.item) {
            Ask::Elsewhere(pending.id, Why::Form)
        } else {
            Ask::Question(pending.id, pending.item)
        }
    });
    let items = waiting_items(detail).into_iter().map(|item| {
        let why = match item.body {
            ItemBody::SecretRequest(_) => Why::Secret,
            _ => Why::Link,
        };
        Ask::Elsewhere(item.id.clone(), why)
    });
    approvals.chain(questions).chain(items).collect()
}

/// Fields that are filled in already, or more choices than there are number keys.
fn is_form(item: &Item) -> bool {
    let ItemBody::UserInputRequest(request) = &item.body else { return true };
    request.questions.is_empty()
        || request.questions.iter().any(|it| it.initial_answer.is_some() || it.options.len() > 8)
}

/// Whether a request can no longer be answered. None while that is not known.
pub fn is_over(app: &App, (thread, request): &Key) -> Option<bool> {
    let store = app.get::<Store>();
    let detail = store.detail(thread).filter(|detail| detail.is_loaded());
    let Some(detail) = detail else {
        let shell = store.shell(&thread.environment)?;
        return (shell.is_loaded() && !shell.is_stale() && store.thread(thread).is_none())
            .then_some(true);
    };
    if let Some(id) = plan_id(request) {
        let free = store.thread(thread).is_some_and(|shell| !shell.is_working());
        return Some(!free || detail.plan(id).is_none_or(|plan| &*plan.status != "active"));
    }
    Some(detail.request(request).is_none_or(|request| &*request.status != "pending"))
}

/// What the agent said last, before it asked.
pub fn said(app: &App, thread: &ThreadRef) -> String {
    let Some(detail) = app.get::<Store>().detail(thread) else { return String::new() };
    let said = detail.items().rev().find_map(|item| match &item.body {
        ItemBody::AssistantMessage(message) if !message.text.trim().is_empty() => {
            Some(crate::judge::last_words(&message.text))
        }
        _ => None,
    });
    said.unwrap_or_default()
}

/// Opens and closes conversations so that exactly `wanted` are followed.
pub fn follow(app: &mut App, before: &[ThreadRef], wanted: &[ThreadRef]) {
    for thread in wanted.iter().filter(|thread| !before.contains(thread)) {
        t3_store::open_thread(app, thread);
    }
    for thread in before.iter().filter(|thread| !wanted.contains(thread)) {
        t3_store::close_thread(app, thread);
    }
}

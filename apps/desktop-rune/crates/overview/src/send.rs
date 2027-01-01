//! What goes to an agent from its tile: a message, an answer, or a decision on what it wants to do.

use rune::{TextEdit, Tx};
use serde_json::{Map, Value};
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_store::{
    Answers, ApprovalRequest, Decision, Id, ItemBody, NewMessage, PendingQuestion,
    PendingRequestItem, Question, SendMode, Store, ThreadDetail,
};
use t3_ui::{Toast, toast};

use crate::{Overview, focus};

/// What the line of a tile is for now.
#[derive(Clone, Debug, PartialEq)]
pub enum Takes {
    Message,
    Answer {
        request: Id,
        question: Id,
    },
    /// Words go along with Decline. Enter never decides.
    Decision,
    /// Only one of the offered answers, which are buttons.
    Choice,
    /// It asks something that only the thread itself can show.
    Nothing,
}

pub fn takes(app: &App, thread: &ThreadRef) -> Takes {
    let store = app.get::<Store>();
    let detail = store.detail(thread).filter(|detail| detail.is_loaded());
    let Some(detail) = detail else {
        let asks = store.thread(thread).is_some_and(|it| it.pending_runtime_request.is_some());
        return if asks { Takes::Nothing } else { Takes::Message };
    };
    if let Some(pending) = detail.pending_requests().first() {
        let is_here = decidable(pending).is_some();
        return if is_here { Takes::Decision } else { Takes::Nothing };
    }
    match detail.pending_questions().first() {
        Some(pending) => match single(pending) {
            Some(question) if question.allow_custom_answer == Some(false) => Takes::Choice,
            Some(question) => {
                Takes::Answer { request: pending.id.clone(), question: question.id.clone() }
            }
            None => Takes::Nothing,
        },
        None => Takes::Message,
    }
}

/// An approval that a tile can show whole. Push hooks and requests whose agent is gone need the
/// thread.
pub fn decidable(pending: &PendingRequestItem) -> Option<&ApprovalRequest> {
    let ItemBody::ApprovalRequest(request) = &pending.item.body else { return None };
    let is_live = &*pending.request.response_capability.kind == "live";
    (is_live && request.push_hooks.is_none()).then_some(request)
}

/// The only question of a set, if one answer is enough for it.
pub fn single(pending: &PendingQuestion) -> Option<&Question> {
    let ItemBody::UserInputRequest(body) = &pending.item.body else { return None };
    match &body.questions[..] {
        [question] if !question.multi_select && question.initial_answer.is_none() => Some(question),
        _ => None,
    }
}

/// Sends what is written to everyone it is for. Where it cannot go, the words stay on the tile.
pub fn send(app: &mut App, tx: &mut Tx) {
    let state = app.get::<Overview>();
    let targets = state.targets();
    let Some(writer) = state.writer().cloned() else { return };
    let words = state.line(&writer).map(|line| line.text.trim().to_owned()).unwrap_or_default();
    if words.is_empty() {
        return;
    }
    let (left, ready): (Vec<_>, Vec<_>) = targets
        .into_iter()
        .map(|thread| (takes(app, &thread), thread))
        .partition(|(takes, _)| !matches!(takes, Takes::Message | Takes::Answer { .. }));
    if ready.is_empty() {
        let title = match left.first() {
            Some((Takes::Decision, _)) => "Approve or decline first",
            Some((Takes::Choice, _)) => "Pick one of the answers",
            _ => "Open the thread to answer",
        };
        let title = t(app, title, &[]);
        return toast(app, tx, Toast::info(title).key("overview-send"));
    }
    let state = app.get_mut::<Overview>();
    let is_focused = state.line(&writer).is_some_and(|line| line.focused);
    *state.line_mut(&writer) = written("", is_focused);
    state.picks.clear();
    for (_, thread) in &left {
        state.lines.insert(thread.clone(), TextEdit::new(words.clone()));
    }
    let (sent, kept) = (ready.len(), left.len());
    for (takes, thread) in ready {
        match takes {
            Takes::Answer { request, question } => {
                answer(app, tx, &thread, &request, &question, &words);
            }
            _ => message(app, tx, &thread, &words),
        }
    }
    if kept > 0 {
        let count = [("sent", sent.to_string().into()), ("kept", kept.to_string().into())];
        let title = t(app, "Sent to {sent}. {kept} need your decision first.", &count);
        toast(app, tx, Toast::info(title).key("overview-send"));
    } else if sent > 1 {
        let title = t(app, "Sent to {count} agents", &[("count", sent.to_string().into())]);
        toast(app, tx, Toast::success(title).key("overview-send"));
    }
    focus(app, tx);
    tx.animated();
}

fn message(app: &mut App, tx: &mut Tx, thread: &ThreadRef, words: &str) {
    let (to, back) = (thread.clone(), words.to_owned());
    t3_composer::send_words(app, tx, thread, words, move |app, tx, reason| {
        let title = t(app, "Message not sent", &[]);
        failed(app, tx, &to, &back, title, reason);
    });
}

pub fn answer(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    request: &Id,
    question: &Id,
    words: &str,
) {
    let key = (thread.clone(), request.clone());
    if !app.get_mut::<Overview>().answered.insert(key.clone()) {
        return;
    }
    let answers = Map::from_iter([(question.to_string(), Value::from(words))]);
    let answers = Answers { answers, ..Answers::default() };
    let back = words.to_owned();
    t3_store::answer_questions(app, tx, thread, request, answers, move |app, tx, result| {
        if let Err(error) = result {
            app.get_mut::<Overview>().answered.remove(&key);
            let title = t(app, "Failed to submit user input.", &[]);
            failed(app, tx, &key.0, &back, title, error.to_string());
        }
    });
    tx.animated();
}

/// Allows or refuses what an agent asks. Words on its tile go along with a refusal: as the reason
/// where the agent takes one, and otherwise as the next message.
pub fn decide(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    pending: &PendingRequestItem,
    decision: Decision,
) {
    let key = (thread.clone(), pending.id.clone());
    let state = app.get_mut::<Overview>();
    if !state.answered.insert(key.clone()) {
        return;
    }
    let mut words = String::new();
    if decision == Decision::Decline
        && !state.picks.contains(thread)
        && let Some(line) = state.lines.remove(thread)
    {
        words = line.text.trim().to_owned();
    }
    let as_reason = pending.request.response_capability.supports_feedback == Some(true);
    let reason = Some(words.clone()).filter(|words| as_reason && !words.is_empty());
    let request = pending.id.clone();
    let done = move |app: &mut App, tx: &mut Tx, result: Result<(), t3_core::RpcError>| {
        let thread = &key.0;
        match result {
            Err(error) => {
                app.get_mut::<Overview>().answered.remove(&key);
                let title = t(app, "Failed to submit approval decision.", &[]);
                failed(app, tx, thread, &words, title, error.to_string());
            }
            Ok(()) if !as_reason && !words.is_empty() => {
                let message =
                    NewMessage { mode: SendMode::Steer, ..NewMessage::text(words.clone()) };
                let to = thread.clone();
                t3_store::send_message(app, tx, thread, message, move |app, tx, result| {
                    if let Err(error) = result {
                        let title = t(app, "Message not sent", &[]);
                        failed(app, tx, &to, &words, title, error.to_string());
                    }
                });
            }
            Ok(()) => {}
        }
    };
    t3_store::respond(app, tx, thread, &request, decision, reason.as_deref(), done);
    focus(app, tx);
    tx.animated();
}

/// A line with these words. Whether a field has the focus lives in its text.
fn written(words: &str, is_focused: bool) -> TextEdit {
    let mut line = TextEdit::new(words);
    line.focused = is_focused;
    line
}

/// Puts the words back on the tile, before anything written there since.
fn failed(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    words: &str,
    title: String,
    reason: String,
) {
    let line = app.get_mut::<Overview>().lines.entry(thread.clone()).or_default();
    let since = line.text.trim();
    let whole = if since.is_empty() || words.is_empty() {
        format!("{words}{since}")
    } else {
        format!("{words}\n\n{since}")
    };
    *line = written(&whole, line.focused);
    toast(app, tx, Toast::error(title).description(reason).thread(thread.clone()));
    tx.animated();
}

/// The lines a thread's latest run has added and removed. None before it changed any.
pub fn changed_lines(detail: &ThreadDetail) -> Option<[u64; 2]> {
    let run = detail.latest_run()?;
    let total = detail.run_checkpoint(run).and_then(|it| it.files_total.as_ref());
    let sum = match total {
        Some(total) => [total.additions, total.deletions],
        None => {
            let items = detail.items().rev().take_while(|it| it.run_id.as_ref() == Some(&run.id));
            items.fold([0, 0], |[added, removed], item| match &item.body {
                ItemBody::FileChange(change) => {
                    [added + change.additions.unwrap_or(0), removed + change.deletions.unwrap_or(0)]
                }
                _ => [added, removed],
            })
        }
    };
    (sum != [0, 0]).then_some(sum)
}

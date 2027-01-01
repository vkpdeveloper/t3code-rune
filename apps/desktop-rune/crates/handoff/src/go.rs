//! Handing a stopped thread to another agent.

use rune::Tx;
use t3_core::{App, RpcError, ThreadRef};
use t3_model_picker as picker;
use t3_prefs::{client, t};
use t3_store::{Id, ModelSelection, NewMessage, SendMode, Store, ThreadDetail};
use t3_ui::{Toast, toast};

use crate::memory::{self, Why};
use crate::{State, Stop, by_itself, stop, target, words};

/// Said in the person's name after a plain error, where the server takes no silent continuation.
const GO_ON: &str = "Continue where you left off.";

/// Starts the suggestion. Does nothing when the thread has moved on, or is on its way already.
pub fn go_on(app: &mut App, tx: &mut Tx, thread: &ThreadRef, by_itself: bool) {
    let Some(stop) = stop(app, thread) else { return };
    let Some(model) = target(app, thread, &stop) else { return };
    let is_connected = app.environments.contains_key(&thread.environment);
    if !is_connected || app.get::<State>().going.get(thread) == Some(&stop.run) {
        return;
    }
    app.get_mut::<State>().going.insert(thread.clone(), stop.run.clone());
    // Nobody else may have the thread open. Every way out below gives this back.
    t3_store::open_thread(app, thread);
    by_itself::end(app, tx, thread, &stop.run);
    picker::pick_for_next(app, tx, thread, &model);
    let detail = app.get::<Store>().detail(thread);
    let queued = detail.map(|detail| waiting(detail, &stop)).unwrap_or_default();
    let going = Going { thread: thread.clone(), stop, by_itself };
    move_queue(app, tx, going, queued.into_iter(), model);
}

struct Going {
    thread: ThreadRef,
    stop: Stop,
    by_itself: bool,
}

/// Messages queued for the agent that stopped, next first. Each remembers its agent, so without a
/// change they would go back to it. What a schedule, a guest or the server itself queued cannot
/// be changed.
fn waiting(detail: &ThreadDetail, stop: &Stop) -> Vec<(Id, NewMessage)> {
    let runs = detail.queued_runs().into_iter();
    runs.filter(|run| run.model_selection.instance_id == stop.model.instance_id)
        .filter_map(|run| {
            let message = detail.run_message(run)?;
            let is_fixed = message.notification.is_some()
                || message.scheduled_task_id.is_some()
                || message.context.as_ref().is_some_and(|it| it.get("guest").is_some())
                || message.text.trim().is_empty();
            let same = NewMessage {
                attachments: message.attachments.clone(),
                context: message.context.clone(),
                ..NewMessage::text(message.text.as_str())
            };
            (!is_fixed).then(|| (run.id.clone(), same))
        })
        .collect()
}

/// One after the other, then the continuation: that one lets the queue go again, and by then every
/// message has to know its new agent.
fn move_queue(
    app: &mut App,
    tx: &mut Tx,
    going: Going,
    mut queued: std::vec::IntoIter<(Id, NewMessage)>,
    model: ModelSelection,
) {
    let Some((run, message)) = queued.next() else {
        return dispatch(app, tx, going);
    };
    let message = NewMessage { model_selection: Some(model.clone()), ..message };
    let thread = going.thread.clone();
    t3_store::edit_queued(app, tx, &thread, &run, &message, move |app, tx, result| match result {
        Ok(()) => move_queue(app, tx, going, queued, model),
        Err(error) => fail(app, tx, &going, &error),
    });
}

fn dispatch(app: &mut App, tx: &mut Tx, going: Going) {
    let thread = going.thread.clone();
    // The queue took a moment, in which the thread may have gone on from elsewhere.
    if stop(app, &thread).is_none_or(|now| now.run != going.stop.run) {
        return give_up(app, tx, &thread);
    }
    let choice = picker::prepare_send(app, tx, &thread);
    let message = NewMessage {
        model_selection: Some(choice.model.clone()),
        ..match going.stop.why {
            Why::Error => NewMessage::text(GO_ON),
            Why::Limit | Why::Choice => NewMessage {
                mode: SendMode::Start,
                continues_run: Some(going.stop.run.clone()),
                ..NewMessage::default()
            },
        }
    };
    t3_store::send_message(app, tx, &thread, message, move |app, tx, result| {
        if let Err(error) = result {
            return fail(app, tx, &going, &error);
        }
        let Going { thread, stop, by_itself } = going;
        picker::sent(app, &thread, &choice);
        // The server lets the queue go with the message; older ones have to be asked.
        if app.get::<Store>().detail(&thread).is_some_and(ThreadDetail::is_queue_held) {
            t3_store::resume_queue(app, tx, &thread, t3_store::quiet);
        }
        t3_store::close_thread(app, &thread);
        if stop.why == Why::Limit && !by_itself {
            offer_by_itself(app, tx, &thread, &stop, &choice.model);
        }
        tx.animated();
    });
    tx.animated();
}

fn fail(app: &mut App, tx: &mut Tx, going: &Going, error: &RpcError) {
    give_up(app, tx, &going.thread);
    let title = t(app, "Could not continue with the other agent", &[]);
    toast(app, tx, Toast::error(title).description(error.to_string()));
}

/// The button works again.
fn give_up(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    app.get_mut::<State>().going.remove(thread);
    t3_store::close_thread(app, thread);
    tx.animated();
}

/// Once ever, after the first handoff the person started.
fn offer_by_itself(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    stop: &Stop,
    model: &ModelSelection,
) {
    if client::settings(app).handoff_by_itself || app.get::<State>().memory.offered {
        return;
    }
    let Some(words) = words(app, thread, stop, model) else { return };
    app.get_mut::<State>().memory.offered = true;
    memory::save(app);
    let title = t(app, "Continues with {model}", &[("model", words.into())]);
    let label = t(app, "Do this by itself next time", &[]);
    let turn_on = |app: &mut App, tx: &mut Tx| {
        client::update(app, tx, |settings| settings.handoff_by_itself = true);
    };
    let asks = Toast::success(title).key("handoff-by-itself").action(label, turn_on).persistent();
    toast(app, tx, asks);
}

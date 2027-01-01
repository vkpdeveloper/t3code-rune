//! Stopping the agent.

use std::time::{Duration, Instant};

use rune::{El, Tx, col, row, text};
use t3_core::{App, ThreadRef};
use t3_prefs::{server, t};
use t3_store::{DetailChanged, Id, ItemBody, ShellChanged, Status, Store, Thread, ThreadDetail};
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, Toast, after, font, icon, toast};

use crate::Composer;

/// A provider that takes longer than this may be asked again.
const PATIENCE: Duration = Duration::from_secs(10);
/// A second click meant for Stop must not press the button that takes its place.
const GUARD: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stop {
    Asked(Instant),
    /// Nothing happened for a while, so Stop can be pressed again.
    Overdue,
    Done,
}

pub(crate) fn register(app: &mut App) {
    app.on::<ShellChanged>(|app, tx, change| {
        // Background work can finish on its own while the rejected message is still a draft.
        let cleared: Vec<_> = app
            .get::<Composer>()
            .drafts
            .iter()
            .filter(|(thread, draft)| {
                draft.background_refusal && thread.environment == change.0 && !can_stop(app, thread)
            })
            .map(|(thread, _)| thread.clone())
            .collect();
        for thread in cleared {
            let draft = app.get_mut::<Composer>().draft_mut(&thread);
            draft.error = None;
            draft.background_refusal = false;
            tx.animated();
        }
        settle(app, tx);
    });
    app.on::<DetailChanged>(|app, tx, _| settle(app, tx));
}

pub(crate) fn can_stop(app: &App, thread: &ThreadRef) -> bool {
    app.get::<Store>().thread(thread).is_some_and(|thread| thread.can_stop())
}

/// Whether the thread was asked to stop and has not yet.
pub fn is_stopping(app: &App, thread: &ThreadRef) -> bool {
    let composer = app.try_get::<Composer>();
    composer.is_some_and(|it| matches!(it.stops.get(thread), Some(Stop::Asked(_))))
}

/// An interrupt for the completed run cannot target a turn started while the command travels.
pub fn stop_background(app: &mut App, tx: &mut Tx, thread: &ThreadRef, run: &str) {
    interrupt(app, tx, thread, Some(run));
}

pub fn stop(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    interrupt(app, tx, thread, None);
}

fn interrupt(app: &mut App, tx: &mut Tx, thread: &ThreadRef, run: Option<&str>) {
    let asked = app.get::<Composer>().stops.get(thread);
    if !can_stop(app, thread) || matches!(asked, Some(Stop::Asked(_))) {
        return;
    }
    let now = Instant::now();
    app.get_mut::<Composer>().stops.insert(thread.clone(), Stop::Asked(now));
    tx.animated();
    let place = thread.clone();
    t3_store::interrupt(app, tx, thread, run, move |app, tx, result| {
        if let Err(error) = result {
            app.get_mut::<Composer>().stops.remove(&place);
            let title = t(app, "Failed to interrupt the current turn.", &[]);
            toast(app, tx, Toast::error(title).description(error.to_string()));
        }
    });
    let place = thread.clone();
    after(app, PATIENCE, move |app, tx| {
        if let Some(stop) = app.get_mut::<Composer>().stops.get_mut(&place)
            && *stop == Stop::Asked(now)
        {
            *stop = Stop::Overdue;
            tx.animated();
        }
    });
}

/// A queued follow-up has no Stop of its own. The last run may still have background work.
fn unanswered<'a>(detail: &'a ThreadDetail, row: &Thread) -> Option<&'a Id> {
    // Background work can finish without an interrupt result on the already completed run.
    if !row.can_stop() {
        return None;
    }
    let run = detail
        .runs
        .iter()
        .filter(|run| run.status != Status::Queued)
        .max_by_key(|run| (run.status.is_active(), run.ordinal))?;
    if row.active_run_id.as_ref().is_some_and(|active| active != &run.id) {
        return None;
    }
    let mut last = None;
    for item in detail.items().rev() {
        if item.run_id.as_ref() != Some(&run.id) || item.status == Status::Cancelled {
            continue;
        }
        match &item.body {
            ItemBody::RunInterruptResult(_) => return None,
            ItemBody::RunInterruptRequest(request) if last.is_none() => {
                last = Some(request.unresponsive_at.is_some());
            }
            ItemBody::UserMessage(message)
                if run.user_message_id.as_ref() == Some(&message.message_id) =>
            {
                break;
            }
            _ => {}
        }
    }
    (last == Some(true)).then_some(&run.id)
}

fn target<'a>(app: &'a App, thread: &ThreadRef) -> Option<&'a Id> {
    if !app.environments.contains_key(&thread.environment)
        || !server::capability(app, &thread.environment, "threadForceStop")
    {
        return None;
    }
    let store = app.get::<Store>();
    unanswered(store.detail(thread)?, store.thread(thread)?)
}

pub(crate) fn banner(app: &App, thread: &ThreadRef) -> Option<El> {
    let run = target(app, thread)?.clone();
    let pending = app.get::<Composer>().forcing.contains(thread);
    let c = &app.colors;
    let title = t(app, "Agent not responding to Stop", &[]);
    let why = t(app, "It may be short on memory. Force stop kills its processes.", &[]);
    let label = if pending { "Force stopping..." } else { "Force stop" };
    let thread = thread.clone();
    let button = Button::new(t(app, label, &[]))
        .key("force-stop")
        .kind(ButtonKind::Ghost)
        .size(ButtonSize::Sm)
        .disabled(pending)
        .on_press(move |app, tx| {
            if target(app, &thread) != Some(&run)
                || !app.get_mut::<Composer>().forcing.insert(thread.clone())
            {
                return;
            }
            let asked = thread.clone();
            t3_store::force_stop(app, tx, &thread, Some(&run), move |app, tx, result| {
                app.get_mut::<Composer>().forcing.remove(&asked);
                if let Err(error) = result {
                    let title = t(app, "Could not force stop the agent", &[]);
                    toast(app, tx, Toast::error(title).description(error.to_string()));
                }
            });
        })
        .build(app);
    let lines = col()
        .grow(1.0)
        .w(0.0)
        .child(text(title).font(font::ROW).color(c.text).wrap())
        .child(text(why).font(font::SMALL).color(c.text_muted).wrap());
    Some(
        row()
            .w_full()
            .pl(16.0)
            .pr(8.0)
            .py(8.0)
            .items_center()
            .gap(8.0)
            .role("alert")
            .child(icon(Icon::TriangleAlert, 16.0).color(c.attention))
            .child(lines)
            .child(button),
    )
}

/// Ends the wait of threads that have stopped.
fn settle(app: &mut App, tx: &mut Tx) {
    let waiting = app.get::<Composer>().stops.iter().filter(|(_, stop)| **stop != Stop::Done);
    let stopped = waiting.filter(|(thread, _)| !can_stop(app, thread));
    let stopped: Vec<ThreadRef> = stopped.map(|(thread, _)| thread.clone()).collect();
    for thread in stopped {
        app.get_mut::<Composer>().stops.insert(thread.clone(), Stop::Done);
        tx.animated();
        after(app, GUARD, move |app, _| {
            app.get_mut::<Composer>().stops.remove(&thread);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn force_stop_only_targets_an_unanswered_stop_on_the_current_run() {
        use serde_json::json;
        use t3_store::{Item, Run};
        let request = json!({"id":"stop", "type":"run_interrupt_request", "runId":"a",
            "status":"running", "unresponsiveAt":"2026-12-25T01:36:05.215Z"});
        let result = json!({"id":"result", "type":"run_interrupt_result", "runId":"a"});
        let check = |items: Vec<serde_json::Value>, first, next, row: &Thread| {
            let items = items.into_iter().map(|it| Item::from_wire(it).unwrap()).collect();
            let mut detail = ThreadDetail::preview(Default::default(), items);
            detail.runs = vec![
                Run { id: "a".into(), ordinal: 1, status: first, ..Default::default() },
                Run { id: "b".into(), ordinal: 2, status: next, ..Default::default() },
            ];
            unanswered(&detail, row).cloned()
        };
        use Status::{Completed, Queued, Running};
        let running = Thread {
            active_run_id: Some("a".into()),
            activity_run_status: Some(Running),
            ..Default::default()
        };
        let next = Thread { active_run_id: Some("b".into()), ..running.clone() };
        let background =
            Thread { pending_background_tasks: vec![Default::default()], ..Default::default() };
        assert_eq!(check(vec![request.clone()], Running, Queued, &running).as_deref(), Some("a"));
        assert_eq!(check(vec![request.clone()], Running, Queued, &next), None);
        assert_eq!(check(vec![request.clone()], Completed, Queued, &Thread::default()), None);
        assert_eq!(
            check(vec![request.clone()], Completed, Queued, &background).as_deref(),
            Some("a")
        );
        assert_eq!(check(vec![request.clone()], Completed, Running, &next), None);
        assert_eq!(check(vec![request.clone(), result], Running, Queued, &running), None);
        let mut cancelled = request.clone();
        cancelled["status"] = json!("cancelled");
        assert_eq!(check(vec![cancelled], Running, Queued, &running), None);
        let mut waiting = request;
        waiting["unresponsiveAt"] = json!(null);
        assert_eq!(check(vec![waiting], Running, Queued, &running), None);
    }

    #[test]
    fn only_a_finished_background_refusal_clears_the_draft_error() {
        let mut app = App::default();
        t3_store::register(&mut app);
        let running = t3_store::fixtures::fill(&mut app).long;
        app.insert(Composer::default());
        register(&mut app);
        let done = ThreadRef { thread: "unread".into(), ..running.clone() };
        let other = ThreadRef { thread: "failed".into(), ..running.clone() };
        for thread in [&running, &done, &other] {
            let draft = app.get_mut::<Composer>().draft_mut(thread);
            draft.error = Some("Rejected".into());
            draft.background_refusal = thread != &other;
        }
        app.emit(&mut Tx::default(), ShellChanged(running.environment.clone()));
        let drafts = &app.get::<Composer>().drafts;
        assert!(drafts[&running].error.is_some());
        assert!(drafts[&done].error.is_none());
        assert!(drafts[&other].error.is_some());
    }
}

//! Going on without being asked: a usage limit starts the suggestion after a countdown that can be
//! called off. Works only while Rune is open.

use std::time::Duration;

use rune::Tx;
use t3_core::{App, EnvironmentId, Route, Split, ThreadRef};
use t3_prefs::{client, now_ms, server, t};
use t3_store::{Id, RecoverLimit, Run, Store, Thread};
use t3_ui::{Toast, after, dismiss_toast, toast};

use crate::memory::{self, Why};
use crate::{State, go, stop, words};

const COUNTDOWN: Duration = Duration::from_secs(10);
/// A conversation that is not here by then is not coming.
const PATIENCE: Duration = Duration::from_secs(20);
/// A limit that stopped a thread before this is no news: Rune was closed, or the person knows.
const NEWS: i64 = 2 * 60 * 1000;
/// With the server set to go on at the reset, this is worth waiting for.
const SOON: i64 = 5 * 60 * 1000;

pub struct Countdown {
    pub run: Id,
    /// None while the conversation is still loading.
    pub ends_at: Option<i64>,
}

/// Looks for threads of a machine that a usage limit has just stopped.
pub fn consider(app: &mut App, tx: &mut Tx, environment: &EnvironmentId) {
    if !client::settings(app).handoff_by_itself || !app.environments.contains_key(environment) {
        return;
    }
    let state = app.get::<State>();
    let stopped = state.turns.iter().filter(|(thread, turn)| {
        thread.environment == *environment && turn.cut_off == Some(Why::Limit)
    });
    let now = now_ms();
    let resumes = server::settings(app, environment).auto_resume_limited_threads;
    let fresh: Vec<(ThreadRef, Id)> = stopped
        .filter(|(thread, _)| !state.counting.contains_key(*thread))
        .map(|(thread, turn)| (thread.clone(), turn.run.clone()))
        .filter(|stop| !state.settled.contains(stop))
        .filter(|(thread, _)| {
            let row = app.get::<Store>().thread(thread);
            row.is_some_and(|row| is_news(row, now) && !goes_on_soon(row, resumes, now))
        })
        .collect();
    for (thread, run) in fresh {
        keep_net(app, tx, &thread, resumes);
        app.get_mut::<State>().counting.insert(thread.clone(), Countdown { run, ends_at: None });
        // The queue and the files are only in the conversation.
        t3_store::open_thread(app, &thread);
        begin(app, tx, &thread);
        after(app, PATIENCE, move |app, tx| {
            let counting = app.get::<State>().counting.get(&thread);
            if let Some(run) = counting.filter(|it| it.ends_at.is_none()).map(|it| it.run.clone()) {
                end(app, tx, &thread, &run);
            }
        });
    }
}

fn is_news(row: &Thread, now: i64) -> bool {
    row.latest_run_completed_at.is_some_and(|at| now - at.0 < NEWS)
        && row.pending_runtime_request.is_none()
}

/// Whether the server will carry on here by itself within minutes.
fn goes_on_soon(row: &Thread, resumes: bool, now: i64) -> bool {
    let plan =
        row.limit_recovery.as_ref().filter(|it| Some(&it.run_id) == row.latest_run_id.as_ref());
    let resumes = plan.map_or(resumes, |plan| plan.auto_resume);
    resumes && row.usage_limit_reset_at.is_some_and(|reset| reset.0 - now <= SOON)
}

/// Rune may be closed before the countdown ends. Someone who lets the server resume threads gets
/// that at least; once the thread has gone on elsewhere the server drops it.
fn keep_net(app: &mut App, tx: &mut Tx, thread: &ThreadRef, resumes: bool) {
    let Some(row) = app.get::<Store>().thread(thread) else { return };
    let plan =
        row.limit_recovery.as_ref().filter(|it| Some(&it.run_id) == row.latest_run_id.as_ref());
    if !resumes || plan.is_some() {
        return;
    }
    let (Some(run), Some(reset_at)) = (row.latest_run_id.clone(), row.usage_limit_reset_at) else {
        return;
    };
    let net = RecoverLimit { run, reset_at, auto_resume: Some(true), snooze: None };
    t3_store::recover_from_limit(app, tx, thread, &net, t3_store::quiet);
}

/// Starts the countdown once the conversation is here.
pub fn begin(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let waiting = app.get::<State>().counting.get(thread).filter(|it| it.ends_at.is_none());
    let Some(run) = waiting.map(|it| it.run.clone()) else { return };
    // What was saved on disk comes first, and ends before the turn in question.
    let detail = app.get::<Store>().detail(thread);
    let has_stopped = |run: &Run| run.status.is_terminal();
    if !detail.and_then(|detail| detail.run(&run)).is_some_and(has_stopped) {
        return;
    }
    let Some(words) = goal(app, thread, &run) else { return end(app, tx, thread, &run) };
    let ends_at = now_ms() + COUNTDOWN.as_millis() as i64;
    let counting = app.get_mut::<State>().counting.get_mut(thread);
    counting.expect("found above").ends_at = Some(ends_at);
    if !Split::shows(app, thread) {
        say(app, tx, thread, words);
    }
    tx.animated();
    let of = thread.clone();
    after(app, COUNTDOWN, move |app, tx| {
        let counting = app.get::<State>().counting.get(&of);
        if counting.is_none_or(|it| it.ends_at != Some(ends_at)) {
            return;
        }
        // Everything may have changed in ten seconds, the setting too.
        if client::settings(app).handoff_by_itself && goal(app, &of, &run).is_some() {
            go::go_on(app, tx, &of, true);
        }
        end(app, tx, &of, &run);
    });
}

/// What it would go on with, in words. None when the thread is not at that limit any more, or the
/// pick in the message box is used up as well.
fn goal(app: &App, thread: &ThreadRef, run: &str) -> Option<String> {
    let stop = stop(app, thread).filter(|stop| *stop.run == *run && stop.why == Why::Limit)?;
    let model = crate::target(app, thread, &stop)?;
    let now = now_ms();
    let is_out = memory::out(app, &thread.environment).into_iter().any(|out| {
        out.until > now && *out.instance == *model.instance_id && *out.model == *model.model
    });
    if is_out { None } else { words(app, thread, &stop, &model) }
}

fn say(app: &mut App, tx: &mut Tx, thread: &ThreadRef, goal: String) {
    let row = app.get::<Store>().thread(thread);
    let title = row.map(|row| row.title.clone()).unwrap_or_default();
    let about = "Usage limit reached. Continues with {model} unless you cancel.";
    let about = t(app, about, &[("model", goal.into())]);
    let of = thread.clone();
    let says = Toast::info(title)
        .key(toast_key(thread))
        .description(about)
        .action(t(app, "Cancel", &[]), move |app, tx| cancel(app, tx, &of))
        .duration(COUNTDOWN);
    toast(app, tx, says);
}

/// An open thread counts down in its own row.
pub fn shown(app: &mut App, tx: &mut Tx, route: &Route) {
    if let Route::Thread(thread) = route
        && app.get::<State>().counting.contains_key(thread)
    {
        dismiss_toast(app, tx, &toast_key(thread));
    }
}

fn toast_key(thread: &ThreadRef) -> String {
    format!("handoff-{}-{}", thread.environment, thread.thread)
}

/// Calls a countdown off. The same stop does not start another.
pub fn cancel(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let counting = app.try_get::<State>().and_then(|state| state.counting.get(thread));
    if let Some(run) = counting.map(|it| it.run.clone()) {
        end(app, tx, thread, &run);
    }
}

/// Puts a stop behind, with or without a countdown.
pub fn end(app: &mut App, tx: &mut Tx, thread: &ThreadRef, run: &Id) {
    let state = app.get_mut::<State>();
    state.settled.insert((thread.clone(), run.clone()));
    if state.counting.remove(thread).is_some() {
        t3_store::close_thread(app, thread);
        dismiss_toast(app, tx, &toast_key(thread));
        tx.animated();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use t3_store::{LimitRecovery, Timestamp};

    #[test]
    fn the_server_gets_to_resume_what_resets_within_minutes() {
        let now = 1_000_000_000;
        let row = |minutes: i64, plan: Option<bool>| Thread {
            latest_run_id: Some("run".into()),
            usage_limit_reset_at: Some(Timestamp(now + minutes * 60_000)),
            limit_recovery: plan.map(|auto_resume| LimitRecovery {
                run_id: "run".into(),
                auto_resume,
                ..LimitRecovery::default()
            }),
            ..Thread::default()
        };
        assert!(goes_on_soon(&row(3, Some(true)), false, now));
        assert!(goes_on_soon(&row(3, None), true, now));
        assert!(!goes_on_soon(&row(3, Some(false)), true, now));
        assert!(!goes_on_soon(&row(120, Some(true)), true, now));
    }

    #[test]
    fn an_old_stop_or_one_with_a_request_is_left_alone() {
        let now = 1_000_000_000;
        let row = |ago: i64| Thread {
            latest_run_completed_at: Some(Timestamp(now - ago)),
            ..Thread::default()
        };
        assert!(is_news(&row(5_000), now));
        assert!(!is_news(&row(NEWS), now));
        let waits = Thread { pending_runtime_request: Some(Box::default()), ..row(0) };
        assert!(!is_news(&waits, now));
    }
}

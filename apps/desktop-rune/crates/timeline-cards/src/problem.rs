//! Provider errors and usage limits: one quiet line in the conversation, and while they stand in the
//! way a row on the message box with what can be done about them.

use rune::{El, Tx, col, text};
use t3_composer_layer::{Action, Item as Row, Order};
use t3_core::{App, ThreadRef};
use t3_prefs::{now_ms, t, tr};
use t3_store::{
    ErrorItem, Id, Item, ItemBody, LimitRecovery, RecoverLimit, Retry, Status, Store, Thread,
    ThreadDetail, Timestamp,
};
use t3_ui::{Button, ButtonSize, Icon, Toast, Tone, font, toast};

use crate::line::{self, Line};
use crate::{clock, lifecycle, names, state};

pub(crate) fn row(app: &App, thread: &ThreadRef, item: &Item, error: &ErrorItem) -> El {
    let c = &app.colors;
    let failure = &error.failure;
    let is_limit = &*failure.class == "usage_limit";
    let message = failure.message.trim();
    let title = item.title.as_deref().map(str::trim).filter(|title| !title.is_empty());

    let label = match &error.retry {
        Some(retry) => retry_label(app, item.status, is_limit, retry),
        None if is_limit => limit_label(app, thread, item, failure.reset_at),
        None => title.map_or_else(|| t(app, "Provider error", &[]), str::to_owned),
    };
    let glyph = match (item.status, is_limit) {
        (_, true) => Icon::Gauge,
        (Status::Failed, false) => Icon::TriangleAlert,
        _ => Icon::RotateCcw,
    };
    let at = item.completed_at.or(item.started_at).unwrap_or(item.updated_at);
    let words = line::words(app, label.clone());
    let says_more = !is_limit && !message.is_empty() && message != label;
    let line = Line::new(format!("error-{}", item.id), line::mark(app, glyph), words, label)
        .end(line::note(app, tr(app).time(at.0)));
    let line = match says_more {
        true => line.detail(app, || line::prose(message, c.text_muted)),
        false => line,
    };
    line.build(app)
}

fn limit_label(app: &App, thread: &ThreadRef, item: &Item, reset: Option<Timestamp>) -> String {
    let detail = app.get::<Store>().detail(thread);
    let run = item.run_id.as_deref().and_then(|run| detail?.run(run));
    let (Some(run), Some(reset)) = (run, reset) else {
        return t(app, "Usage limit reached.", &[]);
    };
    let agent = names::agent(app, &thread.environment, &run.provider_instance_id);
    let time = tr(app).upcoming(reset.0, now_ms());
    let args = [("agent", agent.into()), ("time", time.into())];
    t(app, "Stopped, {agent} used up until {time}", &args)
}

fn retry_label(app: &App, status: Status, is_limit: bool, retry: &Retry) -> String {
    let progress = match retry.max_attempts {
        Some(most) => format!("{}/{most}", retry.attempt),
        None => retry.attempt.to_string(),
    };
    let one = retry.attempt == 1 && retry.max_attempts.is_none();
    let words = match status {
        Status::Completed if one => "Provider recovered ({progress} retry)",
        Status::Completed => "Provider recovered ({progress} retries)",
        Status::Failed if is_limit && one => "Usage limit reached after {progress} retry",
        Status::Failed if is_limit => "Usage limit reached after {progress} retries",
        Status::Failed if one => "Provider error after {progress} retry",
        Status::Failed => "Provider error after {progress} retries",
        status if status.is_active() => "Retrying provider ({progress})",
        _ => "Provider retry stopped ({progress})",
    };
    t(app, words, &[("progress", progress.into())])
}

/// What the message box does about a problem. The cards do not know it, so it hands these in.
pub struct Ways {
    /// Picks a run up that a usage limit cut off.
    pub go_on: fn(&mut App, &mut Tx, &ThreadRef),
    /// Asks again after an error.
    pub try_again: fn(&mut App, &mut Tx, &ThreadRef),
    pub stop: fn(&mut App, &mut Tx, &ThreadRef),
    /// Asked only while a thread stands still at a limit or an error.
    pub take_over: fn(&App, &ThreadRef) -> Option<TakeOver>,
}

/// A row with its buttons, the best one last. Only the last ones show where there is little room,
/// so that the words stay readable.
struct Offer {
    row: Row,
    actions: Vec<Action>,
}

impl Offer {
    fn in_room_for(self, buttons: usize) -> Row {
        let skip = self.actions.len().saturating_sub(buttons);
        self.actions.into_iter().skip(skip).fold(self.row, Row::action)
    }
}

/// Another agent or account that can go on with the thread now. It gets the main button.
pub struct TakeOver {
    pub label: String,
    /// What to know first, such as "Starts by itself in 8s."
    pub notes: Vec<String>,
    /// When the notes read differently, while it is about to start by itself.
    pub changes_at: Option<i64>,
    pub is_going: bool,
    pub go: fn(&mut App, &mut Tx, &ThreadRef),
    /// Keeps it from starting by itself.
    pub cancel: fn(&mut App, &mut Tx, &ThreadRef),
}

/// The row on the message box while a usage limit or an error stands in the way of the thread.
/// `buttons` is how many fit beside its words.
pub fn trouble(app: &App, thread: &ThreadRef, ways: &Ways, buttons: usize) -> Option<Row> {
    offer(app, thread, ways).map(|offer| offer.in_room_for(buttons))
}

fn offer(app: &App, thread: &ThreadRef, ways: &Ways) -> Option<Offer> {
    let store = app.get::<Store>();
    let shell = store.thread(thread)?;
    if let Some(limit) = limit(shell) {
        return Some(limit_row(app, thread, shell, &limit, ways));
    }
    let detail = store.detail(thread).filter(|detail| detail.is_loaded())?;
    if shell.is_working() {
        return retrying(app, thread, shell, detail, ways);
    }
    stopped(app, thread, shell, detail, ways)
}

fn limit_row(app: &App, thread: &ThreadRef, shell: &Thread, limit: &Limit, ways: &Ways) -> Offer {
    let now = now_ms();
    let agent = names::agent(app, &thread.environment, &shell.provider_instance_id);
    let named = |words: &str, time: &str| {
        t(app, words, &[("agent", agent.as_str().into()), ("time", time.into())])
    };
    let key = format!("limit-{}", limit.run);
    let (go_on, to) = (ways.go_on, thread.clone());
    let go_on = Action::new(t(app, "Continue", &[]), move |app, tx| go_on(app, tx, &to));
    let short = t(app, "a usage limit", &[]);
    let Some(reset) = limit.reset else {
        let title = named("{agent} is used up", "");
        let row = Row::new(key, Order::Stops, Icon::Gauge, title).tone(Tone::Warning).short(short);
        let offer = Offer { row, actions: vec![go_on] };
        return with_take_over(app, offer, thread, (ways.take_over)(app, thread));
    };
    let time = tr(app).upcoming(reset.0, now);
    if reset.0 <= now {
        let row = Row::new(
            key,
            Order::Stops,
            Icon::CheckCircle2,
            named("{agent} is back since {time}", &time),
        );
        let row = row.tone(Tone::Success).short(short);
        let row = match limit.resumes {
            true => row.detail(t(app, "Goes on by itself", &[])),
            false => row,
        };
        return Offer { row, actions: vec![go_on.main()] };
    }
    let title = if limit.resumes {
        // "at tomorrow at 14:20" is not a sentence.
        let today = tr(app).time(reset.0) == time;
        let words = if today { "Goes on by itself at {time}" } else { "Goes on by itself {time}" };
        named(words, &time)
    } else {
        named("{agent} is used up until {time}", &time)
    };
    let left = clock::left(app, reset.0);
    let change = |label: &str, auto_resume, snooze| {
        let change = RecoverLimit { run: limit.run.clone(), reset_at: reset, auto_resume, snooze };
        recovery(app, thread, &key, label, change)
    };
    let snooze = if limit.snoozed { "Wake now" } else { "Snooze until reset" };
    let snooze = change(snooze, None, Some(!limit.snoozed));
    let take_over = (ways.take_over)(app, thread);
    let row = Row::new(key.clone(), Order::Stops, Icon::Gauge, title).detail(left).short(short);
    let row = row.tone(Tone::Warning);
    let resume = if limit.resumes {
        change("Cancel auto-resume", Some(false), None).no_number()
    } else {
        let resume = change("Resume at reset", Some(true), None);
        if take_over.is_none() { resume.main() } else { resume }
    };
    // Going on now is also what the message box's own button does, so it gives way first.
    let offer = Offer { row, actions: vec![go_on, snooze, resume] };
    with_take_over(app, offer, thread, take_over)
}

/// Puts the agent that can take over last, where the main button is, and its countdown under it.
fn with_take_over(app: &App, mut offer: Offer, thread: &ThreadRef, it: Option<TakeOver>) -> Offer {
    let Some(it) = it else { return offer };
    if let Some(at) = it.changes_at {
        clock::redraw_at(app, at);
        let (of, cancel) = (thread.clone(), it.cancel);
        let cancel = Action::new(t(app, "Cancel", &[]), move |app, tx| cancel(app, tx, &of));
        offer.actions.push(cancel.no_number());
    }
    if !it.notes.is_empty() {
        let words = text(it.notes.join(" ")).font(font::SMALL).color(app.colors.text_muted);
        offer.row = offer.row.body(words.wrap());
    }
    let (of, go, busy) = (thread.clone(), it.go, it.is_going.then(|| it.label.clone()));
    let go = Action::new(it.label, move |app, tx| go(app, tx, &of));
    offer.actions.push(go.disabled_because(busy).main());
    offer
}

/// A change of what happens at the reset. Both wait while one is on its way.
fn recovery(app: &App, thread: &ThreadRef, key: &str, label: &str, change: RecoverLimit) -> Action {
    let saving = state::is_busy(app, key).then(|| t(app, "Saving...", &[]));
    let (thread, key) = (thread.clone(), key.to_owned());
    let snoozes = change.snooze.is_some();
    Action::new(t(app, label, &[]), move |app, tx| {
        recover(app, tx, &thread, &key, &change, snoozes)
    })
    .disabled_because(saving)
}

/// The error a run reports now: its newest, if it stands among the last things that happened.
fn newest_error<'a>(detail: &'a ThreadDetail, run: &Id) -> Option<(&'a Item, &'a ErrorItem)> {
    /// Subagents can still report while their parent waits for its next try.
    const NEAR: usize = 24;
    let items = detail.items().rev().take(NEAR).filter(|item| item.run_id.as_ref() == Some(run));
    items.into_iter().find_map(|item| match &item.body {
        ItemBody::Error(error) => Some((&**item, error)),
        _ => None,
    })
}

fn retrying(
    app: &App,
    thread: &ThreadRef,
    shell: &Thread,
    detail: &ThreadDetail,
    ways: &Ways,
) -> Option<Offer> {
    let (item, error) = newest_error(detail, shell.active_run_id.as_ref()?)?;
    let retry = error.retry.as_ref().filter(|_| item.status.is_active())?;
    let agent = names::agent(app, &thread.environment, &shell.provider_instance_id);
    let message = error.failure.message.trim();
    let title = t(app, "{agent} does not answer", &[("agent", agent.into())]);
    let attempt = match retry.max_attempts {
        Some(most) => {
            let args = [("attempt", retry.attempt.into()), ("most", most.into())];
            t(app, "Attempt {attempt} of {most}", &args)
        }
        None => t(app, "Attempt {attempt}", &[("attempt", retry.attempt.into())]),
    };
    let next = retry.retry_delay_ms.map(|delay| item.updated_at.0 + delay as i64);
    let detail = match next.and_then(|at| clock::seconds_to(app, at)) {
        Some(seconds) => {
            let next = t(app, "next in {seconds}s", &[("seconds", seconds.into())]);
            format!("{attempt}, {next}")
        }
        None => format!("{attempt}, {}", t(app, "trying now", &[])),
    };
    let (stop, to) = (ways.stop, thread.clone());
    let key = format!("retry-{}", item.run_id.as_deref().unwrap_or_default());
    let row = Row::new(key.clone(), Order::Runs, Icon::RotateCcw, title).detail(detail).short(t(
        app,
        "an agent that does not answer",
        &[],
    ));
    let mut offer = with_error(app, row, &key, message);
    let stop = Action::new(t(app, "Stop trying", &[]), move |app, tx| stop(app, tx, &to));
    offer.actions.push(stop.no_number());
    Some(offer)
}

/// The run an error ended, while nothing came after it.
fn failed_run(shell: &Thread) -> Option<&Id> {
    let is = |value: &Option<Id>, what: &str| value.as_deref() == Some(what);
    let elsewhere = is(&shell.last_error_class, "usage_limit")
        // The message box has its own banner for a folder that is gone.
        || is(&shell.last_error_code, "t3_workspace_missing")
        || is(&shell.settled_override, "settled")
        || shell.pending_runtime_request.is_some()
        || shell.is_working();
    let failed = shell.status == Status::Failed && shell.last_error.is_some();
    shell.latest_run_id.as_ref().filter(|_| failed && !elsewhere)
}

fn stopped(
    app: &App,
    thread: &ThreadRef,
    shell: &Thread,
    detail: &ThreadDetail,
    ways: &Ways,
) -> Option<Offer> {
    let run = failed_run(shell)?;
    let key = format!("error-{run}");
    if state::is_closed(app, &key) || app.get::<Store>().sending(thread).next().is_some() {
        return None;
    }
    let found = newest_error(detail, run);
    let failure = found.map(|(_, error)| &error.failure);
    let message = failure.map(|it| it.message.trim()).filter(|it| !it.is_empty());
    let message = message.or(shell.last_error.as_deref()).unwrap_or_default();
    let agent = names::agent(app, &thread.environment, &shell.provider_instance_id);
    let args = [("agent", agent.into())];
    let verify = failure.and_then(|it| it.verification_url.clone());
    let verify = verify.filter(|url| url.starts_with("https://"));
    let title = match &verify {
        Some(_) => t(app, "Google wants to check that it is you", &[]),
        None => t(app, "{agent} stopped with an error", &args),
    };
    let row = Row::new(key.clone(), Order::Stops, Icon::TriangleAlert, title)
        .tone(Tone::Error)
        .short(t(app, "an error", &[]));
    let first = message.lines().next().unwrap_or_default().trim();
    let row = if first.is_empty() { row } else { row.detail(first) };
    let close = key.clone();
    let row = row.close(move |app, tx| state::close(app, tx, &close));
    let mut offer = with_error(app, row, &key, message);

    let prepares = found.and_then(|(item, _)| lifecycle::prepares_again(app, thread, item));
    let again = prepares.unwrap_or_else(|| {
        let (again, to) = (ways.try_again, thread.clone());
        Action::new(t(app, "Try again", &[]), move |app, tx| again(app, tx, &to))
    });
    if let Some(url) = verify {
        let label = t(app, "Verify Google account", &[]);
        let open = Action::new(label, move |app, tx| t3_ui::open_link(app, tx, &url));
        offer.actions.extend([again, open.main()]);
        return Some(offer);
    }
    let take_over = (ways.take_over)(app, thread);
    offer.actions.push(if take_over.is_none() { again.main() } else { again });
    Some(with_take_over(app, offer, thread, take_over))
}

/// The provider's own words, one press away.
fn with_error(app: &App, row: Row, key: &str, message: &str) -> Offer {
    if message.is_empty() {
        return Offer { row, actions: Vec::new() };
    }
    let key = format!("{key}-words");
    let open = state::is_open(app, &key, false);
    let row = if open {
        let words = text(message.to_owned()).font(font::MONO).color(app.colors.text_muted);
        row.body(words.wrap().selectable(true))
    } else {
        row
    };
    let label = t(app, if open { "Hide error" } else { "Show error" }, &[]);
    let show = Action::new(label, move |app, tx| state::set_open(app, tx, &key, !open));
    Offer { row, actions: vec![show.no_number()] }
}

/// The thread's latest turn, cut off by a usage limit.
struct Limit {
    run: Id,
    /// Not every provider says when it ends.
    reset: Option<Timestamp>,
    resumes: bool,
    snoozed: bool,
}

pub(crate) fn snoozed_for_limit(thread: &Thread) -> bool {
    limit(thread).is_some_and(|limit| limit.snoozed)
}

/// Whether a usage limit cut the thread off, and it will not go on by itself.
pub(crate) fn stopped_at_limit(thread: &Thread) -> bool {
    limit(thread).is_some_and(|limit| !limit.resumes)
}

/// When the limit that cut a thread off ends, and whether it goes on by itself then.
pub(crate) fn limit_ends(thread: &Thread) -> Option<(Timestamp, bool)> {
    let limit = limit(thread)?;
    limit.reset.filter(|reset| reset.0 > now_ms()).map(|reset| (reset, limit.resumes))
}

/// When a helper's limit ends, and resuming it then. The message box speaks only for its own
/// thread, and nobody snoozes a helper.
pub(crate) fn helper_recovery(app: &App, thread: &ThreadRef) -> El {
    let limit = app.get::<Store>().thread(thread).and_then(|shell| limit(shell));
    let Some((limit, reset)) = limit.and_then(|limit| limit.reset.map(|reset| (limit, reset)))
    else {
        return rune::el();
    };
    let passed = reset.0 <= now_ms();
    if !passed {
        // The wording turns over at the reset.
        clock::redraw_at(app, reset.0 + 500);
    }
    let (when, label) = match (passed, limit.resumes) {
        (true, true) => ("Reset {time}", "Cancel auto-resume"),
        (true, false) => ("Reset {time}", "Resume now"),
        (false, true) => ("Resumes {time}", "Cancel auto-resume"),
        (false, false) => ("Resets {time}", "Resume at reset"),
    };
    let when = t(app, when, &[("time", tr(app).upcoming(reset.0, now_ms()).into())]);
    let key = format!("limit-{}-{}", thread.thread, limit.run);
    let busy = state::is_busy(app, &key);
    let change = RecoverLimit {
        run: limit.run,
        reset_at: reset,
        auto_resume: Some(!limit.resumes),
        snooze: None,
    };
    let (of, at) = (thread.clone(), key.clone());
    let resume = Button::new(t(app, if busy { "Saving..." } else { label }, &[]))
        .key(format!("{key}-resume"))
        .size(ButtonSize::Xs)
        .disabled(busy)
        .on_press(move |app, tx| recover(app, tx, &of, &at, &change, false));
    col()
        .key(key)
        .w_full()
        .gap(6.0)
        .py(4.0)
        .child(text(when).font(font::SMALL).color(app.colors.text_muted).wrap())
        .child(rune::row().w_full().justify_end().child(resume.build(app)))
}

fn limit(shell: &Thread) -> Option<Limit> {
    let settled = shell.settled_override.as_deref() == Some("settled");
    let limited = shell.last_error_class.as_deref() == Some("usage_limit");
    if settled || !limited || shell.pending_runtime_request.is_some() || shell.is_working() {
        return None;
    }
    let run = shell.latest_run_id.clone()?;
    let stopped = shell.latest_run_completed_at;
    let reset = shell.usage_limit_reset_at.filter(|at| stopped.is_none_or(|it| *at > it));
    let planned = |plan: &&LimitRecovery| plan.run_id == run && Some(plan.reset_at) == reset;
    let plan = shell.limit_recovery.as_ref().filter(planned);
    let asleep = plan.is_some_and(|plan| plan.snooze == Some(true));
    Some(Limit {
        resumes: plan.is_some_and(|plan| plan.auto_resume),
        snoozed: asleep
            && shell.snoozed_until == reset
            && reset.is_some_and(|reset| reset.0 > now_ms()),
        run,
        reset,
    })
}

fn recover(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    key: &str,
    change: &RecoverLimit,
    snoozes: bool,
) {
    let title = if snoozes { "Could not snooze thread" } else { "Could not change auto-resume" };
    if change.snooze == Some(true) && change.reset_at.0 <= now_ms() {
        let why = t(app, "The reset time has passed. Retry the thread manually.", &[]);
        let title = t(app, title, &[]);
        return toast(app, tx, Toast::error(title).description(why));
    }
    if !state::begin(app, tx, key) {
        return;
    }
    // Waiting for the reset is their answer to a handoff that is about to start.
    t3_handoff::cancel(app, tx, thread);
    let key = key.to_owned();
    t3_store::recover_from_limit(app, tx, thread, change, move |app, tx, result| {
        state::end(app, tx, &key);
        if let Err(error) = result {
            let title = t(app, title, &[]);
            toast(app, tx, Toast::error(title).description(error.to_string()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;

    fn limited(now: i64) -> Thread {
        Thread {
            latest_run_id: Some("run".into()),
            latest_run_completed_at: Some(Timestamp(now - HOUR)),
            status: Status::Failed,
            last_error: Some("Provider usage limit reached.".into()),
            last_error_class: Some("usage_limit".into()),
            usage_limit_reset_at: Some(Timestamp(now + HOUR)),
            ..Thread::default()
        }
    }

    #[test]
    fn a_plan_counts_only_for_the_run_and_reset_it_was_made_for() {
        let mut thread = limited(now_ms());
        let reset = thread.usage_limit_reset_at.unwrap();
        let plan = |run: &str, reset_at| {
            let run_id = run.into();
            Some(LimitRecovery { run_id, reset_at, auto_resume: true, ..Default::default() })
        };
        thread.limit_recovery = plan("run", reset);
        assert!(limit(&thread).is_some_and(|limit| limit.resumes));
        thread.limit_recovery = plan("earlier", reset);
        assert!(limit(&thread).is_some_and(|limit| !limit.resumes));
        thread.limit_recovery = plan("run", Timestamp(reset.0 - HOUR));
        assert!(limit(&thread).is_some_and(|limit| !limit.resumes));
    }

    #[test]
    fn a_reset_from_before_the_stop_is_no_promise() {
        let mut thread = limited(now_ms());
        thread.usage_limit_reset_at = Some(Timestamp(now_ms() - 2 * HOUR));
        assert!(limit(&thread).is_some_and(|limit| limit.reset.is_none()));
        thread.settled_override = Some("settled".into());
        assert!(limit(&thread).is_none());
    }

    #[test]
    fn an_error_shows_only_while_nothing_else_explains_it() {
        let mut thread = limited(now_ms());
        assert_eq!(failed_run(&thread), None, "the limit has its own row");
        thread.last_error_class = Some("provider_error".into());
        assert_eq!(failed_run(&thread).map(|run| &**run), Some("run"));
        thread.last_error_code = Some("t3_workspace_missing".into());
        assert_eq!(failed_run(&thread), None, "the message box has a banner for it");
        thread.last_error_code = None;
        thread.activity_run_status = Some(Status::Running);
        assert_eq!(failed_run(&thread), None, "the next run began");
    }
}

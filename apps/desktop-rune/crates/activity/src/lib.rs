//! What threads that are not open do right now, each in one line: the step an agent is at, or what
//! it asks.
//!
//! The server's thread list has neither, so this follows the threads that work or wait, as if they
//! were open, and lets go of each once it stops. A followed thread keeps its agent in memory on the
//! server, which is why threads at rest are never followed. How a finished one ended is read once.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use rune::Tx;
use t3_core::intent::{Connected, Disconnected, Navigate};
use t3_core::{App, EnvironmentId, ThreadRef};
use t3_store::{
    DetailChanged, DetailState, Id, ItemBody, Shell, ShellChanged, Status, Store, ThreadDetail,
    ThreadStatus, Timestamp,
};

/// Following costs a stream and a conversation in memory each.
const MOST: usize = 12;
/// A line stays at least this long, or nobody can read it.
const STAYS: Duration = Duration::from_secs(1);
/// Agents send many events a second, and most change no line.
const LOOKS: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// It waits for the person.
    Asks,
    Works,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    pub text: String,
}

/// The line of a thread changed.
pub struct LineChanged(pub ThreadRef);

#[derive(Default)]
struct Followed {
    line: Option<Line>,
    changed: Option<Instant>,
    looked: Option<Instant>,
    /// A look is planned, so events until then need none.
    planned: bool,
}

impl Followed {
    fn asks(&self) -> bool {
        self.line.as_ref().is_some_and(|line| line.kind == Kind::Asks)
    }

    /// How long until the next look may happen. A question goes as soon as it is answered.
    fn wait(&self, now: Instant) -> Duration {
        let left = |since: Option<Instant>, pace: Duration| {
            since.map_or(Duration::ZERO, |at| pace.saturating_sub(now.duration_since(at)))
        };
        let stays = if self.asks() { Duration::ZERO } else { STAYS };
        left(self.changed, stays).max(left(self.looked, LOOKS))
    }

    /// Takes in what a look found. Returns whether the line is another one.
    fn see(&mut self, now: Option<Line>, at: Instant) -> bool {
        self.looked = Some(at);
        // A gap between two steps keeps the last one, so the line does not blink. A question that is
        // gone was answered.
        let gap = now.is_none() && !self.asks();
        if gap || self.line == now {
            return false;
        }
        (self.line, self.changed) = (now, Some(at));
        true
    }
}

/// What a finished run left behind.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    run: Option<Id>,
    /// How many files it changed.
    pub files: usize,
    /// The last line of its answer.
    pub words: Option<String>,
}

#[derive(Default)]
struct Activity {
    followed: BTreeMap<ThreadRef, Followed>,
    outcomes: BTreeMap<ThreadRef, Outcome>,
    /// A finished thread whose outcome is on its way.
    reading: Option<ThreadRef>,
}

pub fn register(app: &mut App) {
    app.insert(Activity::default());
    app.on::<ShellChanged>(|app, tx, _| follow(app, tx));
    app.on::<Connected>(|app, tx, _| follow(app, tx));
    app.on::<Disconnected>(|app, tx, _| follow(app, tx));
    // The open thread takes no place of the others.
    app.on::<Navigate>(|app, tx, _| follow(app, tx));
    app.on::<DetailChanged>(|app, tx, DetailChanged(thread)| changed(app, tx, thread));
}

/// What a thread does or asks now. None while it rests, or before its first step is known.
pub fn line<'a>(app: &'a App, thread: &ThreadRef) -> Option<&'a Line> {
    app.get::<Activity>().followed.get(thread)?.line.as_ref()
}

/// How a thread the person has not opened since ended. None until it is known, and when the run left
/// neither words nor files.
pub fn outcome<'a>(app: &'a App, thread: &ThreadRef) -> Option<&'a Outcome> {
    let outcome = app.get::<Activity>().outcomes.get(thread)?;
    let run = &app.get::<Store>().thread(thread)?.latest_run_id;
    (outcome.run == *run && (outcome.files > 0 || outcome.words.is_some())).then_some(outcome)
}

struct Candidate {
    thread: ThreadRef,
    waits: bool,
    /// A view has it open already, so following it costs nothing more.
    shown: bool,
    active_at: Timestamp,
}

/// Those that wait for the person first, then those active last.
fn choose(mut candidates: Vec<Candidate>) -> BTreeSet<ThreadRef> {
    candidates.sort_by_cached_key(|it| (!it.waits, Reverse(it.active_at), it.thread.clone()));
    let (shown, others): (Vec<_>, Vec<_>) = candidates.into_iter().partition(|it| it.shown);
    shown.into_iter().chain(others.into_iter().take(MOST)).map(|it| it.thread).collect()
}

/// The machines that answer. Only the one a thread lives on can say what it does: a saved list of a
/// machine that is away, or a thread read through a link, says nothing about now.
fn live(app: &App) -> impl Iterator<Item = (&EnvironmentId, &Shell)> {
    let shells = app.get::<Store>().shells();
    shells.filter(|(id, shell)| app.environments.contains_key(*id) && !shell.is_stale())
}

fn wanted(app: &App) -> BTreeSet<ThreadRef> {
    let store = app.get::<Store>();
    let candidates = live(app).flat_map(|(environment, shell)| {
        let threads = shell.threads().filter(|thread| {
            (thread.is_working() || thread.wants_approval() || thread.wants_input())
                && t3_sidebar_row::has_row(store, thread)
        });
        threads.map(|thread| {
            let place = ThreadRef { environment: environment.clone(), thread: thread.id.clone() };
            Candidate {
                waits: thread.wants_approval() || thread.wants_input(),
                shown: store.is_shown(&place),
                active_at: thread.active_at(),
                thread: place,
            }
        })
    });
    choose(candidates.collect())
}

fn follow(app: &mut App, tx: &mut Tx) {
    let wanted = wanted(app);
    follow_only(app, tx, &wanted);
    read_next(app, tx);
}

fn follow_only(app: &mut App, tx: &mut Tx, wanted: &BTreeSet<ThreadRef>) {
    let followed = &app.get::<Activity>().followed;
    let new: Vec<_> = wanted.iter().filter(|it| !followed.contains_key(*it)).cloned().collect();
    let over: Vec<_> = followed.keys().filter(|it| !wanted.contains(*it)).cloned().collect();
    for thread in over {
        let outcome = read_outcome(app, &thread);
        let activity = app.get_mut::<Activity>();
        let had_line = activity.followed.remove(&thread).is_some_and(|it| it.line.is_some());
        if let Some(outcome) = outcome {
            activity.outcomes.insert(thread.clone(), outcome);
        }
        t3_store::unwatch_thread(app, &thread);
        if had_line {
            emit(app, tx, &thread);
        }
    }
    for thread in new {
        t3_store::watch_thread(app, &thread);
        let activity = app.get_mut::<Activity>();
        activity.outcomes.remove(&thread);
        activity.followed.insert(thread.clone(), Followed::default());
        // One that is open already sends nothing new.
        changed(app, tx, &thread);
    }
    // A question should not wait for the line before it to have had its time.
    let store = app.get::<Store>();
    let asks = |thread: &ThreadRef| {
        store.thread(thread).is_some_and(|it| it.wants_approval() || it.wants_input())
    };
    let late =
        app.get::<Activity>().followed.iter().filter(|(thread, followed)| {
            followed.line.is_some() && !followed.asks() && asks(thread)
        });
    for thread in late.map(|(thread, _)| thread.clone()).collect::<Vec<_>>() {
        look(app, tx, &thread);
    }
}

/// The unread threads, newest first.
fn unread(app: &App) -> Vec<ThreadRef> {
    let store = app.get::<Store>();
    let now = Timestamp::now();
    let unread = live(app).flat_map(|(environment, shell)| {
        let threads = shell.threads().filter(move |thread| {
            thread.is_unread()
                && !thread.is_settled()
                && shell.status(thread) == ThreadStatus::Ready
                && !shell.is_snoozed(thread, now)
                && t3_sidebar_row::has_row(store, thread)
        });
        threads.map(|thread| {
            let place = ThreadRef { environment: environment.clone(), thread: thread.id.clone() };
            (Reverse(thread.result_at()), place)
        })
    });
    let mut unread: Vec<_> = unread.collect();
    unread.sort();
    unread.into_iter().take(MOST).map(|(_, thread)| thread).collect()
}

/// Opens the next finished thread whose outcome is not known, such as one that ended while the app
/// was closed. One at a time and each only until it is read.
fn read_next(app: &mut App, tx: &mut Tx) {
    let unread = unread(app);
    let store = app.get::<Store>();
    let outcomes = &app.get::<Activity>().outcomes;
    let is_known = |thread: &ThreadRef| {
        let run = store.thread(thread).map(|it| &it.latest_run_id);
        outcomes.get(thread).is_some_and(|outcome| Some(&outcome.run) == run)
    };
    let next = unread.iter().find(|thread| !is_known(thread)).cloned();
    let gone = outcomes.keys().filter(|thread| store.thread(thread).is_none());
    let gone: Vec<_> = gone.cloned().collect();
    let activity = app.get_mut::<Activity>();
    activity.outcomes.retain(|thread, _| !gone.contains(thread));
    match activity.reading.take() {
        Some(reading) if unread.contains(&reading) => {
            activity.reading = Some(reading);
            return;
        }
        // It was opened, went on, or its machine went away.
        Some(reading) => t3_store::unwatch_thread(app, &reading),
        None => {}
    }
    if let Some(thread) = next {
        app.get_mut::<Activity>().reading = Some(thread.clone());
        t3_store::watch_thread(app, &thread);
        finish_reading(app, tx, &thread);
    }
}

fn finish_reading(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let Some(detail) = app.get::<Store>().detail(thread) else { return };
    let complete = matches!(detail.state, DetailState::Live | DetailState::Failed(_));
    let outcome = match read_outcome(app, thread) {
        Some(outcome) => outcome,
        // Nothing more will come, so do not ask for it again.
        None if complete => {
            let run = app.get::<Store>().thread(thread).and_then(|it| it.latest_run_id.clone());
            Outcome { run, ..Outcome::default() }
        }
        None => return,
    };
    let activity = app.get_mut::<Activity>();
    activity.outcomes.insert(thread.clone(), outcome);
    activity.reading = None;
    t3_store::unwatch_thread(app, thread);
    emit(app, tx, thread);
    read_next(app, tx);
}

/// Looks at once, or plans one look for everything that happens until it may.
fn changed(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    if app.get::<Activity>().reading.as_ref() == Some(thread) {
        return finish_reading(app, tx, thread);
    }
    let Some(followed) = app.get_mut::<Activity>().followed.get_mut(thread) else { return };
    if followed.planned {
        return;
    }
    let wait = followed.wait(Instant::now());
    if wait.is_zero() {
        look(app, tx, thread);
        return;
    }
    let Some(handle) = app.handle.clone() else { return };
    let to = thread.clone();
    let timer = rune::task::spawn_after("activity-line", wait, move || {
        // `look` asks for a frame itself, and only when the line is another one.
        handle.update_if(move |app: &mut App, tx: &mut Tx| {
            if let Some(followed) = app.get_mut::<Activity>().followed.get_mut(&to) {
                followed.planned = false;
                look(app, tx, &to);
            }
            false
        });
    });
    if let Some(followed) = app.get_mut::<Activity>().followed.get_mut(thread) {
        followed.planned = timer.is_ok();
    }
}

fn look(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let now = app.get::<Store>().detail(thread).filter(|it| it.is_loaded()).and_then(|detail| {
        let asks = asked(detail).map(|text| Line { kind: Kind::Asks, text });
        asks.or_else(|| step(app, thread, detail).map(|text| Line { kind: Kind::Works, text }))
    });
    let followed = app.get_mut::<Activity>().followed.get_mut(thread);
    if followed.is_some_and(|followed| followed.see(now, Instant::now())) {
        emit(app, tx, thread);
    }
}

/// Changes of a followed thread draw nothing by themselves, so this asks for the frame.
fn emit(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    app.emit(tx, LineChanged(thread.clone()));
    if let Some(handle) = &app.handle {
        handle.update(|_: &mut App, _: &mut Tx| {});
    }
}

/// The oldest question or approval, in the agent's words.
fn asked(detail: &ThreadDetail) -> Option<String> {
    let some = |words: &Option<String>| words.clone().filter(|words| !words.trim().is_empty());
    let approval = detail.pending_requests().into_iter().find_map(|request| {
        let ItemBody::ApprovalRequest(body) = &request.item.body else { return None };
        some(&body.reason).or_else(|| some(&body.prompt))
    });
    let words = approval.or_else(|| {
        detail.pending_questions().into_iter().find_map(|question| {
            let ItemBody::UserInputRequest(body) = &question.item.body else { return None };
            body.questions.first().map(|question| question.question.clone())
        })
    })?;
    let line = words.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then(|| line.chars().take(160).collect())
}

/// The latest step, as the conversation itself words it.
fn step(app: &App, thread: &ThreadRef, detail: &ThreadDetail) -> Option<String> {
    let latest = detail
        .items()
        .rev()
        .find(|item| t3_timeline_work::is_work(item) && t3_timeline_work::is_shown(item))?;
    t3_timeline_work::spoken_step(app, thread, latest)
}

/// None until the conversation has the end of the latest run.
fn read_outcome(app: &App, thread: &ThreadRef) -> Option<Outcome> {
    let store = app.get::<Store>();
    let id = store.thread(thread)?.latest_run_id.clone()?;
    let detail = store.detail(thread).filter(|detail| detail.is_loaded())?;
    if detail.run(&id)?.status.is_active() {
        return None;
    }
    let mine = || detail.items().filter(|item| item.run_id.as_ref() == Some(&id));
    let mut files = BTreeSet::new();
    // Not those the person declined.
    for item in mine().filter(|item| item.status == Status::Completed) {
        let ItemBody::FileChange(change) = &item.body else { continue };
        if change.changes.is_empty() {
            files.insert(change.file_name.as_str());
        }
        files.extend(change.changes.iter().map(|change| change.path.as_str()));
    }
    let words = mine().rev().find_map(|item| match &item.body {
        ItemBody::AssistantMessage(message) => t3_sidebar_row::last_line(&message.text),
        _ => None,
    });
    let files = files.len();
    Some(Outcome { run: Some(id), files, words })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(id: usize, waits: bool, shown: bool) -> Candidate {
        let thread = ThreadRef { environment: "e".into(), thread: id.to_string().into() };
        Candidate { thread, waits, shown, active_at: Timestamp(id as i64) }
    }

    fn holds(chosen: &BTreeSet<ThreadRef>, id: usize) -> bool {
        chosen.contains(&candidate(id, false, false).thread)
    }

    #[test]
    fn those_that_wait_come_first_and_the_open_one_takes_no_place() {
        // The oldest two wait, and the next one is open.
        let all = (0..MOST + 5).map(|id| candidate(id, id < 2, id == 2)).collect();
        let chosen = choose(all);
        assert_eq!(chosen.len(), MOST + 1);
        assert!(holds(&chosen, 0) && holds(&chosen, 1), "waiting ones, however old");
        assert!(holds(&chosen, 2), "the open one, on top of the others");
        assert!(holds(&chosen, MOST + 4) && !holds(&chosen, 3), "then the latest");
    }

    #[test]
    fn a_line_has_its_time_and_a_burst_costs_one_look() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let fresh = Followed::default();
        assert_eq!(fresh.wait(start), Duration::ZERO);
        let same = Followed { looked: Some(start), ..Followed::default() };
        assert_eq!(same.wait(after(50)), Duration::from_millis(150));
        assert_eq!(same.wait(after(200)), Duration::ZERO);
        let new = Followed { changed: Some(start), looked: Some(start), ..Followed::default() };
        assert_eq!(new.wait(after(300)), Duration::from_millis(700));
        assert_eq!(new.wait(after(1000)), Duration::ZERO);
    }

    #[test]
    fn a_step_lasts_over_a_gap_and_a_question_does_not() {
        let at = Instant::now();
        let line = |kind| Some(Line { kind, text: "it".into() });
        let mut followed = Followed::default();
        assert!(followed.see(line(Kind::Works), at));
        assert!(!followed.see(None, at), "the next step is on its way");
        assert_eq!(followed.line, line(Kind::Works));

        assert!(followed.see(line(Kind::Asks), at));
        assert_eq!(followed.wait(at + LOOKS), Duration::ZERO, "an answer shows at once");
        assert!(followed.see(None, at), "answered");
        assert_eq!(followed.line, None);
    }

    #[test]
    fn a_thread_that_is_open_already_has_its_line_at_once() {
        let mut app = App::default();
        t3_store::register(&mut app);
        t3_prefs::register(&mut app);
        app.insert(Activity::default());
        let asking = t3_store::fixtures::fill(&mut app).asking;
        let mut tx = Tx::default();
        follow_only(&mut app, &mut tx, &BTreeSet::from([asking.clone()]));
        assert_eq!(line(&app, &asking).map(|line| line.kind), Some(Kind::Asks));

        follow_only(&mut app, &mut tx, &BTreeSet::new());
        assert_eq!(line(&app, &asking), None, "let go");
        assert!(app.get::<Store>().is_shown(&asking), "its own view stays");
    }

    #[test]
    fn the_question_is_one_line_and_an_approval_goes_before_it() {
        let mut app = App::default();
        t3_store::register(&mut app);
        let asking = t3_store::fixtures::fill(&mut app).asking;
        let detail = app.get::<Store>().detail(&asking).unwrap();
        let approvals = detail.pending_requests();
        let ItemBody::ApprovalRequest(first) = &approvals[0].item.body else { panic!() };
        let words = first.reason.as_ref().or(first.prompt.as_ref()).unwrap();
        let line = asked(detail).unwrap();
        assert!(!line.contains('\n'));
        assert!(line.starts_with(words.split_whitespace().next().unwrap()));
    }

    #[test]
    fn an_outcome_is_read_once_the_run_is_over() {
        let mut app = App::default();
        t3_store::register(&mut app);
        let long = t3_store::fixtures::fill(&mut app).long;
        let mut tx = Tx::default();
        let run = app.get::<Store>().detail(&long).unwrap().active_run().unwrap().id.clone();
        t3_store::fixtures::patch(
            &mut app,
            &mut tx,
            "long",
            serde_json::json!({ "latestRunId": run }),
        );
        assert_eq!(read_outcome(&app, &long), None, "still at work");
        t3_store::fixtures::finish_turn(&mut app, &mut tx, &long);
        let outcome = read_outcome(&app, &long).expect("it is over");
        assert!(outcome.files > 0 || outcome.words.is_some());
        assert_eq!(outcome.run, Some(run));
    }
}

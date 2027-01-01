//! Where a thread goes on when its agent cannot: which account and model to suggest, learned from
//! how the person switched before.
//!
//! Whatever says why a thread stopped asks [`suggestion`] what to put on its button, [`go`] does it
//! and [`cancel`] calls a countdown off. [`buttons`] draws the two for a row that has no look of its
//! own. With the setting `handoff_by_itself` a usage limit starts the suggestion after a countdown.

mod by_itself;
mod choose;
mod go;
mod memory;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use rune::{El, Tx};
use t3_core::intent::Navigate;
use t3_core::{App, EnvironmentId, ThreadRef};
use t3_model_picker as picker;
use t3_prefs::server::{ProvidersChanged, ServerSettingsChanged};
use t3_prefs::{now_ms, t};
use t3_store::{
    DetailChanged, Id, Item, ItemBody, ModelSelection, Run, ShellChanged, Status, Store,
};
use t3_ui::{Button, ButtonKind, ButtonSize};

use crate::by_itself::Countdown;
use crate::choose::Stopped;
use crate::memory::{Memory, Shown, Turn, Why, is_same};

pub use by_itself::cancel;

#[derive(Default)]
struct State {
    memory: Memory,
    /// The last turn of every listed thread.
    turns: HashMap<ThreadRef, Turn>,
    /// The newest change seen in each machine's list.
    marks: HashMap<EnvironmentId, u64>,
    shown: RefCell<Shown>,
    /// The turn each thread was handed on from. It stays after the server agreed, as the next turn
    /// shows only a moment later and a second press in between would send twice.
    going: HashMap<ThreadRef, Id>,
    counting: HashMap<ThreadRef, Countdown>,
    /// Stops that were handed on, called off or passed over, so none starts by itself again.
    settled: HashSet<(ThreadRef, Id)>,
}

pub fn register(app: &mut App) {
    let memory = Memory::load(app);
    app.insert(State { memory, ..State::default() });
    app.on::<ShellChanged>(|app, tx, ShellChanged(environment)| look(app, tx, environment));
    // The list can come before the accounts, and then nothing more on a quiet machine.
    app.on::<ProvidersChanged>(|app, tx, it| look(app, tx, &it.environment));
    app.on::<ServerSettingsChanged>(|app, tx, it| look(app, tx, &it.environment));
    app.on::<Navigate>(|app, tx, Navigate(route)| by_itself::shown(app, tx, route));
    app.on::<DetailChanged>(|app, tx, DetailChanged(thread)| by_itself::begin(app, tx, thread));
}

fn look(app: &mut App, tx: &mut Tx, environment: &EnvironmentId) {
    memory::watch(app, environment);
    by_itself::consider(app, tx, environment);
}

/// How many switches the suggestions rest on.
pub fn learned(app: &App) -> usize {
    app.try_get::<State>().map_or(0, |state| state.memory.switches.len())
}

/// Forgets every switch. The thread list is not read again, which would bring them back.
pub fn forget(app: &mut App, tx: &mut Tx) {
    app.get_mut::<State>().memory.switches.clear();
    memory::save(app);
    tx.animated();
}

/// The turn a thread stands still at.
#[derive(Clone, Debug, PartialEq)]
struct Stop {
    run: Id,
    model: ModelSelection,
    why: Why,
}

/// None while the thread works, waits for the person, or stopped for a reason no other agent can
/// help with. Needs the conversation, so the thread has to be open.
fn stop(app: &App, thread: &ThreadRef) -> Option<Stop> {
    let store = app.get::<Store>();
    let row = store.thread(thread)?;
    let is_away = row.is_archived()
        || row.handoff.is_some()
        || row.settled_override.as_deref() == Some("settled")
        || row.is_subagent();
    if is_away || row.can_stop() || row.pending_runtime_request.is_some() {
        return None;
    }
    let detail = store.detail(thread)?;
    // Messages in the queue are runs too, and newer than the one that stopped.
    let ran = |run: &&Run| run.status != Status::Queued;
    let run = detail.runs.iter().filter(ran).max_by_key(|run| run.ordinal)?;
    // The folder was not ready yet, which its own row can try again.
    run.started_at?;
    let why = match run.status {
        Status::Interrupted => Why::Choice,
        Status::Failed => match row.last_error_class.as_deref()? {
            "usage_limit" => Why::Limit,
            "validation_error" => return None,
            _ if row.last_error_code.as_deref().is_some_and(|it| it.contains("workspace")) => {
                return None;
            }
            _ => Why::Error,
        },
        _ => return None,
    };
    Some(Stop { run: run.id.clone(), model: run.model_selection.clone(), why })
}

/// What a stopped thread should go on with: what the person picked in the message box since, else
/// the best there is.
fn target(app: &App, thread: &ThreadRef, stop: &Stop) -> Option<ModelSelection> {
    let picked = picker::choice(app, thread);
    if picked.blocked.is_none() && !is_same(&picked.model, &stop.model) {
        return Some(picked.model);
    }
    let environment = &thread.environment;
    let from = memory::spot(app, environment, &stop.model);
    let stopped =
        Stopped { instance: from.instance, driver: from.driver, model: from.model, why: stop.why };
    let switches = &app.get::<State>().memory.switches;
    let (places, out) = (picker::places(app, thread), memory::out(app, environment));
    let target = choose::choose(&stopped, &places, switches, &out, now_ms())?;
    if target.same_model {
        let own = ModelSelection {
            instance_id: target.instance.as_str().into(),
            model: target.model.as_str().into(),
            options: stop.model.options.clone(),
        };
        return Some(picker::sendable(app, environment, &own));
    }
    let is_it = |it: &&memory::Switch| {
        it.to.instance == target.instance && it.to.model == target.model && it.options.is_some()
    };
    let known = switches.iter().rev().find(is_it).and_then(|it| it.options.clone());
    Some(picker::as_last_used(app, environment, &target.instance, &target.model, known))
}

/// "GPT-6.3 Astra, High", or the account when only that changes.
fn words(app: &App, thread: &ThreadRef, stop: &Stop, model: &ModelSelection) -> Option<String> {
    let environment = &thread.environment;
    let named = picker::named(app, environment, model)?;
    let (from, to) =
        (memory::spot(app, environment, &stop.model), memory::spot(app, environment, model));
    if from.driver == to.driver && picker::is_model(&to.driver, &from.model, &to.model) {
        return Some(named.account);
    }
    let words = [vec![named.model], named.how].concat().join(", ");
    Some(if named.is_one_of_several { format!("{words} ({})", named.account) } else { words })
}

/// The way on for a stopped thread, in words.
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    /// The turn that was cut off. A row about an older one has nothing to offer.
    pub run: Id,
    /// "Continue with GPT-6.3 Astra, High".
    pub label: String,
    /// It was pressed, or the countdown ran out.
    pub is_going: bool,
    /// When it starts by itself, in milliseconds since 1970.
    pub starts_at: Option<i64>,
    /// The next agent does not get the files attached in this thread.
    pub leaves_files: bool,
}

impl Suggestion {
    /// What to know before pressing it, each on a line of its own.
    pub fn notes(&self, app: &App) -> Vec<String> {
        let starts = self.starts_in();
        let starts = starts.map(|n| t(app, "Starts by itself in {n}s.", &[("n", n.into())]));
        let files = "The next agent does not get your attached files.";
        let files = self.leaves_files.then(|| t(app, files, &[]));
        starts.into_iter().chain(files).collect()
    }

    /// Full seconds left of the countdown.
    fn starts_in(&self) -> Option<i64> {
        self.starts_at.map(|at| ((at - now_ms()).max(0) + 999) / 1000)
    }

    /// When the countdown reads differently, for whoever shows it to draw again.
    pub fn changes_at(&self) -> Option<i64> {
        Some(self.starts_at? - (self.starts_in()? - 1).max(0) * 1000)
    }
}

/// None when the thread does not stand still, or nothing else can take it. Needs the conversation,
/// so the thread has to be open. Draw it again when it [`Suggestion::changes_at`].
pub fn suggestion(app: &App, thread: &ThreadRef) -> Option<Suggestion> {
    let state = app.try_get::<State>()?;
    let stop = stop(app, thread)?;
    let model = target(app, thread, &stop)?;
    let words = words(app, thread, &stop, &model)?;
    let is_going = state.going.get(thread) == Some(&stop.run);
    let counting = state.counting.get(thread).filter(|it| it.run == stop.run && !is_going);
    let starts_at = counting.and_then(|it| it.ends_at);
    let leaves_files = leaves_files(app, thread, &stop, &model);
    if picker::choice(app, thread).model != model {
        state.shown.borrow_mut().insert(thread.clone(), (stop.run.clone(), model));
    }
    Some(Suggestion {
        run: stop.run,
        label: t(app, "Continue with {model}", &[("model", words.into())]),
        is_going,
        starts_at,
        leaves_files,
    })
}

/// Hands the thread to what [`suggestion`] says. Safe to call twice: one stop goes on once.
pub fn go(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    go::go_on(app, tx, thread, false);
}

/// The suggestion, and Cancel while it counts down.
pub fn buttons(app: &App, thread: &ThreadRef, it: &Suggestion) -> Vec<El> {
    let of = thread.clone();
    let main = Button::new(it.label.clone())
        .key(format!("handoff-{}", thread.thread))
        .kind(ButtonKind::Primary)
        .size(ButtonSize::Xs)
        .busy(it.is_going)
        .on_press(move |app, tx| go(app, tx, &of))
        .build(app);
    let of = thread.clone();
    let stop = it.starts_at.map(|_| {
        Button::new(t(app, "Cancel", &[]))
            .key(format!("handoff-cancel-{}", thread.thread))
            .size(ButtonSize::Xs)
            .on_press(move |app, tx| cancel(app, tx, &of))
            .build(app)
    });
    [main].into_iter().chain(stop).collect()
}

/// The next agent is told what was said, and does not get the files.
fn leaves_files(app: &App, thread: &ThreadRef, stop: &Stop, to: &ModelSelection) -> bool {
    let (from, to) = (&stop.model.instance_id, &to.instance_id);
    let has_files = |item: &std::sync::Arc<Item>| matches!(&item.body, ItemBody::UserMessage(message) if !message.attachments.is_empty());
    let detail = app.get::<Store>().detail(thread);
    !picker::shares_conversations(app, &thread.environment, from, to)
        && detail.is_some_and(|detail| detail.items().any(has_files))
}

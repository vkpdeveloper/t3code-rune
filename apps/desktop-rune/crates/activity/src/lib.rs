//! What threads that are not open do right now, each in one line: the step an agent is at, or what
//! it asks.
//!
//! The server's thread list has neither, so this follows the threads that work or wait, as if they
//! were open, and lets go of each once it stops. A followed thread keeps its agent in memory on the
//! server, which is why threads at rest are never followed.

use std::collections::{BTreeMap, BTreeSet};

use rune::Tx;
use t3_core::intent::{Connected, Disconnected};
use t3_core::{App, ThreadRef};
use t3_store::{DetailChanged, ItemBody, ShellChanged, Store, ThreadDetail};

/// Following costs a stream and a conversation in memory each.
const MOST: usize = 12;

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
struct Activity {
    followed: BTreeSet<ThreadRef>,
    lines: BTreeMap<ThreadRef, Line>,
}

pub fn register(app: &mut App) {
    app.insert(Activity::default());
    app.on::<ShellChanged>(|app, tx, _| follow(app, tx));
    app.on::<Connected>(|app, tx, _| follow(app, tx));
    app.on::<Disconnected>(|app, tx, _| follow(app, tx));
    app.on::<DetailChanged>(|app, tx, DetailChanged(thread)| read(app, tx, thread));
}

/// What a thread does or asks now. None while it rests, or before its first step is known.
pub fn line<'a>(app: &'a App, thread: &ThreadRef) -> Option<&'a Line> {
    app.get::<Activity>().lines.get(thread)
}

/// Those that wait for the person first, then those active last.
fn wanted(app: &App) -> BTreeSet<ThreadRef> {
    let store = app.get::<Store>();
    let mut threads: Vec<_> = store
        .threads()
        .filter(|(environment, thread)| {
            app.environments.contains_key(*environment)
                && thread.is_listed()
                && (thread.is_working() || thread.wants_approval() || thread.wants_input())
        })
        .map(|(environment, thread)| {
            let waits = thread.wants_approval() || thread.wants_input();
            let place = ThreadRef { environment: environment.clone(), thread: thread.id.clone() };
            (!waits, std::cmp::Reverse(thread.active_at()), place)
        })
        .collect();
    threads.sort();
    threads.into_iter().take(MOST).map(|(.., thread)| thread).collect()
}

fn follow(app: &mut App, tx: &mut Tx) {
    let wanted = wanted(app);
    let followed = std::mem::take(&mut app.get_mut::<Activity>().followed);
    for thread in wanted.difference(&followed) {
        t3_store::open_thread(app, thread);
    }
    for thread in followed.difference(&wanted) {
        t3_store::close_thread(app, thread);
        if app.get_mut::<Activity>().lines.remove(thread).is_some() {
            app.emit(tx, LineChanged(thread.clone()));
        }
    }
    app.get_mut::<Activity>().followed = wanted;
}

fn read(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    if !app.get::<Activity>().followed.contains(thread) {
        return;
    }
    let now = app.get::<Store>().detail(thread).and_then(|detail| {
        let asks = asked(detail).map(|text| Line { kind: Kind::Asks, text });
        asks.or_else(|| step(app, thread, detail).map(|text| Line { kind: Kind::Works, text }))
    });
    let lines = &mut app.get_mut::<Activity>().lines;
    if lines.get(thread) == now.as_ref() {
        return;
    }
    match now {
        Some(line) => lines.insert(thread.clone(), line),
        // A gap between two steps keeps the last one, so the line does not blink.
        None => return,
    };
    app.emit(tx, LineChanged(thread.clone()));
}

/// The oldest question or approval, in the agent's words.
fn asked(detail: &ThreadDetail) -> Option<String> {
    let approval = detail.pending_requests().into_iter().find_map(|request| {
        let ItemBody::ApprovalRequest(body) = &request.item.body else { return None };
        body.reason.clone().or_else(|| body.prompt.clone())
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

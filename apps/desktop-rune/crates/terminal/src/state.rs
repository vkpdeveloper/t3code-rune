//! What the window remembers: open sessions, how each thread arranges them, and what the servers
//! say is running.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rune::{Live, TextEdit, Tx};
use serde_json::{Value, json};
use t3_core::{App, EnvironmentId, StreamEvent, Subscription, ThreadRef};
use t3_prefs::{t, ui_state};

use crate::find::Find;
use crate::hover::Checked;
use crate::layout::{Layout, next_id};
use crate::session::{Key, Session};

/// The drawer and the right panel each arrange a thread's terminals their own way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Surface {
    Drawer,
    Panel,
}

impl Surface {
    pub fn name(self) -> &'static str {
        match self {
            Self::Drawer => "terminal-drawer",
            Self::Panel => "terminal-panel",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub surface: Surface,
    pub thread: ThreadRef,
}

impl Place {
    pub fn drawer(thread: &ThreadRef) -> Self {
        Self { surface: Surface::Drawer, thread: thread.clone() }
    }

    pub fn panel(thread: &ThreadRef) -> Self {
        Self { surface: Surface::Panel, thread: thread.clone() }
    }

    fn stored(&self) -> String {
        let ThreadRef { environment, thread } = &self.thread;
        format!("{}.{environment}.{thread}", self.surface.name())
    }
}

#[derive(Default)]
pub struct Terminals {
    pub sessions: HashMap<Key, Session>,
    /// Counts views, to know which hidden session was used last.
    pub clock: u64,
    pub find: Option<Find>,
    /// What was last searched for, kept for the next search.
    pub query: TextEdit,
    /// The measured width of a character, and the font it is for.
    pub advance: Option<(String, f32)>,
    /// Paths the pointer passed over in output.
    pub files: HashMap<(EnvironmentId, String), Checked>,
    /// The height of each thread's drawer, moving while it opens and shuts.
    pub rooms: RefCell<HashMap<ThreadRef, Live<f32>>>,
    layouts: RefCell<HashMap<Place, Layout>>,
    feeds: HashMap<EnvironmentId, Feed>,
    /// Reserve the id until the close reply, even if metadata arrives first.
    closing: HashSet<Key>,
}

/// One server's list of terminals.
#[derive(Default)]
struct Feed {
    connection: u64,
    stream: Option<Subscription>,
    /// Keep the old list for layout until a fresh snapshot tells us which shells are idle.
    fresh: bool,
    manager: Option<String>,
    terminals: HashMap<Key, Summary>,
    // Shared by all visible rows until terminal metadata changes.
    running: OnceCell<HashMap<Arc<str>, usize>>,
}

#[derive(PartialEq)]
struct Summary {
    label: String,
    busy: bool,
    cwd: String,
}

/// A draft with a shell must start on the same machine, even if the drawer is hidden.
pub fn has_sessions(app: &App, thread: &ThreadRef) -> bool {
    app.try_get::<Terminals>().is_some()
        && [Place::drawer(thread), Place::panel(thread)]
            .iter()
            .any(|place| !layout(app, place).groups.is_empty())
}

pub fn layout(app: &App, place: &Place) -> Layout {
    let terminals = app.get::<Terminals>();
    if let Some(layout) = terminals.layouts.borrow().get(place) {
        return layout.clone();
    }
    let mut layout = ui_state::get::<Layout>(app, &place.stored()).unwrap_or_default();
    follow(app, place, &mut layout, &HashSet::new());
    terminals.layouts.borrow_mut().insert(place.clone(), layout.clone());
    layout
}

pub fn change(app: &mut App, place: &Place, change: impl FnOnce(&mut Layout)) {
    let before = layout(app, place);
    let mut after = before.clone();
    change(&mut after);
    if after == before {
        return;
    }
    if after == Layout::default() {
        ui_state::remove(app, &place.stored());
    } else {
        ui_state::set(app, &place.stored(), &after);
    }
    app.get_mut::<Terminals>().layouts.get_mut().insert(place.clone(), after);
}

/// Where a terminal is shown.
pub fn place_of(app: &App, key: &Key) -> Place {
    let panel = Place::panel(&key.thread);
    if layout(app, &panel).contains(&key.id) { panel } else { Place::drawer(&key.thread) }
}

/// `before` is what the server listed until now.
fn follow(app: &App, place: &Place, layout: &mut Layout, before: &HashSet<Key>) {
    let terminals = app.get::<Terminals>();
    let Some(feed) = terminals.feeds.get(&place.thread.environment) else { return };
    let here = |key: &&Key| key.thread == place.thread;
    let seen = before
        .iter()
        .filter(here)
        .filter(|key| !terminals.closing.contains(key))
        .map(|key| key.id.to_string())
        .collect();
    let mut listed: Vec<String> = feed
        .terminals
        .keys()
        .filter(here)
        .filter(|key| !terminals.closing.contains(key))
        .map(|key| key.id.to_string())
        .collect();
    listed.sort_by_key(|id| (number(id).unwrap_or(u32::MAX), id.clone()));
    // A terminal nobody here has placed goes to the drawer, not to both.
    let other = match place.surface {
        Surface::Panel => {
            listed.retain(|id| layout.contains(id));
            None
        }
        Surface::Drawer => {
            let panel = Place::panel(&place.thread);
            Some(self::layout(app, &panel))
        }
    };
    if let Some(panel) = other {
        listed.retain(|id| !panel.contains(id));
    }
    layout.reconcile(&listed, &seen);
}

fn reconcile(app: &mut App, thread: &ThreadRef, before: &HashSet<Key>) {
    for place in [Place::panel(thread), Place::drawer(thread)] {
        let loaded = app.get::<Terminals>().layouts.borrow().contains_key(&place);
        if loaded {
            let mut next = layout(app, &place);
            follow(app, &place, &mut next, before);
            change(app, &place, |layout| *layout = next);
        }
    }
}

/// Follows a server's list of terminals.
pub fn connect(app: &mut App, environment: &EnvironmentId) {
    let feed = app.get_mut::<Terminals>().feeds.entry(environment.clone()).or_default();
    feed.fresh = false;
    feed.connection += 1;
    let connection = feed.connection;
    let id = environment.clone();
    let hear = move |app: &mut App, tx: &mut Tx, event| {
        let feed = app.get_mut::<Terminals>().feeds.get_mut(&id);
        let Some(feed) = feed.filter(|feed| feed.connection == connection) else { return false };
        let changed = match event {
            StreamEvent::Values(values) => {
                let mut changed = false;
                for value in values {
                    changed |= heard(app, &id, &value);
                }
                changed
            }
            StreamEvent::End(_) => std::mem::take(&mut feed.fresh),
        };
        if changed {
            tx.animated();
        }
        changed
    };
    let stream = app.subscribe_if(environment, "subscribeTerminalMetadata", json!({}), hear);
    if let Some(feed) = app.get_mut::<Terminals>().feeds.get_mut(environment) {
        feed.stream = stream;
    }
}

pub fn disconnect(app: &mut App, environment: &str) {
    if let Some(feed) = app.get_mut::<Terminals>().feeds.get_mut(environment) {
        feed.connection += 1;
        feed.stream = None;
        feed.fresh = false;
    }
}

fn summary(environment: &EnvironmentId, value: &Value) -> Option<(Key, Summary)> {
    let text = |name: &str| value.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
    let thread = ThreadRef { environment: environment.clone(), thread: text("threadId").into() };
    let summary = Summary {
        label: text("label"),
        busy: value.get("hasRunningSubprocess").and_then(Value::as_bool) == Some(true),
        cwd: text("cwd"),
    };
    (value.get("terminalId")?.is_string())
        .then(|| (Key { thread, id: text("terminalId").into() }, summary))
}

fn heard(app: &mut App, environment: &EnvironmentId, event: &Value) -> bool {
    let terminals = app.get_mut::<Terminals>();
    let Some(feed) = terminals.feeds.get_mut(environment) else { return false };

    let before;
    let mut threads: HashSet<ThreadRef> = HashSet::new();
    match event.get("type").and_then(Value::as_str) {
        Some("snapshot") => {
            let manager = event.get("managerId").and_then(Value::as_str).map(str::to_owned);
            if manager != feed.manager {
                // A restarted server forgot its shells. The next attach starts them again.
                before = HashSet::new();
                feed.manager = manager;
            } else {
                before = feed.terminals.keys().cloned().collect();
            }
            let listed = event.get("terminals").and_then(Value::as_array);
            let listed = listed.into_iter().flatten();
            let fresh: HashMap<_, _> =
                listed.filter_map(|value| summary(environment, value)).collect();
            threads.extend(feed.terminals.keys().chain(fresh.keys()).map(|k| k.thread.clone()));
            feed.terminals = fresh;
            feed.fresh = true;
        }
        Some("upsert") => {
            let found = event.get("terminal").and_then(|value| summary(environment, value));
            let Some((key, summary)) = found else { return false };
            // A prompt or busy-state change does not alter the layout.
            if let Some(current) = feed.terminals.get_mut(&key) {
                if *current == summary {
                    return false;
                }
                feed.running.take();
                let ended = current.busy && !summary.busy;
                *current = summary;
                if ended {
                    crate::session::program_ended(app, &key);
                }
                return true;
            }
            before = feed.terminals.keys().cloned().collect();
            threads.insert(key.thread.clone());
            feed.terminals.insert(key, summary);
        }
        Some("remove") => {
            let Some((key, _)) = summary(environment, event) else { return false };
            before = feed.terminals.keys().cloned().collect();
            feed.terminals.remove(&key);
            threads.insert(key.thread);
        }
        _ => return false,
    }
    feed.running.take();
    threads.iter().for_each(|thread| reconcile(app, thread, &before));
    true
}

pub fn is_closing(app: &App, key: &Key) -> bool {
    app.get::<Terminals>().closing.contains(key)
}

pub fn closing(app: &mut App, key: &Key) {
    app.get_mut::<Terminals>().closing.insert(key.clone());
}

/// The server answered. When it could not close the terminal, its list brings it back.
pub fn closed(app: &mut App, key: &Key, done: bool) {
    let terminals = app.get_mut::<Terminals>();
    terminals.closing.remove(key);
    if done && let Some(feed) = terminals.feeds.get_mut(&key.thread.environment) {
        feed.terminals.remove(key);
        feed.running.take();
    }
}

/// An id no terminal of the thread uses, here or on the server.
pub fn free_id(app: &App, thread: &ThreadRef) -> String {
    let drawer = layout(app, &Place::drawer(thread));
    let panel = layout(app, &Place::panel(thread));
    let terminals = app.get::<Terminals>();
    let feed = terminals.feeds.get(&thread.environment);
    let remote = feed.into_iter().flat_map(|feed| feed.terminals.keys());
    let known = remote.chain(&terminals.closing).filter(|key| &key.thread == thread);
    let mut taken: HashSet<_> = known.filter_map(|key| number(&key.id)).collect();
    taken.extend(drawer.ids().chain(panel.ids()).filter_map(|id| number(id)));
    next_id(|id| number(id).is_some_and(|n| taken.contains(&n)))
}

fn number(id: &str) -> Option<u32> {
    let rest = id.strip_prefix("term-").or_else(|| id.strip_prefix("terminal-"))?;
    rest.split('-').next()?.parse().ok()
}

fn current_feed<'a>(app: &'a App, thread: &ThreadRef) -> Option<&'a Feed> {
    let feed = app.try_get::<Terminals>()?.feeds.get(&thread.environment)?;
    feed.fresh.then_some(feed)
}

/// Only shells with a running subprocess count, across the drawer and panel.
pub fn running_count(app: &App, thread: &ThreadRef) -> usize {
    let Some(feed) = current_feed(app, thread) else { return 0 };
    let counts = feed.running.get_or_init(|| {
        let mut counts = HashMap::new();
        for (key, summary) in &feed.terminals {
            if summary.busy {
                *counts.entry(key.thread.thread.clone()).or_default() += 1;
            }
        }
        counts
    });
    counts.get(&thread.thread).copied().unwrap_or_default()
}

/// Whether the server says that a shell has nothing running, which not knowing is not.
pub fn is_idle(app: &App, key: &Key) -> bool {
    let feed = current_feed(app, &key.thread);
    feed.and_then(|feed| feed.terminals.get(key)).is_some_and(|summary| !summary.busy)
}

/// Whether a terminal is running a subprocess according to the latest metadata.
pub fn is_busy(app: &App, thread: &ThreadRef, id: &Arc<str>) -> bool {
    let Some(feed) = current_feed(app, thread) else { return false };
    let key = Key { thread: thread.clone(), id: id.clone() };
    feed.terminals.get(&key).is_some_and(|summary| summary.busy)
}

/// An idle shell may have changed directory or have input waiting at the prompt.
/// Two clicks before the next terminal snapshot must also get different shells.
pub fn command_terminal(app: &App, thread: &ThreadRef) -> Arc<str> {
    format!("{}-{}", free_id(app, thread), t3_store::new_id()).into()
}

/// Reuse an idle shell unless the script needs a dedicated one. Until a fresh snapshot
/// arrives, always choose a new id rather than risk interrupting a running command.
pub fn script_terminal(app: &App, thread: &ThreadRef, dedicated: bool) -> Arc<str> {
    let Some(feed) = current_feed(app, thread) else {
        return format!("term-1-{}", t3_store::new_id()).into();
    };
    let mut taken = HashSet::new();
    let mut idle = None;
    let closing = &app.get::<Terminals>().closing;
    for (key, terminal) in &feed.terminals {
        if key.thread != *thread {
            continue;
        }
        // Both term-3 and terminal-3-<uuid> occupy number 3.
        let id = &key.id;
        let Some(n) = number(id) else { continue };
        taken.insert(n);
        if !terminal.busy
            && !dedicated
            && !closing.contains(key)
            && idle.is_none_or(|best| (n, id) < best)
        {
            idle = Some((n, id));
        }
    }
    if let Some((_, id)) = idle {
        return id.clone();
    }
    let free = (1..).find(|n| !taken.contains(n)).unwrap_or(1);
    format!("term-{free}").into()
}

/// What runs in the terminal, or its number while it waits at a prompt.
pub fn label(app: &App, key: &Key) -> String {
    let summary = app
        .get::<Terminals>()
        .feeds
        .get(&key.thread.environment)
        .and_then(|feed| feed.terminals.get(key));
    if let Some(summary) = summary
        && summary.busy
    {
        let title = crate::session::get(app, key)
            .and_then(|session| session.shared.engine.lock().title.clone());
        if let Some(title) = title {
            return title;
        }
        if !summary.label.is_empty() {
            return summary.label.clone();
        }
    }
    match number(&key.id) {
        Some(number) => {
            t(app, "Terminal {number}", &[("number", number.to_string().as_str().into())])
        }
        None => key.id.to_string(),
    }
}

/// The folder the shell is in, as far as the server knows.
pub fn folder(app: &App, key: &Key) -> Option<String> {
    let feed = app.get::<Terminals>().feeds.get(&key.thread.environment);
    feed.and_then(|feed| feed.terminals.get(key))
        .map(|summary| summary.cwd.clone())
        .filter(|cwd| !cwd.is_empty())
        .or_else(|| crate::session::cwd(app, &key.thread))
}

pub fn key(place: &Place, id: &str) -> Key {
    Key::new(&place.thread, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_use_only_a_current_terminal_snapshot_for_their_thread() {
        let mut app = App::default();
        app.insert(Terminals::default());
        let thread = ThreadRef { environment: "local".into(), thread: "a".into() };
        let env = &thread.environment;
        connect(&mut app, env);
        assert!(script_terminal(&app, &thread, false).starts_with("term-1-"));

        heard(
            &mut app,
            env,
            &json!({ "type": "snapshot", "terminals": [
                { "threadId": "a", "terminalId": "term-1", "hasRunningSubprocess": true },
                { "threadId": "b", "terminalId": "term-2", "hasRunningSubprocess": true },
            ] }),
        );
        assert!(is_busy(&app, &thread, &"term-1".into()));
        let same = json!({"type":"upsert","terminal":{
            "threadId":"a", "terminalId":"term-1", "hasRunningSubprocess":true
        }});
        assert!(!heard(&mut app, env, &same));
        assert!(!heard(&mut app, env, &json!({"type":"unknown"})));
        assert_eq!(&*script_terminal(&app, &thread, false), "term-2");
        heard(
            &mut app,
            env,
            &json!({ "type": "upsert", "terminal": {
                "threadId": "a", "terminalId": "terminal-2-0af3", "hasRunningSubprocess": false
            }}),
        );
        assert_eq!(running_count(&app, &thread), 1);
        assert_eq!(&*script_terminal(&app, &thread, false), "terminal-2-0af3");
        assert_eq!(&*script_terminal(&app, &thread, true), "term-3");
        let first = command_terminal(&app, &thread);
        assert_eq!(number(&first), Some(3));
        assert_ne!(first, command_terminal(&app, &thread));
        heard(&mut app, env, &json!({ "type": "remove", "threadId": "a", "terminalId": "term-1" }));
        assert_eq!(running_count(&app, &thread), 0);
        assert_eq!(&*script_terminal(&app, &thread, true), "term-1");

        heard(
            &mut app,
            env,
            &json!({ "type": "upsert", "terminal": {
                "threadId": "a", "terminalId": "terminal-2-0af3", "hasRunningSubprocess": true
            }}),
        );
        assert!(is_busy(&app, &thread, &"terminal-2-0af3".into()));
        assert_eq!(&*script_terminal(&app, &thread, false), "term-1");

        assert_eq!(running_count(&app, &thread), 1);
        heard(
            &mut app,
            env,
            &json!({ "type": "upsert", "terminal": {
                "threadId": "a", "terminalId": "terminal-2-0af3", "hasRunningSubprocess": false
            }}),
        );
        assert_eq!(running_count(&app, &thread), 0);
        let other = ThreadRef { environment: env.clone(), thread: "b".into() };
        assert_eq!(running_count(&app, &other), 1);
        disconnect(&mut app, env);
        assert_eq!(running_count(&app, &other), 0);
        assert_eq!(running_count(&app, &thread), 0);
        assert!(script_terminal(&app, &thread, false).starts_with("term-1-"));
        connect(&mut app, env);
        assert!(script_terminal(&app, &thread, false).starts_with("term-1-"));
    }
}

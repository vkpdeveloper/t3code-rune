//! What was learned from how the person moves threads between models. It stays on this computer
//! and holds no text of any conversation.

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use t3_core::{App, EnvironmentId, ThreadRef};
use t3_prefs::types::ModelOption;
use t3_prefs::{now_ms, server, ui_state};
use t3_store::{Id, ModelSelection, Status, Store, Thread, Timestamp};

use crate::State;
use crate::choose::Out;

const KEY: &str = "handoff.learned";
/// Newer switches push the oldest out.
const MOST: usize = 300;
/// Taken from the thread list of one machine at first.
const MOST_AT_FIRST: usize = 100;
pub const DAY: i64 = 24 * 3600 * 1000;
/// How long an account counts as used up when nothing says when it is back.
const UNKNOWN_RESET: i64 = 3600 * 1000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Why {
    Limit,
    Error,
    #[default]
    Choice,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Spot {
    pub instance: String,
    pub driver: String,
    /// Empty when only the account is known.
    pub model: String,
}

/// A thread went on with another model than its turn before.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Switch {
    pub at: i64,
    pub machine: String,
    pub from: Spot,
    pub to: Spot,
    pub why: Why,
    /// Effort and speed it went on with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<ModelOption>>,
    /// When the limit that stopped `from` ends.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
    /// What was suggested, when they took something else.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passed: Option<Spot>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    pub switches: Vec<Switch>,
    /// Machines whose thread list was read for a start.
    pub read: BTreeSet<String>,
    /// "Do this by itself next time" was shown.
    pub offered: bool,
}

impl Memory {
    pub fn load(app: &App) -> Self {
        ui_state::get(app, KEY).unwrap_or_default()
    }

    pub fn add(&mut self, switch: Switch) {
        let at = self.switches.partition_point(|it| it.at <= switch.at);
        self.switches.insert(at, switch);
        let over = self.switches.len().saturating_sub(MOST);
        self.switches.drain(..over);
    }
}

pub fn save(app: &mut App) {
    let memory = app.get::<State>().memory.clone();
    ui_state::set(app, KEY, &memory);
}

/// The last turn of a thread, as its row in the list told it.
#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    pub run: Id,
    pub model: ModelSelection,
    /// Why it stopped, if it was cut off.
    pub cut_off: Option<Why>,
    /// When the limit that stopped it ends.
    pub until: Option<i64>,
}

impl Turn {
    pub fn of(thread: &Thread) -> Option<Self> {
        Some(Self {
            run: thread.latest_run_id.clone()?,
            model: thread.model_selection.clone(),
            cut_off: cut_off(thread),
            until: thread
                .usage_limit_reset_at
                .or(thread.latest_run_completed_at.map(|at| Timestamp(at.0 + UNKNOWN_RESET)))
                .map(|at| at.0),
        })
    }
}

/// Why the latest turn did not end by itself.
pub fn cut_off(thread: &Thread) -> Option<Why> {
    if thread.is_working() {
        return None;
    }
    match thread.status {
        Status::Interrupted => Some(Why::Choice),
        Status::Failed if thread.last_error_class.as_deref() == Some("usage_limit") => {
            Some(Why::Limit)
        }
        Status::Failed => Some(Why::Error),
        _ => None,
    }
}

pub fn spot(app: &App, environment: &str, model: &ModelSelection) -> Spot {
    let account = server::provider(app, environment, &model.instance_id);
    Spot {
        instance: model.instance_id.to_string(),
        // An account that is gone teaches nothing about its provider.
        driver: account.map(|it| it.driver.clone()).unwrap_or_default(),
        model: model.model.to_string(),
    }
}

/// Looks at the threads that changed: a new turn on another model is a switch.
pub fn watch(app: &mut App, environment: &EnvironmentId) {
    if !server::is_loaded(app, environment) {
        return;
    }
    read_list(app, environment);
    let state = app.get::<State>();
    let mark = state.marks.get(environment).copied().unwrap_or_default();
    let mut newest = mark;
    let mut turns: Vec<(ThreadRef, Turn)> = Vec::new();
    for (of, thread) in app.get::<Store>().threads() {
        if of != environment || thread.revision <= mark {
            continue;
        }
        newest = newest.max(thread.revision);
        if let Some(turn) = Turn::of(thread) {
            turns.push((ThreadRef { environment: of.clone(), thread: thread.id.clone() }, turn));
        }
    }
    let mut learned = Vec::new();
    for (thread, mut turn) in turns {
        let state = app.get::<State>();
        let before = state.turns.get(&thread);
        if let Some(before) = before.filter(|it| it.run == turn.run) {
            // Picking a model for the next turn changes the thread at once, not this turn.
            if before.cut_off.is_some() || turn.cut_off.is_some() {
                turn.model = before.model.clone();
            }
        } else if let Some(before) = before.filter(|it| !is_same(&it.model, &turn.model)) {
            let shown = state.shown.borrow_mut().remove(&thread);
            let shown = shown.filter(|(run, _)| *run == before.run).map(|(_, model)| model);
            let passed = shown.filter(|shown| !is_same(shown, &turn.model));
            let why = before.cut_off.unwrap_or_default();
            let options = serde_json::from_value(turn.model.options.clone()).ok();
            learned.push(Switch {
                at: now_ms(),
                machine: environment.to_string(),
                from: spot(app, environment, &before.model),
                to: spot(app, environment, &turn.model),
                why,
                options,
                until: before.until.filter(|_| why == Why::Limit),
                passed: passed.map(|it| spot(app, environment, &it)),
            });
        }
        app.get_mut::<State>().turns.insert(thread, turn);
    }
    let state = app.get_mut::<State>();
    state.marks.insert(environment.clone(), newest);
    if !learned.is_empty() {
        learned.into_iter().for_each(|switch| state.memory.add(switch));
        save(app);
    }
}

pub fn is_same(one: &ModelSelection, other: &ModelSelection) -> bool {
    one.instance_id == other.instance_id && one.model == other.model
}

/// The thread list tells which accounts a thread went through, so the first suggestion is already
/// a good one. Read once for each machine.
fn read_list(app: &mut App, environment: &EnvironmentId) {
    if app.get::<State>().memory.read.contains(&**environment) {
        return;
    }
    let store = app.get::<Store>();
    let mut moved: Vec<&std::sync::Arc<Thread>> = store
        .threads()
        .filter(|(of, thread)| *of == environment && thread.provider_instance_history.len() > 1)
        .map(|(_, thread)| thread)
        .collect();
    // An empty list may only be on its way.
    if store.threads().all(|(of, _)| of != environment) {
        return;
    }
    moved.sort_by_key(|thread| std::cmp::Reverse(thread.latest_user_message_at.map(|at| at.0)));
    moved.truncate(MOST_AT_FIRST);
    let switches: Vec<Switch> = moved
        .into_iter()
        .filter_map(|thread| {
            let to = &thread.model_selection;
            let history = &thread.provider_instance_history;
            let from = history.iter().rev().find(|it| **it != to.instance_id)?;
            let from = ModelSelection { instance_id: from.clone(), ..ModelSelection::default() };
            Some(Switch {
                at: thread.latest_user_message_at.unwrap_or(thread.updated_at).0,
                machine: environment.to_string(),
                from: spot(app, environment, &from),
                to: spot(app, environment, to),
                options: serde_json::from_value(to.options.clone()).ok(),
                ..Switch::default()
            })
        })
        .collect();
    let memory = &mut app.get_mut::<State>().memory;
    memory.read.insert(environment.to_string());
    switches.into_iter().for_each(|switch| memory.add(switch));
    save(app);
}

/// Accounts of a machine that ran out and are not back: threads that stand at a limit now, and
/// those that went on elsewhere since.
pub fn out(app: &App, environment: &EnvironmentId) -> Vec<Out> {
    let state = app.get::<State>();
    let standing = state
        .turns
        .iter()
        .filter(|(thread, turn)| {
            thread.environment == *environment && turn.cut_off == Some(Why::Limit)
        })
        .filter_map(|(_, turn)| {
            let (instance, model) = (&turn.model.instance_id, &turn.model.model);
            Some(Out {
                instance: instance.to_string(),
                model: model.to_string(),
                until: turn.until?,
            })
        });
    let left = state
        .memory
        .switches
        .iter()
        .filter(|switch| switch.why == Why::Limit && switch.machine == **environment);
    let left = left.map(|switch| Out {
        instance: switch.from.instance.clone(),
        model: switch.from.model.clone(),
        until: switch.until.unwrap_or(switch.at + UNKNOWN_RESET),
    });
    standing.chain(left).collect()
}

/// What was last suggested for each thread's stop, to tell later whether it was taken.
pub type Shown = HashMap<ThreadRef, (Id, ModelSelection)>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_switches_are_kept_in_order() {
        let mut memory = Memory::default();
        for at in (0..MOST as i64 + 20).rev() {
            memory.add(Switch { at, ..Switch::default() });
        }
        assert_eq!(memory.switches.len(), MOST);
        assert!(memory.switches.is_sorted_by_key(|it| it.at));
        assert_eq!(memory.switches.last().unwrap().at, MOST as i64 + 19);
    }

    #[test]
    fn a_saved_switch_is_short_and_reads_back() {
        let switch = Switch { at: 5, why: Why::Limit, until: Some(9), ..Switch::default() };
        let saved = serde_json::to_value(&switch).unwrap();
        assert!(saved.get("passed").is_none() && saved.get("options").is_none());
        assert_eq!(serde_json::from_value::<Switch>(saved).unwrap(), switch);
    }
}

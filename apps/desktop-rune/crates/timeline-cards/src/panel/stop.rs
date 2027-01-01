//! Stopping an agent from the panel, whoever runs it.

use rune::{El, Tx};
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_store::{Id, Store};
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, Toast, icon, toast};

use super::for_thread;
use crate::overview::{self, Agent, Overview};
use crate::state;

/// What a stop goes to.
struct Target {
    stop: Stop,
    record: Option<Id>,
    child: Option<ThreadRef>,
}

fn target(app: &App, parent: &ThreadRef, agent: &Agent) -> Option<Target> {
    let stop = stop_target(agent)?;
    let record = agent.record.map(|record| record.id.clone());
    let child = agent
        .record
        .and_then(|record| crate::subagent::thread_of(app, parent, record))
        .or_else(|| {
            agent
                .thread_id
                .map(|id| ThreadRef { environment: parent.environment.clone(), thread: id.into() })
        });
    Some(Target { stop, record, child })
}

/// How many agents [`all`] would stop.
pub(super) fn count(overview: &Overview) -> usize {
    overview.everyone().filter(|agent| stop_target(agent).is_some()).count()
}

/// Stops every agent that can be reached, those who started others first, so that they do not start
/// new ones in place of those that stop.
pub(super) fn all(app: &mut App, tx: &mut Tx, parent: &ThreadRef) {
    let overview = for_thread(app.get::<Store>(), parent);
    let targets: Vec<_> = overview
        .everyone()
        .filter_map(|agent| Some((busy_key(&agent.key), target(app, parent, agent)?)))
        .collect();
    for (key, target) in targets {
        stop(app, tx, parent, &key, target.stop, target.record.as_deref(), target.child.as_ref());
    }
}

/// Shared by all buttons for one agent, so that none sends a second stop.
fn busy_key(agent: &str) -> String {
    format!("subagent-{agent}-stop")
}

/// The Stop button, for agents that can be reached. `key` tells its places apart.
pub(super) fn button(
    app: &App,
    parent: &ThreadRef,
    agent: &Agent,
    key: &str,
    title: &str,
) -> Option<El> {
    let target = target(app, parent, agent)?;
    let label = match target.stop {
        Stop::Workflow => t(app, "Stop entire workflow", &[]),
        _ => t(app, "Stop subagent {threadTitle}", &[("threadTitle", title.into())]),
    };
    let tip = match target.stop {
        Stop::Workflow => label.clone(),
        _ => t(app, "Stop subagent", &[]),
    };
    let busy_key = busy_key(&agent.key);
    let is_busy = state::is_busy(app, &busy_key);
    let parent = parent.clone();
    let square = icon(Icon::Square, 12.0).color(app.colors.error);
    let press = move |app: &mut App, tx: &mut Tx| {
        let (record, child) = (target.record.as_deref(), target.child.as_ref());
        stop(app, tx, &parent, &busy_key, target.stop, record, child);
    };
    Some(
        Button::icon(Icon::Square, label)
            .key(format!("{key}-stop"))
            .kind(ButtonKind::Ghost)
            .size(ButtonSize::Micro)
            .lead_el(square)
            .busy(is_busy)
            .tooltip(tip)
            .on_press(press)
            .build(app),
    )
}

#[derive(Clone, Copy)]
enum Stop {
    Workflow,
    Agent,
    /// An agent only its thread knows of.
    Thread,
}

fn stop_target(agent: &Agent) -> Option<Stop> {
    if let Some(record) = agent.record {
        let native = &*record.origin == "provider_native";
        if overview::plain_status(record.status).is_active() {
            if record.workflow.is_some() {
                return record.can_stop_workflow().then_some(Stop::Workflow);
            }
            if !native && record.child_thread_id.is_some() {
                return Some(Stop::Agent);
            }
            if record.can_stop_native() {
                return Some(Stop::Agent);
            }
        }
        if native {
            return None;
        }
    }
    (agent.active && agent.thread.is_some_and(|thread| !thread.is_provider_subagent()))
        .then_some(Stop::Thread)
}

fn stop(
    app: &mut App,
    tx: &mut Tx,
    parent: &ThreadRef,
    key: &str,
    target: Stop,
    record: Option<&str>,
    child: Option<&ThreadRef>,
) {
    if !state::begin(app, tx, key) {
        return;
    }
    let done = {
        let key = key.to_owned();
        move |app: &mut App, tx: &mut Tx, result: Result<(), t3_core::RpcError>| {
            state::end(app, tx, &key);
            if let Err(error) = result {
                let title = match target {
                    Stop::Workflow => t(app, "Could not stop workflow", &[]),
                    _ => t(app, "Could not stop subagent", &[]),
                };
                toast(app, tx, Toast::error(title).description(error.to_string()));
            }
        }
    };
    let known = record.and_then(|id| app.get::<Store>().detail(parent)?.subagent(id).cloned());
    match (target, known, child) {
        (Stop::Workflow, Some(known), _) => {
            t3_store::stop_workflow(app, tx, parent, &known.id, done);
        }
        (Stop::Agent, Some(known), _) => t3_store::stop_subagent(app, tx, parent, &known, done),
        (Stop::Thread, _, Some(child)) => t3_store::interrupt(app, tx, child, None, done),
        _ => state::end(app, tx, key),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use t3_store::Subagent;

    #[test]
    fn only_a_strong_task_reference_targets_an_individual_native_agent() {
        let mut agent: Subagent = serde_json::from_value(json!({
            "status": "running", "origin": "provider_native", "driver": "githubCopilot",
            "runId": "parent", "nativeTaskRef": { "nativeId": "task", "strength": "strong" }
        }))
        .unwrap();
        assert!(agent.can_stop_native());
        assert!(!agent.can_stop_workflow());
        agent.driver = "claudeAgent".into();
        assert!(agent.can_stop_native());
        agent.native_task_ref.as_mut().unwrap().strength = "weak".into();
        assert!(!agent.can_stop_native());
        assert!(agent.can_stop_workflow());
        agent.native_task_ref = None;
        assert!(!agent.can_stop_workflow());
    }
}

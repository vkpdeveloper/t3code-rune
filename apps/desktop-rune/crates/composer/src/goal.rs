//! A thread's goal and its standalone commands, independent of the draft.

use rune::Tx;
use t3_composer_layer::{Action, Item, Order};
use t3_core::{App, ThreadRef};
use t3_prefs::{server, t, t_in, tr};
use t3_store::{Goal, NewMessage, SendMode, Store};
use t3_ui::{Icon, Toast, toast};

use crate::send;

fn title(app: &App, goal: &Goal, working: bool) -> String {
    let title = match &*goal.status {
        "active" if working => "Pursuing goal",
        "paused" => "Goal paused",
        "blocked" => "Goal blocked",
        "usage_limited" => "Goal hit a usage limit",
        "budget_limited" => "Goal reached its token budget",
        "complete" => "Goal complete",
        _ => "Goal set",
    };
    t(app, title, &[])
}

/// What it has used, then what it is.
fn detail(app: &App, goal: &Goal) -> String {
    let words = tr(app);
    let mut parts = Vec::new();
    if let Some(used) = goal.tokens_used.filter(|n| *n > 0) {
        let used = words.context_tokens(used);
        parts.push(match goal.token_budget {
            Some(budget) => t!(
                app,
                "{used} / {budget} tokens",
                used = used,
                budget = words.context_tokens(budget)
            ),
            None => t!(app, "{used} tokens", used = used),
        });
    }
    if let Some(seconds) =
        goal.time_used_seconds.filter(|n| *n >= 60).and_then(|n| u32::try_from(n).ok())
    {
        parts.push(words.duration(i64::from(seconds) * 1000));
    }
    if let Some(count) = goal.checks.filter(|n| *n > 0) {
        parts.push(t!(
            app,
            "{count, plural, one {{count} check} other {{count} checks}}",
            count = count
        ));
    }
    parts.push(goal.objective.split_whitespace().collect::<Vec<_>>().join(" "));
    parts.join(" · ")
}

fn can_resume(driver: &str, status: &str, working: bool) -> bool {
    !working
        && !matches!(driver, "claudeAgent" | "antigravity")
        && !matches!(status, "active" | "complete")
}

/// Claude refuses it, and the others would read it as a new goal.
fn can_pause(driver: &str, status: &str) -> bool {
    driver == "codex" && status == "active"
}

pub(crate) fn item(app: &App, thread: &ThreadRef) -> Option<Item> {
    let store = app.get::<Store>();
    let it = store.thread(thread)?;
    let goal = it.goal.as_ref()?;
    let instance = &it.model_selection.instance_id;
    let driver = server::provider(app, &thread.environment, instance)
        .map_or(instance.as_ref(), |provider| provider.driver.as_str());
    let working = it.is_working();
    let item = Item::new("goal", Order::Runs, Icon::Target, title(app, goal, working))
        .short(t(app, "a goal", &[]))
        .detail(detail(app, goal));
    if driver == "antigravity" {
        return Some(item);
    }
    let blocked = send::blocked(app, thread).or_else(|| {
        let is_sending = store.sending(thread).next().is_some();
        is_sending.then(|| t(app, "Wait for the message to send.", &[]))
    });
    let action = |label, command, failure| {
        let thread = thread.clone();
        Action::new(label, move |app, tx| dispatch(app, tx, &thread, command, failure))
            .disabled_because(blocked.clone())
    };
    let clear = t_in(app, "verb, clears the goal", "Clear", &[]);
    let item = item.action(action(clear, "/goal clear", "Failed to clear goal.").no_number());
    Some(if can_resume(driver, &goal.status, working) {
        let resume = t_in(app, "verb, resumes the goal", "Resume", &[]);
        item.action(action(resume, "/goal resume", "Failed to resume goal.").main())
    } else if can_pause(driver, &goal.status) {
        // It stops the agent, so no stray key does it.
        let pause = t_in(app, "verb, pauses the goal", "Pause", &[]);
        item.action(action(pause, "/goal pause", "Failed to pause goal.").no_number())
    } else {
        item
    })
}

fn dispatch(app: &mut App, tx: &mut Tx, thread: &ThreadRef, command: &str, failure: &'static str) {
    let store = app.get::<Store>();
    let Some(it) = store.thread(thread) else { return };
    if it.goal.is_none()
        || (command == "/goal resume" && it.is_working())
        || store.sending(thread).next().is_some()
        || send::blocked(app, thread).is_some()
    {
        return;
    }
    let choice = t3_model_picker::prepare_send(app, tx, thread);
    let message = NewMessage {
        mode: SendMode::Start,
        model_selection: Some(choice.model.clone()),
        ..NewMessage::text(command)
    };
    let place = thread.clone();
    let moving = t3_machines::waiting_move(app, thread);
    t3_store::send_message(app, tx, thread, message, move |app, tx, result| match result {
        Ok(()) => {
            send::stays(app, &place, moving);
            t3_model_picker::sent(app, &place, &choice);
        }
        Err(error) => {
            let title = t(app, failure, &[]);
            toast(app, tx, Toast::error(title).description(error.to_string()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_goals_distinguish_work_from_idle_and_skip_empty_usage() {
        let app = App::default();
        let mut goal = Goal {
            status: "active".into(),
            time_used_seconds: Some(59),
            checks: Some(0),
            objective: "Ship\n it".into(),
            ..Goal::default()
        };
        assert_eq!(title(&app, &goal, false), "Goal set");
        assert_eq!(detail(&app, &goal), "Ship it");
        goal.tokens_used = Some(12_000);
        goal.token_budget = Some(20_000);
        goal.checks = Some(1);
        assert_eq!(title(&app, &goal, true), "Pursuing goal");
        assert_eq!(detail(&app, &goal), "12k / 20k tokens · 1 check · Ship it");
    }

    #[test]
    fn only_a_running_codex_goal_can_pause() {
        assert!(can_pause("codex", "active"));
        assert!(!can_pause("codex", "paused"));
        assert!(!can_pause("claudeAgent", "active"));
        assert!(!can_pause("opencode", "active"));
    }

    #[test]
    fn resume_waits_for_idle_and_a_resumable_goal() {
        assert!(can_resume("codex", "paused", false));
        assert!(can_resume("codex", "budget_limited", false));
        assert!(!can_resume("codex", "blocked", true));
        assert!(!can_resume("codex", "active", false));
        assert!(!can_resume("codex", "complete", false));
        assert!(!can_resume("claudeAgent", "paused", false));
        assert!(!can_resume("antigravity", "paused", false));
    }
}

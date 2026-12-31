//! A thread's goal and its standalone commands, independent of the draft.

use rune::{El, Tx, col, row, text};
use t3_core::{App, ThreadRef};
use t3_prefs::{server, t, t_in, tr};
use t3_store::{Goal, NewMessage, SendMode, Store};
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, Toast, font, icon, toast};

use crate::send;

fn summary(app: &App, goal: &Goal, working: bool) -> String {
    let title = match &*goal.status {
        "active" if working => "Pursuing goal",
        "paused" => "Goal paused",
        "blocked" => "Goal blocked",
        "usage_limited" => "Goal hit a usage limit",
        "budget_limited" => "Goal reached its token budget",
        "complete" => "Goal complete",
        _ => "Goal set",
    };
    let words = tr(app);
    let mut parts = vec![t(app, title, &[])];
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
    parts.join(" · ")
}

fn can_resume(driver: &str, status: &str, working: bool) -> bool {
    !working
        && !matches!(driver, "claudeAgent" | "antigravity")
        && !matches!(status, "active" | "complete")
}

pub(crate) fn banner(app: &App, thread: &ThreadRef) -> Option<El> {
    let store = app.get::<Store>();
    let it = store.thread(thread)?;
    let goal = it.goal.as_ref()?;
    let instance = &it.model_selection.instance_id;
    let driver = server::provider(app, &thread.environment, instance)
        .map_or(instance.as_ref(), |provider| provider.driver.as_str());
    let working = it.is_working();
    let c = &app.colors;
    let words = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .child(text(summary(app, goal, working)).font(font::SMALL).color(c.text).wrap())
        .child(
            text(goal.objective.split_whitespace().collect::<Vec<_>>().join(" "))
                .font(font::SMALL)
                .color(c.text_muted)
                .truncate(),
        )
        .help(goal.objective.clone());
    let mut line = row()
        .w_full()
        .pl(16.0)
        .pr(8.0)
        .py(6.0)
        .gap(6.0)
        .items_center()
        .child(icon(Icon::Target, 16.0).color(c.text_muted))
        .child(words);
    if driver != "antigravity" {
        let blocked = send::blocked(app, thread).or_else(|| {
            store
                .sending(thread)
                .next()
                .is_some()
                .then(|| t(app, "Wait for the message to send.", &[]))
        });
        let action = |key, label, command, failure| {
            let thread = thread.clone();
            let button = Button::new(label)
                .key(key)
                .kind(ButtonKind::GhostMuted)
                .size(ButtonSize::Xs)
                .on_press(move |app, tx| dispatch(app, tx, &thread, command, failure));
            match &blocked {
                Some(why) => button.disabled(true).tooltip(why).build(app),
                None => button.build(app),
            }
        };
        if can_resume(driver, &goal.status, working) {
            line = line.child(action(
                "goal-resume",
                t_in(app, "verb, resumes the goal", "Resume", &[]),
                "/goal resume",
                "Failed to resume goal.",
            ));
        }
        line = line.child(action(
            "goal-clear",
            t_in(app, "verb, clears the goal", "Clear", &[]),
            "/goal clear",
            "Failed to clear goal.",
        ));
    }
    Some(line)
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
    t3_store::send_message(app, tx, thread, message, move |app, tx, result| match result {
        Ok(()) => t3_model_picker::sent(app, &place, &choice),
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
            ..Goal::default()
        };
        assert_eq!(summary(&app, &goal, false), "Goal set");
        goal.tokens_used = Some(12_000);
        goal.token_budget = Some(20_000);
        goal.checks = Some(1);
        assert_eq!(summary(&app, &goal, true), "Pursuing goal · 12k / 20k tokens · 1 check");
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

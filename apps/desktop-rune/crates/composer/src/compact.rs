//! Summarize a large idle conversation once its prompt cache has expired.

use rune::{Cx, Tx};
use t3_core::{App, ThreadRef};
use t3_prefs::{now_ms, server};
use t3_store::{Done, ItemBody, NewMessage, RequestKind, SendMode, Status, Store, ThreadDetail};

use crate::{Composer, nearly};

pub const MIN_TOKENS: u64 = 200_000;
const FALLBACK_TTL_MS: i64 = 70 * 60_000;

pub fn manual(text: &str) -> bool {
    text.split_whitespace().next().is_some_and(|word| word.eq_ignore_ascii_case("/compact"))
}

fn candidate(detail: &ThreadDetail) -> Option<(u64, i64)> {
    let provider = detail.provider_thread()?;
    let usage = detail.context_usage()?;
    if usage.used_tokens < MIN_TOKENS || detail.is_queue_held() {
        return None;
    }
    let updated = usage.updated_at.or(provider.updated_at)?;
    // Usage from before a completed compaction describes history that is already gone.
    if detail.items().rev().any(|item| {
        matches!(item.body, ItemBody::Compaction(_))
            && item.status == Status::Completed
            && item.provider_thread_id.as_ref().is_none_or(|id| *id == provider.id)
            && item.completed_at.unwrap_or(item.updated_at) > updated
    }) {
        return None;
    }
    for request in &detail.requests {
        if &*request.status == "pending" {
            return None;
        }
        if request.kind == RequestKind::UserInput
            && &*request.status == "resolved"
            && let Some(answers) = request.answers.as_ref().and_then(|it| it.as_object())
            && answers.iter().any(|(question, answer)| {
                question.starts_with("This session is ")
                    && question.ends_with(" tokens. Compact it before continuing?")
                    && answer == "Don't ask again"
            })
        {
            return None;
        }
    }
    let ttl = usage.prompt_cache_ttl_ms.filter(|ms| *ms > 0).unwrap_or(FALLBACK_TTL_MS);
    Some((usage.used_tokens, updated.0.saturating_add(ttl)))
}

pub fn tokens(app: &App, thread: &ThreadRef, cx: Option<&mut Cx<App>>) -> Option<u64> {
    let store = app.get::<Store>();
    let row = store.thread(thread)?;
    if row.can_stop()
        || row.last_error_code.as_deref() == Some("t3_workspace_missing")
        || row.pending_runtime_request.is_some()
        || store.sending(thread).next().is_some()
        || crate::send::is_offline(app, thread)
    {
        return None;
    }
    let detail = store.detail(thread).filter(|it| it.is_loaded())?;
    let active = detail.provider_thread()?;
    if !detail.runs.iter().rev().any(|run| {
        run.status != Status::RolledBack
            && run.started_at.is_some()
            && detail.run_message(run).is_none_or(|message| {
                !message.text.trim().eq_ignore_ascii_case("/compact")
                    || !message.attachments.is_empty()
            })
    }) {
        return None;
    }
    let instance = &active.provider_instance_id;
    let provider = server::provider(app, &thread.environment, instance)?;
    if provider.driver != "claudeAgent"
        || !provider.slash_commands.iter().any(|cmd| cmd.name == "compact")
    {
        return None;
    }
    let settings = server::settings(app, &thread.environment);
    let mode = settings
        .provider_instances
        .get(&**instance)
        .and_then(|it| it.config.as_ref())
        .and_then(|it| it["idleCompaction"].as_str());
    let enabled = match mode {
        Some("off") => false,
        Some("onReturn" | "beforeCacheExpires") => true,
        _ => settings.idle_compaction != server::IdleCompaction::Off,
    };
    if !enabled {
        return None;
    }
    let (tokens, deadline) = candidate(detail)?;
    if deadline > now_ms() {
        if let Some(cx) = cx {
            cx.wake_at_unix(deadline);
        }
        return None;
    }
    let choice = t3_model_picker::choice(app, thread);
    (choice.model.instance_id == *instance && choice.several.is_empty() && choice.blocked.is_none())
        .then_some(tokens)
}

/// [`tokens`], unless the person wanted to keep this history and it has not grown much since.
/// Sending compacts first exactly when this says so, and the row on the message box tells it.
pub fn offered(app: &App, thread: &ThreadRef, cx: Option<&mut Cx<App>>) -> Option<u64> {
    let tokens = tokens(app, thread, cx)?;
    nearly::is_news(app, &nearly::idle(app, thread, tokens)).then_some(tokens)
}

/// Queue only after the server accepts the command. The same failure callback
/// restores the original draft and its attachments if either dispatch fails.
pub fn send(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    mut message: NewMessage,
    compact: bool,
    done: impl Done,
) {
    if !compact {
        t3_store::send_message(app, tx, thread, message, done);
        return;
    }
    let command = NewMessage {
        mode: SendMode::Start,
        model_selection: message.model_selection.clone(),
        compact_on_return: true,
        ..NewMessage::text("/compact")
    };
    message.mode = SendMode::Queue;
    app.get_mut::<Composer>().compacting.insert(thread.clone());
    let to = thread.clone();
    t3_store::send_message(app, tx, thread, command, move |app, tx, result| {
        app.get_mut::<Composer>().compacting.remove(&to);
        match result {
            Ok(()) => {
                t3_store::send_message(app, tx, &to, message, done);
            }
            Err(error) => done(app, tx, Err(error)),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use t3_store::{ContextUsage, ProviderThread, RuntimeRequest, Timestamp};

    #[test]
    fn only_large_contexts_with_a_known_age_can_expire() {
        let mut detail = ThreadDetail::default();
        detail.thread.active_provider_thread_id = Some("p".into());
        detail.provider_threads.push(ProviderThread {
            id: "p".into(),
            context_usage: Some(ContextUsage { used_tokens: MIN_TOKENS, ..Default::default() }),
            ..Default::default()
        });
        assert_eq!(candidate(&detail), None);
        detail.provider_threads[0].updated_at = Some(Timestamp(10));
        assert_eq!(candidate(&detail), Some((MIN_TOKENS, 10 + FALLBACK_TTL_MS)));
        let usage = detail.provider_threads[0].context_usage.as_mut().unwrap();
        usage.updated_at = Some(Timestamp(20));
        usage.prompt_cache_ttl_ms = Some(300_000);
        assert_eq!(candidate(&detail), Some((MIN_TOKENS, 300_020)));
        detail.requests.push(RuntimeRequest { status: "pending".into(), ..Default::default() });
        assert_eq!(candidate(&detail), None);
        detail.requests.clear();
        detail.provider_threads[0].context_usage.as_mut().unwrap().used_tokens -= 1;
        assert_eq!(candidate(&detail), None);
    }

    #[test]
    fn discarded_turns_do_not_trigger_compaction() {
        use t3_store::{Attempt, ProviderTurn, Run};

        let mut detail = ThreadDetail::default();
        detail.thread.active_provider_thread_id = Some("p".into());
        detail.provider_threads.push(ProviderThread { id: "p".into(), ..Default::default() });
        detail.runs.push(Run { id: "r".into(), status: Status::Completed, ..Default::default() });
        detail.attempts.push(Attempt { id: "a".into(), run_id: "r".into(), ..Default::default() });
        detail.provider_turns.push(ProviderTurn {
            provider_thread_id: "p".into(),
            run_attempt_id: Some("a".into()),
            token_usage: Some(ContextUsage {
                used_tokens: MIN_TOKENS,
                updated_at: Some(Timestamp(10)),
                ..Default::default()
            }),
            ..Default::default()
        });
        // A higher ordinal can still carry an older usage report.
        detail.provider_turns.push(ProviderTurn {
            provider_thread_id: "p".into(),
            ordinal: 2,
            token_usage: Some(ContextUsage {
                used_tokens: 100,
                updated_at: Some(Timestamp(5)),
                ..Default::default()
            }),
            ..Default::default()
        });
        assert!(candidate(&detail).is_some());
        detail.runs[0].status = Status::RolledBack;
        assert_eq!(candidate(&detail), None);
    }

    #[test]
    fn never_prefix_an_explicit_compaction() {
        assert!(manual("  /COMPACT\nkeep the migration plan"));
        assert!(!manual("/compactness"));
    }
}

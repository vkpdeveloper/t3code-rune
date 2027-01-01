//! Quiet words before something stops the next message: the account is nearly used up, the
//! conversation is nearly too long, or sending compacts it first. Each comes once, when the person
//! starts to type, and again only when it got clearly worse.

use rune::{Cx, Tx};
use t3_composer_layer::{Action, Item, Order};
use t3_core::{App, ThreadRef};
use t3_prefs::{now_ms, server, t, tr};
use t3_store::{Id, ItemBody, MessageSending, NewMessage, Status, Store, ThreadDetail};
use t3_ui::{Icon, Toast, Tone, toast};

use crate::{Composer, compact, limits};

/// One thing a message may run into.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Signal {
    /// The account or the conversation it is about.
    about: String,
    /// 0 is fine. Each step up is clearly worse than the one before.
    level: u8,
    /// When an allowance starts again.
    resets_at: Option<i64>,
}

/// The signals that were read, by what they are about.
pub(crate) type Read = std::collections::HashMap<String, Signal>;

/// Whether a signal says something the person has not read: it is the first, it got a step worse,
/// or the allowance started again since. Providers move the time of a reset by a few seconds.
fn is_new(now: &Signal, read: Option<&Signal>) -> bool {
    const SAME_RESET: i64 = 60 * 60_000;
    let renewed = |read: &Signal| match (now.resets_at, read.resets_at) {
        (Some(now), Some(then)) => now - then > SAME_RESET,
        _ => false,
    };
    now.level > 0 && read.is_none_or(|read| now.level > read.level || renewed(read))
}

pub(crate) fn is_news(app: &App, signal: &Signal) -> bool {
    is_new(signal, app.get::<Composer>().read.get(&signal.about))
}

fn account_level(left: i64) -> u8 {
    match left {
        ..=0 => 3,
        1..=3 => 2,
        4..=10 => 1,
        _ => 0,
    }
}

/// Of what fits before the agent shortens the conversation, or before it is full.
fn context_level(used: u64, fits: u64) -> u8 {
    match used.saturating_mul(100) / fits.max(1) {
        ..90 => 0,
        90..97 => 1,
        _ => 2,
    }
}

fn idle_level(tokens: u64) -> u8 {
    match tokens / compact::MIN_TOKENS {
        0 => 0,
        1 => 1,
        2..4 => 2,
        _ => 3,
    }
}

/// A conversation is another one once it was compacted.
fn conversation(app: &App, thread: &ThreadRef, what: &str) -> String {
    let compacted = app.get::<Store>().detail(thread).and_then(last_compaction);
    let compacted = compacted.map(|id| &**id).unwrap_or_default();
    format!("{what}:{}:{}:{compacted}", thread.environment, thread.thread)
}

fn last_compaction(detail: &ThreadDetail) -> Option<&Id> {
    let done = |item: &&std::sync::Arc<t3_store::Item>| {
        matches!(item.body, ItemBody::Compaction(_)) && item.status == Status::Completed
    };
    detail.items().rev().find(done).map(|item| &item.id)
}

pub(crate) fn idle(app: &App, thread: &ThreadRef, tokens: u64) -> Signal {
    let about = conversation(app, thread, "idle");
    Signal { about, level: idle_level(tokens), resets_at: None }
}

fn read(app: &mut App, tx: &mut Tx, signal: Signal) {
    app.get_mut::<Composer>().read.insert(signal.about.clone(), signal);
    tx.animated();
}

pub(crate) fn register(app: &mut App) {
    // Sending with the row in view is an answer to it.
    app.on::<MessageSending>(|app, tx, MessageSending(thread)| {
        if let Some(signal) = app.get_mut::<Composer>().told.get_mut().remove(thread) {
            read(app, tx, signal);
        }
    });
}

/// At most one row, and none in an empty message box. What changes this message comes first.
pub fn nearly(app: &App, cx: &mut Cx<App>, thread: &ThreadRef) -> Option<Item> {
    let composer = app.get::<Composer>();
    composer.told.borrow_mut().remove(thread);
    let draft = composer.drafts.get(thread);
    let writes = !crate::is_empty(app, thread) || t3_attachments::count(app, thread) > 0;
    if !writes || draft.is_some_and(|it| it.fresh || compact::manual(&it.edit.text)) {
        return None;
    }
    if let Some(row) = idle_row(app, cx, thread) {
        return Some(row);
    }
    let (signal, row) = account_row(app, thread).or_else(|| context_row(app, thread))?;
    composer.told.borrow_mut().insert(thread.clone(), signal.clone());
    Some(row.close(move |app, tx| read(app, tx, signal.clone())))
}

/// It says what sending does, so it stays until the person keeps the history or sends.
fn idle_row(app: &App, cx: &mut Cx<App>, thread: &ThreadRef) -> Option<Item> {
    let tokens = compact::offered(app, thread, Some(cx))?;
    let signal = idle(app, thread, tokens);
    let title = t(app, "Sending compacts this conversation first", &[]);
    let size = tr(app).context_tokens(tokens);
    let detail = t(app, "{tokens} tokens, idle for a while", &[("tokens", size.into())]);
    let keep = Action::new(t(app, "Keep full history", &[]), move |app, tx| {
        read(app, tx, signal.clone());
    });
    // Number keys are for an empty message box, and none of these rows shows over one.
    Some(note("nearly-idle", Icon::Minimize2, title).detail(detail).action(keep.no_number()))
}

fn account_row(app: &App, thread: &ThreadRef) -> Option<(Signal, Item)> {
    let model = t3_model_picker::choice(app, thread).model;
    let agent = server::provider(app, &thread.environment, &model.instance_id)?;
    let now = now_ms();
    let left = limits::least_left(agent, &model.model, now)?;
    let signal = Signal {
        about: format!("account:{}:{}:{}", thread.environment, model.instance_id, left.window),
        level: account_level(left.percent),
        resets_at: left.resets_at,
    };
    if !is_news(app, &signal) {
        return None;
    }
    let agent = t3_timeline_cards::agent_name(app, &thread.environment, &model.instance_id);
    let time = left.resets_at.map(|at| tr(app).upcoming(at, now));
    let used_up = left.percent <= 0;
    let title = match (used_up, &time) {
        (true, Some(time)) => {
            let args = [("agent", agent.into()), ("time", time.as_str().into())];
            t(app, "{agent} is used up until {time}", &args)
        }
        (true, None) => t(app, "{agent} is used up", &[("agent", agent.into())]),
        (false, _) => {
            let args = [("agent", agent.into()), ("percent", left.percent.into())];
            t(app, "{agent} has {percent}% left", &args)
        }
    };
    let row = note("nearly-account", Icon::Gauge, title).tone(tone(signal.level));
    let row = match time.filter(|_| !used_up) {
        Some(time) => row.detail(t(app, "Resets {time}", &[("time", time.into())])),
        None => row,
    };
    Some((signal, row))
}

fn context_row(app: &App, thread: &ThreadRef) -> Option<(Signal, Item)> {
    let usage = app.get::<Store>().detail(thread)?.context_usage()?;
    let (used, max) = (usage.used_tokens, usage.max_tokens.filter(|max| *max > 0)?);
    let compacts = usage.auto_compact_threshold.filter(|at| *at > 0 && *at <= max);
    let signal = Signal {
        about: conversation(app, thread, "context"),
        level: context_level(used, compacts.unwrap_or(max)),
        resets_at: None,
    };
    if !is_news(app, &signal) {
        return None;
    }
    let percent = |tokens: u64| (tokens.saturating_mul(100) / max).min(100) as i64;
    let args = [("percent", percent(used).into())];
    let title = t(app, "This conversation is {percent}% full", &args);
    let row = note("nearly-context", Icon::Minimize2, title).tone(tone(signal.level));
    let row = match compacts {
        Some(at) => {
            let args = [("percent", percent(at).into())];
            row.detail(t(app, "Compacted at {percent}%, even in the middle of work", &args))
        }
        None => row,
    };
    let row = if can_compact(app, thread) {
        let of = thread.clone();
        let label = t(app, "Compact now", &[]);
        row.action(Action::new(label, move |app, tx| compact_now(app, tx, &of)).no_number())
    } else {
        row
    };
    Some((signal, row))
}

fn note(key: &str, icon: Icon, title: String) -> Item {
    Item::new(key, Order::Notes, icon, title)
}

fn tone(level: u8) -> Tone {
    if level > 1 { Tone::Warning } else { Tone::Neutral }
}

fn can_compact(app: &App, thread: &ThreadRef) -> bool {
    let store = app.get::<Store>();
    let Some(shell) = store.thread(thread) else { return false };
    let agent = server::provider(app, &thread.environment, &shell.provider_instance_id);
    !shell.can_stop()
        && store.sending(thread).next().is_none()
        && agent.is_some_and(|it| it.slash_commands.iter().any(|it| it.name == "compact"))
}

/// What is typed stays in the box. Sent meanwhile, it waits for the shorter conversation.
fn compact_now(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    if !can_compact(app, thread) {
        return;
    }
    t3_store::send_message(app, tx, thread, NewMessage::text("/compact"), |app, tx, result| {
        if let Err(error) = result {
            let title = t(app, "Could not compact", &[]);
            toast(app, tx, Toast::error(title).description(error.to_string()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(level: u8, resets_at: Option<i64>) -> Signal {
        Signal { about: "it".into(), level, resets_at }
    }

    #[test]
    fn a_signal_speaks_once_and_again_only_when_it_is_a_step_worse() {
        assert!(!is_new(&signal(0, None), None));
        assert!(is_new(&signal(1, None), None));
        let read = signal(1, None);
        assert!(!is_new(&signal(1, None), Some(&read)));
        assert!(is_new(&signal(2, None), Some(&read)));
        assert!(!is_new(&signal(1, None), Some(&signal(2, None))), "better is not news");
    }

    #[test]
    fn a_reset_makes_it_news_again_but_a_time_that_wobbles_does_not() {
        const HOUR: i64 = 60 * 60_000;
        let read = signal(2, Some(10 * HOUR));
        assert!(!is_new(&signal(2, Some(10 * HOUR + 4_000)), Some(&read)));
        assert!(!is_new(&signal(1, Some(10 * HOUR - 4_000)), Some(&read)));
        assert!(is_new(&signal(1, Some(15 * HOUR)), Some(&read)));
        assert!(!is_new(&signal(0, Some(15 * HOUR)), Some(&read)));
    }

    #[test]
    fn levels_start_late_and_have_few_steps() {
        assert_eq!([100, 11, 10, 4, 3, 1, 0].map(account_level), [0, 0, 1, 1, 2, 2, 3]);
        assert_eq!(
            [0, 89, 90, 96, 97, 200].map(|used| context_level(used, 100)),
            [0, 0, 1, 1, 2, 2]
        );
        let tokens = [199_999, 200_000, 399_999, 400_000, 800_000];
        assert_eq!(tokens.map(idle_level), [0, 1, 1, 2, 3]);
    }

    #[test]
    fn the_end_is_where_the_agent_compacts_when_it_says_so() {
        assert_eq!(context_level(150, 200), 0);
        assert_eq!(context_level(150, 160), 1);
        assert_eq!(context_level(1, 0), 2);
    }
}

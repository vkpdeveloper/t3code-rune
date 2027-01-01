//! A snoozed, settled or archived thread, and one that just woke.

use rune::{Cx, Tx};
use t3_composer_layer::{Action, Item, Order};
use t3_core::{App, ChatPane, ThreadRef};
use t3_prefs::{t, t_in, tr};
use t3_store::{Store, Timestamp};
use t3_ui::{Icon, Tone};

use crate::{clock, problem};

const ROW: &str = "thread-status";

#[derive(Clone, Copy, PartialEq)]
enum State {
    Archived,
    Snoozed(Timestamp),
    Settled(Option<Timestamp>),
    Woke(Timestamp),
}

fn state(app: &App, key: &ThreadRef) -> Option<State> {
    let store = app.get::<Store>();
    // The list drops an archived thread, and the open conversation still knows it.
    let listed = store.thread(key).map(|it| &**it);
    if listed.or(store.detail(key).map(|detail| &detail.thread))?.is_archived() {
        return Some(State::Archived);
    }
    let facts = t3_sidebar_row::facts(app, key)?;
    let thread = facts.thread;
    if facts.snoozed {
        // The recovery banner already has its own Wake now.
        if problem::snoozed_for_limit(thread) {
            return None;
        }
        return Some(State::Snoozed(thread.snoozed_until?));
    }
    if thread.is_settled() {
        return Some(State::Settled(thread.settled_at));
    }
    facts.woke.then_some(State::Woke(thread.snoozed_until?))
}

/// Whether the next message ends a snooze.
pub fn is_snoozed(app: &App, key: &ThreadRef) -> bool {
    t3_sidebar_row::facts(app, key).is_some_and(|facts| facts.snoozed)
}

fn blocked(app: &App, key: &ThreadRef) -> Option<&'static str> {
    let store = app.get::<Store>();
    if !app.environments.contains_key(&key.environment) {
        Some("Reconnect to this machine first.")
    } else if store.shell(&key.environment).is_none_or(|shell| shell.is_stale())
        || store.has_preview(key)
    {
        Some("Wait for this thread to sync.")
    } else {
        match t3_settings_connections::permission(app, &key.environment, "orchestration:operate") {
            Some(true) => None,
            Some(false) => Some("You need permission to manage threads."),
            None => Some("Waiting for permissions."),
        }
    }
}

/// The state of the thread and the way out of it, on the message box. No number keys: none of this
/// asks for an answer, and a message may start with a number.
pub(crate) fn rows(app: &App, _: &mut Cx<App>, key: &ThreadRef) -> Vec<Item> {
    row(app, key).into_iter().collect()
}

fn row(app: &App, key: &ThreadRef) -> Option<Item> {
    let current = state(app, key)?;
    let now = Timestamp::now();
    let minute = now.0 + 60_000 - now.0.rem_euclid(60_000);
    let why = blocked(app, key).map(|why| t(app, why, &[]));
    let action = |label: &str, act: fn(&mut App, &mut Tx, &ThreadRef)| {
        let press = guarded(app, key, current, act);
        Action::new(t(app, label, &[]), press).no_number().disabled_because(why.clone())
    };
    Some(match current {
        State::Snoozed(until) => {
            let title = if Timestamp::parse(t3_sidebar_row::INDEFINITE) == Some(until) {
                t_in(app, "thread status", "Snoozed", &[])
            } else {
                // The day it names changes at midnight, and the row goes when the thread wakes.
                clock::redraw_at(app, minute.min(until.0));
                let time = tr(app).upcoming(until.0, now.0);
                t(app, "Snoozed until {time}", &[("time", time.into())])
            };
            Item::new(ROW, Order::Stops, Icon::AlarmClock, title)
                .short(t_in(app, "thread status", "Snoozed", &[]))
                .action(action("Change", pick_time))
                .action(action("Wake now", |app, tx, key| {
                    t3_sidebar_row::wake(app, tx, std::slice::from_ref(key));
                }))
        }
        State::Woke(_) => {
            let title = t(app, "Woke from snooze", &[]);
            let row = Item::new(ROW, Order::Notes, Icon::AlarmClock, title)
                .tone(Tone::Info)
                .action(action("Snooze again", pick_time));
            if why.is_some() {
                row
            } else {
                row.close(guarded(app, key, current, t3_sidebar_row::dismiss_woke))
            }
        }
        State::Settled(at) => {
            let title = if let Some(at) = at {
                clock::redraw_at(app, minute);
                let ago = tr(app).ago(at.0, now.0);
                t(app, "Settled {time}", &[("time", ago.into())])
            } else {
                t_in(app, "thread status", "Settled", &[])
            };
            Item::new(ROW, Order::Notes, Icon::CheckCircle2, title)
                .action(action("Un-settle", |app, tx, key| {
                    t3_sidebar_row::unsettle(app, tx, std::slice::from_ref(key))
                }))
        }
        State::Archived => Item::new(ROW, Order::Stops, Icon::Archive, t(app, "Archived", &[]))
            .detail(t(app, "Bring it back to send a message", &[]))
            .action(action("Bring back", t3_sidebar_row::unarchive).main()),
    })
}

/// Today's menu of times, under the button that asks for it: the first one of the row.
fn pick_time(app: &mut App, tx: &mut Tx, key: &ThreadRef) {
    t3_sidebar_row::open_snooze_menu(app, tx, key, format!("layer-{ROW}-0"));
}

/// Acts only while the thread is as the row showed it: a new snooze can replace the one under the
/// pointer.
fn guarded(
    app: &App,
    key: &ThreadRef,
    shown: State,
    act: fn(&mut App, &mut Tx, &ThreadRef),
) -> impl Fn(&mut App, &mut Tx) + 'static {
    let (pane, key) = (ChatPane::of(app, key), key.clone());
    move |app, tx| {
        if pane.thread(app) == Some(&key)
            && state(app, &key) == Some(shown)
            && blocked(app, &key).is_none()
        {
            act(app, tx, &key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use t3_store::fixtures;

    #[test]
    fn server_updates_replace_the_status_while_the_thread_stays_open() {
        let mut app = App::default();
        t3_store::register(&mut app);
        let key = fixtures::fill(&mut app).long;
        let mut tx = rune::Tx::default();
        let now = Timestamp::now();
        fixtures::patch(
            &mut app,
            &mut tx,
            "long",
            json!({
                "snoozedAt": now, "snoozedUntil": now.plus(60_000)
            }),
        );
        assert!(matches!(state(&app, &key), Some(State::Snoozed(_))));
        assert!(blocked(&app, &key).is_some());
        fixtures::patch(
            &mut app,
            &mut tx,
            "long",
            json!({
                "snoozedUntil": null, "settledOverride": "settled", "settledAt": now
            }),
        );
        assert!(matches!(state(&app, &key), Some(State::Settled(_))));
        fixtures::patch(&mut app, &mut tx, "long", json!({"settledOverride": "active"}));
        assert!(state(&app, &key).is_none());
        fixtures::patch(&mut app, &mut tx, "long", json!({ "archivedAt": now }));
        assert!(matches!(state(&app, &key), Some(State::Archived)));
    }
}

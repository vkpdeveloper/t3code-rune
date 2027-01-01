//! What keeps the next message of a thread from working, or soon will, as rows on its message box.

use rune::Cx;
use t3_composer_layer::Item;
use t3_core::{App, ThreadRef};
use t3_timeline_cards::{TakeOver, Ways};

use crate::agent_notice;

const WAYS: Ways = Ways {
    go_on: t3_composer::resume,
    try_again: t3_composer::try_again,
    stop: t3_composer::stop,
    take_over: |app, thread| {
        let it = t3_handoff::suggestion(app, thread)?;
        Some(TakeOver {
            label: it.label.clone(),
            notes: it.notes(app),
            changes_at: it.changes_at(),
            is_going: it.is_going,
            go: t3_handoff::go,
            cancel: t3_handoff::cancel,
        })
    },
};

/// The agent comes first: until it is signed in or set up, nothing under it can help. What is only
/// nearly a problem waits until nothing else is wrong.
pub fn rows(app: &App, cx: &mut Cx<App>, thread: &ThreadRef) -> Vec<Item> {
    let agent = agent_notice::notice(app, thread);
    if agent.is_some() && agent_notice::blocks(app, thread) {
        return agent.into_iter().collect();
    }
    let buttons = match t3_composer::width(cx, thread) {
        Some(..520.0) => 1,
        Some(..720.0) => 2,
        _ => 3,
    };
    let trouble = t3_timeline_cards::trouble(app, thread, &WAYS, buttons);
    let rows = [trouble, t3_composer::fallback(app, thread)];
    let rows: Vec<Item> = agent.into_iter().chain(rows.into_iter().flatten()).collect();
    if rows.is_empty() { t3_composer::nearly(app, cx, thread).into_iter().collect() } else { rows }
}

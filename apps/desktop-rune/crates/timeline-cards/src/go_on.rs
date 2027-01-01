//! The buttons under a turn that was cut off: on with another agent, and what else can be done.

use rune::{El, col, row, text};
use t3_core::{App, ThreadRef};
use t3_store::{Id, Store};
use t3_ui::font;

use crate::clock;

/// None when the thread did not stop at `run`, or nothing can be done.
pub(crate) fn buttons(
    app: &App,
    thread: &ThreadRef,
    run: Option<&Id>,
    others: Vec<El>,
) -> Option<El> {
    let latest = app.get::<Store>().thread(thread).and_then(|row| row.latest_run_id.as_ref());
    let on = run.filter(|run| Some(*run) == latest);
    let on = on.and_then(|run| t3_handoff::suggestion(app, thread).filter(|it| it.run == *run));
    if on.is_none() && others.is_empty() {
        return None;
    }
    if let Some(at) = on.as_ref().and_then(|it| it.changes_at()) {
        clock::redraw_at(app, at);
    }
    let note = |words| text(words).font(font::SMALL).color(app.colors.text_muted).wrap();
    let notes: Vec<El> = on.iter().flat_map(|it| it.notes(app)).map(note).collect();
    let notes = (!notes.is_empty()).then(|| col().key("notes").w_full().children(notes));
    let first = on.iter().flat_map(|it| t3_handoff::buttons(app, thread, it));
    let buttons = row().key("buttons").gap(6.0).flex_wrap().children(first).children(others);
    Some(col().w_full().gap(6.0).children(notes).child(buttons))
}

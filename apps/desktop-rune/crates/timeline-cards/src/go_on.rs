//! The buttons under a turn that was stopped: on with another agent.

use rune::{El, col, row, text};
use t3_core::{App, ThreadRef};
use t3_store::{Id, Store};
use t3_ui::font;

use crate::clock;

/// None when the thread did not stop at `run`, or nothing else can take it.
pub(crate) fn buttons(app: &App, thread: &ThreadRef, run: Option<&Id>) -> Option<El> {
    let latest = app.get::<Store>().thread(thread).and_then(|row| row.latest_run_id.as_ref());
    let run = run.filter(|run| Some(*run) == latest)?;
    let on = t3_handoff::suggestion(app, thread).filter(|it| it.run == *run)?;
    if let Some(at) = on.changes_at() {
        clock::redraw_at(app, at);
    }
    let note = |words| text(words).font(font::SMALL).color(app.colors.text_muted).wrap();
    let notes: Vec<El> = on.notes(app).into_iter().map(note).collect();
    let notes = (!notes.is_empty()).then(|| col().key("notes").w_full().children(notes));
    let buttons = t3_handoff::buttons(app, thread, &on);
    let buttons = row().key("buttons").gap(6.0).flex_wrap().children(buttons);
    Some(col().w_full().gap(6.0).children(notes).child(buttons))
}

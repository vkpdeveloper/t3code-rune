use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rune::{Cx, TextEdit, Tx};
use t3_core::{App, ThreadRef};
use t3_prefs::client;
use t3_store::{Store, Timestamp, close_thread, open_thread};

use crate::group::GroupHeading;
use crate::group_dialog::GroupDialog;
use crate::layout::{Layout, Stored};
use crate::snooze::CustomSnooze;

/// What the rows remember between frames. Rows never draw popups themselves: they say here what
/// is open, and the crate's overlay draws it. So a row can live in a lazy list or a memo.
#[derive(Default)]
pub struct Rows {
    pub renaming: Option<Renaming>,
    /// The threads the open menu acts on. They stay after it closes, for its way out.
    pub menu: Vec<ThreadRef>,
    pub group_menu: Option<GroupHeading>,
    pub hovering: Option<ThreadRef>,
    /// Its conversation is followed before anything shows it.
    preloading: Option<ThreadRef>,
    pub card: Option<ThreadRef>,
    pub custom_snooze: Option<CustomSnooze>,
    pub group_dialog: Option<GroupDialog>,
    pub layout: RefCell<Option<(Stored, Rc<Layout>)>>,
    /// When the next label on screen changes.
    pub wake: Cell<Option<i64>>,
    /// When the person last answered a thread from its row.
    pub answered: Option<Instant>,
    /// When the pointer came over the row it is on, or the row came under it.
    pub entered: Option<Instant>,
}

impl Rows {
    /// An answered row leaves, and the next one that waits moves under the resting pointer. That one
    /// takes no answer before it can be read, or a double click would answer both.
    pub fn takes_answer(&self, now: Instant) -> bool {
        const SOON: Duration = Duration::from_secs(5);
        const READ: Duration = Duration::from_millis(600);
        let within = |since: Option<Instant>, time| {
            since.is_some_and(|at| now.saturating_duration_since(at) < time)
        };
        !within(self.answered, READ) && !(within(self.answered, SOON) && within(self.entered, READ))
    }
}

pub struct Renaming {
    pub thread: ThreadRef,
    pub edit: TextEdit,
}

pub const THREAD_MENU: &str = "sidebar-thread-menu";
pub const SNOOZE_MENU: &str = "sidebar-snooze-menu";
pub const GROUP_MENU: &str = "sidebar-group-menu";

pub fn rows(app: &App) -> &Rows {
    app.get::<Rows>()
}

pub fn is_renaming(app: &App, thread: &ThreadRef) -> bool {
    rows(app).renaming.as_ref().is_some_and(|renaming| renaming.thread == *thread)
}

/// The person's row layout, worked out again only when the setting changes.
pub fn layout(app: &App) -> Rc<Layout> {
    let stored = &client::settings(app).sidebar_row_layout;
    let mut cached = rows(app).layout.borrow_mut();
    match &*cached {
        Some((from, layout)) if from == stored => layout.clone(),
        _ => {
            let layout = Rc::new(Layout::resolve(stored));
            *cached = Some((stored.clone(), layout.clone()));
            layout
        }
    }
}

/// Asks for a new frame at `at`. Rows in a lazy list are built after the overlay has looked, so the
/// first to ask for a sooner time also asks for the frame that arms it.
pub fn wake_at(app: &App, at: i64) {
    let wake = &rows(app).wake;
    if wake.get().is_none_or(|known| at < known) {
        wake.set(Some(at));
        if let Some(handle) = &app.handle {
            handle.update(|_: &mut App, _: &mut Tx| {});
        }
    }
}

pub fn arm(app: &App, cx: &mut Cx<App>) {
    let wake = &rows(app).wake;
    match wake.get() {
        Some(at) if at <= Timestamp::now().0 => wake.set(None),
        Some(at) => cx.wake_at_unix(at),
        None => {}
    }
}

pub fn card_key(thread: &ThreadRef) -> String {
    format!("{}-card", crate::row_key(thread))
}

/// Follows the conversation under a resting pointer, so that a press shows it at once. Only one is
/// followed at a time, and not for long after the pointer left: the page that opens follows it too.
fn preload(app: &App, thread: &ThreadRef, over: bool) {
    let thread = thread.clone();
    let delay = Duration::from_millis(if over { 150 } else { 1000 });
    t3_ui::after(app, delay, move |app, _| {
        let rows = rows(app);
        let (still, held) =
            (rows.hovering.as_ref() == Some(&thread), rows.preloading.as_ref() == Some(&thread));
        if over && still && !held && !app.get::<Store>().is_in_memory(&thread) {
            open_thread(app, &thread);
            if let Some(before) = app.get_mut::<Rows>().preloading.replace(thread) {
                close_thread(app, &before);
            }
        } else if !over && !still && held {
            app.get_mut::<Rows>().preloading = None;
            close_thread(app, &thread);
        }
    });
}

/// Opens the details after a rest, and closes them late enough for the pointer to cross over.
pub fn hover(app: &mut App, tx: &mut Tx, thread: &ThreadRef, over: bool) {
    preload(app, thread, over);
    let rows = app.get_mut::<Rows>();
    if rows.renaming.is_some() {
        return;
    }
    if over {
        if rows.hovering.as_ref() != Some(thread) {
            rows.entered = Some(Instant::now());
        }
        rows.hovering = Some(thread.clone());
        // With one card already open, the next opens at once.
        if rows.card.is_some() {
            rows.card = Some(thread.clone());
            tx.animated();
            return;
        }
    } else if rows.hovering.as_ref() == Some(thread) {
        rows.hovering = None;
    }
    let thread = thread.clone();
    let delay = Duration::from_millis(if over { 400 } else { 150 });
    t3_ui::after(app, delay, move |app, tx| {
        let rows = app.get_mut::<Rows>();
        let still = rows.hovering.as_ref() == Some(&thread);
        if over && still {
            rows.card = Some(thread);
        } else if !over && !still && rows.card.as_ref() == Some(&thread) {
            rows.card = None;
        }
        tx.animated();
    });
}

pub fn close_card(app: &mut App) {
    let rows = app.get_mut::<Rows>();
    (rows.hovering, rows.card) = (None, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_that_just_moved_under_the_pointer_takes_no_answer() {
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        let mut rows = Rows { entered: Some(start), ..Rows::default() };
        assert!(rows.takes_answer(after(50)), "the first answer may be quick");
        rows.answered = Some(after(50));
        assert!(!rows.takes_answer(after(300)), "the second half of a double click");
        // The server was slow, so the next row came late.
        rows.entered = Some(after(2000));
        assert!(!rows.takes_answer(after(2200)));
        assert!(rows.takes_answer(after(2700)), "it was there to be read");
    }
}

//! Several threads selected at once.

use std::collections::HashSet;

use rune::Tx;
use t3_core::{App, ThreadRef};
use t3_store::Store;

use crate::list::Kind;
use crate::navigate::open_thread_of;
use crate::state::{self, Sidebar};

#[derive(Default)]
pub struct Selection {
    threads: HashSet<ThreadRef>,
    /// Where a shift click ranges from.
    anchor: Option<ThreadRef>,
}

impl Selection {
    pub fn contains(&self, thread: &ThreadRef) -> bool {
        self.threads.contains(thread)
    }
}

/// The selected threads as the list orders them.
pub fn selected(app: &App) -> Vec<ThreadRef> {
    let selection = &app.get::<Sidebar>().selection;
    if selection.threads.is_empty() {
        return Vec::new();
    }
    let shown = state::list(app);
    let mut threads: Vec<ThreadRef> =
        shown.threads().filter(|thread| selection.contains(thread)).cloned().collect();
    let folded = selection.threads.iter().filter(|thread| shown.thread_position(thread).is_none());
    let mut folded: Vec<ThreadRef> = folded.cloned().collect();
    folded.sort_unstable();
    threads.append(&mut folded);
    threads
}

pub fn toggle(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let open = open_thread_of(app).cloned();
    let selection = &mut app.get_mut::<Sidebar>().selection;
    // The thread on screen reads as selected, so adding a second one keeps it.
    if selection.threads.is_empty() {
        selection.threads.extend(open.filter(|open| open != thread));
    }
    if !selection.threads.remove(thread) {
        selection.threads.insert(thread.clone());
    }
    selection.anchor = Some(thread.clone());
    tx.focus(crate::pager::here(app), false);
}

pub fn extend(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let list = state::list(app);
    let Some(to) = list.thread_position(thread) else { return };
    let anchor = app.get::<Sidebar>().selection.anchor.as_ref().or_else(|| open_thread_of(app));
    let (from, anchor) =
        anchor.and_then(|id| Some((list.thread_position(id)?, id))).unwrap_or((to, thread));
    let range = list.rows[from.min(to)..=from.max(to)].iter().filter_map(|row| match &row.kind {
        Kind::Thread { thread, .. } => Some(thread.clone()),
        _ => None,
    });
    let anchor = anchor.clone();
    let selection = &mut app.get_mut::<Sidebar>().selection;
    selection.threads = range.collect();
    selection.anchor = Some(anchor);
    tx.focus(crate::pager::here(app), false);
}

/// Returns whether anything was selected.
pub fn clear(app: &mut App) -> bool {
    let selection = &mut app.get_mut::<Sidebar>().selection;
    selection.anchor = None;
    !std::mem::take(&mut selection.threads).is_empty()
}

pub fn forget_missing(app: &mut App) {
    if app.get::<Sidebar>().selection.threads.is_empty() {
        return;
    }
    let mut threads = std::mem::take(&mut app.get_mut::<Sidebar>().selection.threads);
    threads.retain(|thread| app.get::<Store>().thread(thread).is_some_and(|t| !t.is_archived()));
    app.get_mut::<Sidebar>().selection.threads = threads;
}

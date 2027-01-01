//! Where the time of a finished turn went, as a map of its steps. Behind a Labs switch.

mod command;
mod look;
mod map;
mod turn;
mod view;

use std::cell::RefCell;
use std::collections::HashMap;

use rune::{Cx, El, text};
use t3_core::{App, ThreadRef};
use t3_prefs::{t, tr};
use t3_store::Id;

pub use turn::Finished;

/// A bar was pressed: show its step among the turn's steps.
pub struct GoToStep {
    pub thread: ThreadRef,
    pub item: Id,
}

#[derive(Default)]
pub struct TimeMap {
    kept: RefCell<HashMap<String, turn::Kept>>,
    /// The bar under the pointer or the keys, and the map it is in.
    pointed: Option<(String, view::Pointed)>,
    /// The kind of work whose name the pointer is on.
    lit: Option<(String, map::Kind)>,
}

pub fn register(app: &mut App) {
    app.insert(TimeMap::default());
}

/// The map of a finished turn, for below the line that says how long it took. None with the
/// switch off, and for turns too short to need one.
pub fn below(app: &App, cx: &mut Cx<App>, thread: &ThreadRef, finished: &Finished) -> Option<El> {
    let turn = turn::of(app, thread, finished)?;
    Some(view::card(app, cx, thread, &turn::key(thread, finished.runs.first()?), &turn))
}

/// How much of the turn the line leaves out, since nobody works while a question is open.
pub fn waited(app: &App, thread: &ThreadRef, finished: &Finished) -> Option<El> {
    let waited = turn::of(app, thread, finished)?.map.sum(map::Kind::Wait);
    let words = (waited >= 1_000).then(|| {
        t(app, "waited {duration} for you", &[("duration", tr(app).duration(waited).into())])
    })?;
    let font = rune::TextStyle::new(13.5, 400.0).lh(22.0).features("'tnum' 1");
    Some(text(format!("· {words}")).font(font).color(app.colors.text_faint))
}

/// About how much taller the map makes its row.
pub fn estimate(app: &App, thread: &ThreadRef, finished: &Finished) -> f32 {
    let turn = turn::of(app, thread, finished);
    turn.map_or(0.0, |turn| view::GAP_ABOVE + view::height(&turn))
}

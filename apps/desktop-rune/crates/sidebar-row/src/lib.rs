//! One thread row and one group heading: status, attention, actions, rename, menus, hover card.
//!
//! [`lazy_row`] and [`group_row`] need no `Cx` and draw no popups, so they work inside
//! `virtual_rows` and `rune::memo`. Everything that opens (menus, the hover card, the snooze and
//! group dialogs) is drawn by an overlay this crate registers.
//!
//! A click emits [`SelectThread`] with Shift or Ctrl held, else `intent::Navigate`. A right-click on
//! a [`RowLook::marked`] row emits [`SelectionMenu`]. [`Leaving`] comes before a settle, snooze,
//! archive or delete.

mod actions;
mod card;
mod group;
mod group_dialog;
mod guard;
mod hold;
mod items;
mod layout;
mod menu;
mod pull_requests;
mod row;
mod snooze;
mod snooze_times;
mod state;
mod status;
mod worktree;

use rune::{Cx, El, Tx, el};
use t3_core::{App, Slot, ThreadRef};

pub use actions::{
    delete, open_snooze_menu, set_auto_settle, settle, snooze, toggle_pinned, toggle_settled,
    unarchive, unpin, unpin_confirmed, unsettle, wake,
};
pub use group::{GroupHeading, NewThread, Section, group_row, shown_group, shows_groups};
pub use group_dialog::{add as add_to_group, set as set_group};
pub use hold::holdable;
pub use menu::{can_mark_unread, wait_for_turn};
pub use pull_requests::current_pull_request;
pub use snooze::dismiss_woke;
pub use snooze::{ask as custom_snooze, choices as snooze_choices};
pub use snooze_times::{INDEFINITE, wake_label};
pub use status::{facts, has_row, last_line, working_icon};
pub use worktree::delete_thread;

/// Supplied by the sidebar, as bots themselves use the row through appearance settings.
pub struct WatchWithBot(pub fn(&App, &ThreadRef) -> Option<t3_ui::MenuItem>);

/// What a thread that works or waits is doing, from the crate that follows them. That one needs
/// pages that draw rows, so the sidebar hands it over.
pub struct Live(pub for<'a> fn(&'a App, &ThreadRef) -> Option<LiveLine<'a>>);

pub enum LiveLine<'a> {
    /// In the agent's words.
    Asks(&'a str),
    Works(&'a str),
    /// It stopped after changing this many files.
    Changed(usize),
    /// It stopped with these words.
    Said(&'a str),
}

/// The list owns the range covered by dragging a row's action button.
pub struct SweepAction(pub fn(&mut App, &mut Tx, &ThreadRef, &mut rune::Drag));

impl SweepAction {
    pub const SLOP: f32 = 6.0;
}

/// How a row looks where it stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct RowLook {
    /// The thread is the one on screen.
    pub selected: bool,
    /// The thread is one of several picked for a bulk action.
    pub marked: bool,
    pub place: Place,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Place {
    #[default]
    List,
    /// The shelf already shows the working sign.
    Working,
    /// Back in the active list after a successful run.
    Returned { until: t3_store::Timestamp },
    /// Under a group's heading, hanging off its line. `active` when the group holds the open thread.
    Group { last: bool, active: bool },
    /// Under a project's heading, on one line. `foreign` rows stand elsewhere, so they show which
    /// project they belong to.
    Folder { foreign: bool },
}

/// Someone clicked a row with Shift (`range`) or Ctrl held.
pub struct SelectThread {
    pub thread: ThreadRef,
    pub range: bool,
}

/// Someone middle-clicked a row, as they would a link in a browser.
pub struct OpenBehind(pub ThreadRef);

/// Someone clicked a row with Alt held, to see it beside the open thread.
pub struct OpenBeside(pub ThreadRef);

/// Someone right-clicked a marked row, at this window point.
pub struct SelectionMenu {
    pub thread: ThreadRef,
    pub point: [f32; 2],
}

/// Sent before the rows move, so the list can open the next thread.
pub struct Leaving(pub Vec<ThreadRef>);

/// Only a successful change gets an Undo action.
#[derive(Clone)]
pub enum ThreadChange {
    Unpinned(ThreadRef, Option<t3_store::Id>),
    Settled(ThreadRef),
    Snoozed(ThreadRef),
    Archived(ThreadRef),
}

pub fn register(app: &mut App) {
    app.insert(state::Rows::default());
    app.fill(Slot::Overlay("sidebar-row"), overlay);
    app.on::<t3_store::ShellChanged>(|app, tx, t3_store::ShellChanged(environment)| {
        if status::has_news(app, environment) {
            tx.animated();
        }
    });
}

/// One thread row, in the place the person's sidebar setting says.
pub fn row(app: &App, _cx: &mut Cx<App>, thread: &ThreadRef, selected: bool) -> El {
    let folders = t3_prefs::client::settings(app).boring_sidebar_enabled;
    let place = if folders { Place::Folder { foreign: false } } else { Place::List };
    lazy_row(app, thread, RowLook { selected, place, ..RowLook::default() })
}

/// One thread row. Heights differ, so a lazy list has to measure them.
pub fn lazy_row(app: &App, thread: &ThreadRef, look: RowLook) -> El {
    row::build(app, thread, look)
}

/// The same two halves on a tab and its sidebar row, with this thread's side filled.
pub fn split_mark(app: &App, right: bool) -> El {
    let ink = app.colors.text_prose;
    let half = |lit| el().size(5.0, 8.0).radius(1.0).fill(if lit { ink } else { ink.alpha(0.2) });
    rune::row()
        .key(if right { "split-right" } else { "split-left" })
        .size(15.0, 12.0)
        .center()
        .gap(1.0)
        .radius(3.0)
        .border(1.0, ink.alpha(0.65))
        .child(half(!right))
        .child(half(right))
        .a11y_hidden()
}

/// The sign a thread's row carries, 16 wide. None when there is nothing new.
pub fn mark(app: &App, thread: &ThreadRef) -> Option<El> {
    status::facts(app, thread)?.mark(app).map(|mark| mark.draw())
}

/// The colour and words of [`mark`], for a place too small for it or with room for more.
pub fn news(app: &App, thread: &ThreadRef) -> Option<(rune::Color, String)> {
    status::facts(app, thread)?.mark(app).map(|mark| (mark.color, mark.label))
}

/// Whether a row has a second line for what the thread does, asks or came to.
pub fn speaks(app: &App, thread: &ThreadRef) -> bool {
    status::facts(app, thread).is_some_and(|facts| facts.speaks(app, thread))
}

/// The icon of a thread's project, 16 wide.
pub fn project_icon(app: &App, thread: &ThreadRef) -> El {
    let store = app.get::<t3_store::Store>();
    let id = store.thread(thread).map(|it| &it.project_id);
    match id.and_then(|id| store.project(&thread.environment, id)) {
        Some(project) => t3_images::project(app, &thread.environment, project, 16.0),
        None => el().size(16.0, 16.0),
    }
}

/// The key of a thread's row, for focus and scrolling it into view.
pub fn row_key(thread: &ThreadRef) -> String {
    format!("thread-row-{}-{}", thread.environment, thread.thread)
}

/// Turns the title of a visible row into a field.
pub fn rename(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    actions::rename(app, tx, thread);
}

/// Opens a thread's full menu at a window point.
pub fn open_menu(app: &mut App, tx: &mut Tx, thread: &ThreadRef, point: [f32; 2]) {
    actions::open_thread_menu(app, tx, thread, point);
}

fn overlay(app: &App, cx: &mut Cx<App>) -> El {
    state::arm(app, cx);
    row::menus(app);
    group::menu(app);
    card::draw(app, cx.window_width());
    snooze::dialog(app);
    group_dialog::dialog(app);
    el()
}

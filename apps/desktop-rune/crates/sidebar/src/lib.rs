//! The sidebar: the list of threads with its shelves, groups and project folders, moving along it,
//! selecting and dragging in it, and the pane it sits in. Also what opening a page means for the
//! store: `intent::Navigate` opens the thread it goes to, marks it visited and closes the last one.

mod actions;
mod drafts;
mod drag;
mod drop_files;
mod frame;
mod headings;
mod list;
mod menus;
mod navigate;
mod order;
mod pager;
mod select;
mod state;
mod sweep;
mod view;

use rune::Tx;
use t3_core::intent::Navigate;
use t3_core::{App, Slot, ThreadRef};
use t3_prefs::client::ClientSettingsChanged;
use t3_sidebar_row::{Leaving, LiveLine, SelectThread, SelectionMenu};
use t3_store::ShellChanged;
use t3_thread_find::search::ThreadMenu;

pub use drag::PageDrop;
pub use navigate::{is_reopening, waiting_threads};
use state::Sidebar;

pub fn register(app: &mut App) {
    let sidebar = Sidebar::load(app);
    // Reserve one view so the first connection subscribes to the saved conversation
    // immediately. Navigation takes over the view or releases it.
    if let Some(thread) = &sidebar.reopen {
        t3_store::open_thread(app, thread);
    }
    app.insert(sidebar);
    pager::register(app);
    app.insert(t3_sidebar_row::SweepAction(sweep::drag));
    app.insert(t3_sidebar_row::WatchWithBot(t3_bots::watch_item));
    app.insert(t3_sidebar_row::Live(live_line));
    app.fill(Slot::Sidebar, view::sidebar);
    app.on::<Navigate>(|app, tx, Navigate(route)| navigate::on_navigate(app, tx, route));
    app.on::<ShellChanged>(|app, tx, ShellChanged(environment)| {
        state::on_shell_changed(app, tx, environment);
    });
    app.on::<t3_activity::LineChanged>(|app, tx, _| state::on_line_changed(app, tx));
    app.on::<ClientSettingsChanged>(|app, tx, _| {
        app.get_mut::<Sidebar>().touch();
        tx.animated();
    });
    app.on::<SelectThread>(|app, tx, it| {
        if it.range {
            select::extend(app, tx, &it.thread);
        } else {
            select::toggle(app, tx, &it.thread);
        }
    });
    app.on::<Leaving>(|app, tx, it| actions::on_leaving(app, tx, &it.0));
    app.on::<t3_sidebar_row::ThreadChange>(actions::offer_undo);
    app.on::<SelectionMenu>(|app, tx, it| menus::open_selection(app, tx, it.point));
    t3_sidebar_chrome::provide_results(app, |app| {
        view::found(app).threads.iter().map(|found| found.thread.clone()).collect()
    });
    app.on::<ThreadMenu>(|app, tx, it| t3_sidebar_row::open_menu(app, tx, &it.thread, it.point));
    app.command("thread.previous", |app, tx| navigate::move_by(app, tx, false));
    app.command("thread.next", |app, tx| navigate::move_by(app, tx, true));
    app.command("thread.nextWaiting", navigate::go_to_waiting);
}

fn live_line<'a>(app: &'a App, thread: &ThreadRef) -> Option<LiveLine<'a>> {
    match t3_activity::line(app, thread) {
        Some(line) => Some(match line.kind {
            t3_activity::Kind::Asks => LiveLine::Asks(&line.text),
            t3_activity::Kind::Works => LiveLine::Works(&line.text),
        }),
        None => match t3_activity::outcome(app, thread)? {
            outcome if outcome.files > 0 => Some(LiveLine::Changed(outcome.files)),
            outcome => outcome.words.as_deref().map(LiveLine::Said),
        },
    }
}

/// The last conversation, until the sidebar confirms it or the user goes elsewhere.
pub fn reopening(app: &App) -> Option<&ThreadRef> {
    app.get::<Sidebar>().reopen.as_ref()
}

/// The threads with a visible row, top to bottom.
pub fn listed_threads(app: &App) -> Vec<ThreadRef> {
    state::list(app).threads().cloned().collect()
}

/// The threads picked for a bulk action, in list order. Empty unless some are.
pub fn selected_threads(app: &App) -> Vec<ThreadRef> {
    select::selected(app)
}

/// Settles threads. When the open one is among them, the next one in the list opens.
pub fn settle(app: &mut App, tx: &mut Tx, threads: &[ThreadRef]) {
    actions::settle(app, tx, threads);
}

//! The conversation of the open thread: its rows, following the agent, history, jumps to a message
//! and the minimap. Opens the thread in the store when the page changes to it.
//!
//! Other features move it with `intent::RevealItem`.

mod agent_notice;
mod catch_up;
mod derive;
mod footer;
mod minimap;
mod place;
mod reader;
mod rows;
mod state;
mod sync;
mod trouble;
mod view;

use rune::{Cx, El, Tx};
use t3_core::intent::{Navigate, PictureArrived, RevealItem};
use t3_core::{App, ChatPane, MoreThreads, Panes, SideThread, Slot, ThreadRef};
use t3_store::{DetailChanged, MessageSending, ShellChanged};
use t3_timeline_cards::SetupChanged;
use t3_timeline_user::select;

pub use state::viewport_key;
pub use trouble::rows;

pub fn register(app: &mut App) {
    app.insert_per_window::<Panes<state::Timeline>>();
    app.insert_per_window::<SideThread>();
    app.insert_per_window::<MoreThreads>();
    app.insert(agent_notice::Notices::default());
    app.insert(catch_up::Stops::load(app));
    app.on_per_window::<t3_desktop::Quitting>(|app, _, _| catch_up::leave_all(app));
    app.fill(Slot::Timeline, view::timeline);
    t3_composer_layer::provide(app, |app, _, thread| {
        let is_stopping = t3_composer::is_stopping(app, thread);
        t3_timeline_cards::asks(app, thread, is_stopping, t3_composer::stop_background)
    });
    app.on_per_window::<Navigate>(|app, tx, Navigate(route)| place::go_to(app, tx, route));
    app.on::<MessageSending>(|app, tx, MessageSending(thread)| {
        if let Some(pane) = showing(app, thread) {
            catch_up::dismiss(app, pane, thread);
            place::jump_to_end(app, tx, pane);
        }
    });
    app.on_per_window::<DetailChanged>(|app, tx, DetailChanged(thread)| {
        if let Some(pane) = showing(app, thread) {
            place::refresh(app, tx, pane);
        }
    });
    app.on_per_window::<ShellChanged>(|app, tx, ShellChanged(environment)| {
        refresh_panes(app, tx, |thread| thread.environment == *environment);
    });
    app.on_per_window::<t3_store::ShellProgress>(|app, tx, progress| {
        refresh_panes(app, tx, |thread| progress.0.contains(&thread.environment));
    });
    app.on_per_window::<PictureArrived>(|app, _, _| place::picture_arrived(app));
    app.on_per_window::<SetupChanged>(|app, tx, SetupChanged(thread)| {
        if let Some(pane) = showing(app, thread) {
            place::refresh(app, tx, pane);
            tx.animated();
        }
    });
    app.on_per_window::<t3_bots::NotesChanged>(|app, tx, t3_bots::NotesChanged(thread)| {
        if let Some(pane) = showing(app, thread) {
            place::refresh(app, tx, pane);
        }
    });
    app.on::<RevealItem>(|app, tx, it| place::reveal(app, tx, &it.thread, &it.item, None));
    app.on::<t3_time_map::GoToStep>(|app, tx, it| {
        place::reveal(app, tx, &it.thread, &it.item, None);
        place::point_out(app, tx, &it.thread, &it.item);
    });
    // Navigation from a pop-out is asynchronous. Do both steps in the destination
    // window so the reveal cannot run against the outgoing timeline.
    struct Jump(Option<std::sync::Arc<str>>, t3_core::citation::Citation);
    app.on::<t3_core::citation::Reveal>(|app, tx, t3_core::citation::Reveal(quote)| {
        let route = t3_core::Route::Thread(quote.thread.clone());
        let window = if let Some(window) = app.window_of(&route) {
            Some(window.clone())
        } else if showing(app, &quote.thread).is_some() {
            app.window().cloned()
        } else {
            if app.get::<t3_store::Store>().thread(&quote.thread).is_none() {
                return;
            }
            None
        };
        if window.as_ref() != app.window() {
            tx.focus_window(window.as_deref().unwrap_or("main"));
        }
        app.emit(tx, Jump(window, quote.clone()));
    });
    app.on_per_window::<Jump>(|app, tx, Jump(window, quote)| {
        if window.as_ref() != app.window() {
            return;
        }
        if showing(app, &quote.thread).is_none() {
            app.emit(tx, Navigate(t3_core::Route::Thread(quote.thread.clone())));
        }
        place::reveal(app, tx, &quote.thread, &quote.message, Some(quote.clone()));
    });
    // An automatic word change should not reopen folds or replace an outstanding jump.
    app.on_per_window::<t3_settings_system::read_aloud::Follow>(|app, tx, it| {
        let Some(pane) = showing(app, &it.thread) else { return };
        if !t3_thread_find::is_open(app, &it.thread) {
            place::follow(tx, &it.thread, pane, &it.item);
        }
    });
    app.on::<t3_timeline_work::Toggled>(|app, tx, it| {
        if it.open && showing(app, &it.thread).is_some() {
            tx.release_stick_bottom(viewport_key(&it.thread));
        }
    });
    app.command("thread.previousTurn", |app, tx| {
        place::step(app, tx, ChatPane::focused(tx), place::Step::Previous)
    });
    app.command("thread.nextTurn", |app, tx| {
        place::step(app, tx, ChatPane::focused(tx), place::Step::Next)
    });
    app.command("chat.citeSelection", select::cite_selection);
}

/// The thread the timeline shows.
pub fn current(app: &App) -> Option<&ThreadRef> {
    ChatPane::Main.get::<state::Timeline>(app).open.as_ref()
}

/// Whether the newest row is on screen, so the timeline follows the agent.
pub fn is_at_end(app: &App) -> bool {
    !ChatPane::Main.get::<state::Timeline>(app).far
}

/// Whether a tail-only preview can be shown without displacing the intended reading position.
pub fn follows_end(app: &App, thread: &ThreadRef) -> bool {
    let timeline = ChatPane::Main.get::<state::Timeline>(app);
    if timeline.open.as_ref() != Some(thread)
        || timeline.far
        || matches!(timeline.goal, Some(state::Goal::Item(_)))
    {
        return false;
    }
    match timeline.memories.get(thread).and_then(|memory| memory.place.as_ref()) {
        Some(state::Place::End) => true,
        Some(state::Place::Row { .. }) => false,
        None => !t3_prefs::client::settings(app).open_threads_at_last_user_message,
    }
}

fn showing(app: &App, thread: &ThreadRef) -> Option<ChatPane> {
    let pane = ChatPane::of(app, thread);
    (pane.get::<state::Timeline>(app).open.as_ref() == Some(thread)).then_some(pane)
}

pub fn open_side(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    open_in(app, tx, ChatPane::Side, thread);
}

/// The same for any of the side panes.
pub fn open_in(app: &mut App, tx: &mut Tx, pane: ChatPane, thread: &ThreadRef) {
    hold_in(app, pane, thread);
    place::open(app, tx, pane, thread.clone());
}

/// Gives the side to a thread that waits for its first message, so there is nothing to follow yet.
pub fn hold_in(app: &mut App, pane: ChatPane, thread: &ThreadRef) {
    if let Some(previous) = pane.thread(app).cloned() {
        close_side(app, &previous);
    }
    pane.set_thread(app, Some(thread.clone()));
}

pub fn close_side(app: &mut App, thread: &ThreadRef) {
    let pane = ChatPane::of(app, thread);
    if pane != ChatPane::Main {
        t3_store::close_thread(app, thread);
        t3_thread_find::forget_side(app, pane);
        pane.set_thread(app, None);
        let side = std::mem::take(pane.get_mut::<state::Timeline>(app));
        ChatPane::Main.get_mut::<state::Timeline>(app).memories.extend(side.memories);
    }
}

/// Keeps where the side conversations are, before they leave the screen for a while.
pub fn remember_sides(app: &mut App, tx: &mut Tx) {
    for pane in ChatPane::SIDES {
        if let Some(thread) = pane.thread(app).cloned() {
            place::remember(app, tx, pane, &thread);
        }
    }
}

pub fn embedded(app: &App, cx: &mut Cx<App>, thread: &ThreadRef) -> El {
    let list =
        t3_settings_appearance::library::themed(app, cx, |cx| view::conversation(app, cx, thread));
    rune::col().w_full().grow(1.0).min_h(0.0).child(list).children(
        t3_thread_find::bar(app, ChatPane::of(app, thread))
            .map(|bar| rune::el().absolute(0.0, 12.0).w_full().px(12.0).child(bar)),
    )
}

fn refresh_panes(app: &mut App, tx: &mut rune::Tx, changed: impl Fn(&t3_core::ThreadRef) -> bool) {
    for pane in ChatPane::ALL {
        if pane.get::<state::Timeline>(app).open.as_ref().is_some_and(&changed) {
            place::refresh(app, tx, pane);
        }
    }
}

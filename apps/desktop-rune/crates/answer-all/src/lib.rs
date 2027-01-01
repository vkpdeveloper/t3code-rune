//! Answering every thread that waits for the person in one pass. "Answer all" in the sidebar puts a
//! stack over the page: one request at a time with just enough to decide, number keys to answer,
//! and a few seconds to take an answer back before it is sent.

mod judge;
mod queue;
mod rows;
mod state;
mod view;

use rune::{Key, KeyEvent, Tx};
use t3_core::App;
use t3_core::intent::{Connected, Disconnected, Navigate};
use t3_desktop::Quitting;
use t3_store::{DetailChanged, ShellChanged};

pub use state::is_open;
use state::{AnswerAll, PAGE};
pub use view::stack;

type OnKey = fn(&mut App, &KeyEvent, &mut Tx) -> bool;

/// The key handler that was there before this crate put its own in front.
struct Keys(Option<OnKey>);

pub fn register(app: &mut App) {
    let state = AnswerAll::load(app);
    app.insert(state);
    let previous = app.on_key.replace(on_key);
    app.insert(Keys(previous));
    app.command("agents.answerAll", state::toggle);
    app.on::<ShellChanged>(|app, tx, _| state::changed(app, tx, None));
    app.on::<Connected>(|app, tx, _| state::changed(app, tx, None));
    app.on::<Disconnected>(|app, tx, _| state::changed(app, tx, None));
    app.on::<DetailChanged>(|app, tx, DetailChanged(thread)| {
        state::changed(app, tx, Some(thread));
    });
    app.on::<Navigate>(|app, tx, Navigate(route)| {
        if !route.is_modal() {
            state::navigated(app, tx);
        }
    });
    app.on::<Quitting>(|app, tx, _| state::quit(app, tx));
}

fn on_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    if is_open(app) && keys(app, event, tx) {
        return true;
    }
    app.get::<Keys>().0.is_some_and(|previous| previous(app, event, tx))
}

fn keys(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    // The sidebar, the command palette and dialogs keep their own keys.
    let elsewhere = tx.focused_path().is_some() && !tx.focus_within(PAGE);
    let mods = event.mods;
    if elsewhere
        || app.modal.is_some()
        || t3_ui::any_open(app)
        || mods.cmd
        || mods.ctrl
        || mods.alt
        || mods.logo
    {
        return false;
    }
    if tx.text_focused() {
        // The first Escape leaves the field. What is typed stays.
        if event.key == Key::Escape {
            tx.focus(PAGE, false);
            return true;
        }
        return false;
    }
    let on_control = tx.focused().is_some_and(|key| key != PAGE);
    let on_answer = tx.focused().is_some_and(|key| key.starts_with(view::ROW));
    let again = tx.key_repeat();
    match &event.key {
        Key::Escape if !again => state::close(app, tx),
        // Return must never approve, whatever has the focus.
        Key::Enter if on_answer || !on_control => {
            if !again {
                enter(app, tx);
            }
        }
        Key::Text(typed) if typed == " " && on_control => return false,
        Key::Text(typed) if !again => match &*typed.to_lowercase() {
            "s" => state::skip(app, tx),
            "u" => state::undo(app, tx),
            "o" => {
                let pass = app.get::<AnswerAll>().pass.as_ref();
                let card = pass.and_then(|pass| pass.card.as_ref());
                if let Some(target) = card.map(|card| card.target.clone()) {
                    state::open_thread(app, tx, &target);
                }
            }
            typed => {
                if let Some(number) = typed.parse::<usize>().ok().filter(|it| (1..=9).contains(it))
                {
                    state::choose(app, tx, number - 1);
                }
            }
        },
        // Nothing typed here belongs to the composer under the stack.
        Key::Text(_) | Key::Escape => {}
        _ => return false,
    }
    true
}

fn enter(app: &mut App, tx: &mut Tx) {
    let pass = app.get::<AnswerAll>().pass.as_ref();
    if pass.is_some_and(|pass| pass.card.is_none()) {
        state::close(app, tx);
    } else {
        state::submit(app, tx);
    }
}

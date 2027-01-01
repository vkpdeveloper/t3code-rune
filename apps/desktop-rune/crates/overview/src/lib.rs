//! Every running agent at once, in a grid of live tiles over the page. Behind a Labs switch.
//!
//! The open thread shrinks into its tile and grows back out of it, like Mission Control on a Mac.
//! What the tiles say comes from [`t3_activity`], which follows the threads.

mod order;
mod place;
mod send;
mod tile;
mod view;
mod zoom;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use rune::{El, Key, KeyEvent, TextEdit, Tx};
use t3_composer::NewThreadShown;
use t3_core::intent::Navigate;
use t3_core::{App, Route, ThreadRef};
use t3_prefs::client::ClientSettingsChanged;
use t3_prefs::{client, keys, t};
use t3_store::{Id, ShellChanged};
use t3_ui::{Button, ButtonKind, ButtonSize, Icon};

pub use view::over;
use zoom::Zoom;

const COMMAND: &str = "agents.overview";

#[derive(Default)]
struct Overview {
    is_open: bool,
    /// Fixed while it is open, so that no tile moves under the pointer. New threads come last.
    order: Vec<ThreadRef>,
    marked: Option<ThreadRef>,
    /// Those the next message goes to, when it is not only for the marked one.
    picks: Vec<ThreadRef>,
    /// What is written on each tile. It stays when the overview closes.
    lines: HashMap<ThreadRef, TextEdit>,
    /// What is written to all the picked ones.
    together: TextEdit,
    /// Approvals and questions whose answer is on its way.
    answered: HashSet<(ThreadRef, Id)>,
    /// What each tile last said. A thread that is done is no longer followed, and its tile stays.
    said: RefCell<HashMap<ThreadRef, tile::Words>>,
    zoom: Zoom,
    /// The size of the page, as last drawn.
    size: Cell<[f32; 2]>,
    scrolled: f32,
}

impl Overview {
    /// Whose line takes what is typed: the marked one, or with others picked the last of those.
    fn writer(&self) -> Option<&ThreadRef> {
        let marked = self.marked.as_ref();
        marked.filter(|it| self.picks.is_empty() || self.picks.contains(it)).or(self.picks.last())
    }

    fn targets(&self) -> Vec<ThreadRef> {
        if self.picks.is_empty() {
            self.marked.iter().cloned().collect()
        } else {
            self.picks.clone()
        }
    }

    fn line(&self, thread: &ThreadRef) -> Option<&TextEdit> {
        if self.picks.contains(thread) { Some(&self.together) } else { self.lines.get(thread) }
    }

    fn line_mut(&mut self, thread: &ThreadRef) -> &mut TextEdit {
        if self.picks.contains(thread) {
            &mut self.together
        } else {
            self.lines.entry(thread.clone()).or_default()
        }
    }

    fn is_writing(&self) -> bool {
        let line = self.writer().and_then(|thread| self.line(thread));
        line.is_some_and(|line| !line.text.is_empty())
    }

    /// Picks a thread or lets go of it. Words that were written stay with who they were for.
    fn toggle(&mut self, thread: &ThreadRef) {
        if let Some(at) = self.picks.iter().position(|it| it == thread) {
            self.picks.remove(at);
            if self.picks.is_empty() {
                self.keep_words(thread);
            }
        } else {
            if self.picks.is_empty()
                && let Some(line) = self.lines.get_mut(thread)
            {
                self.together = TextEdit::new(std::mem::take(&mut line.text).to_string());
            }
            self.picks.push(thread.clone());
        }
        self.marked = Some(thread.clone());
    }

    fn let_go(&mut self) {
        if let Some(thread) = self.writer().cloned() {
            self.picks.clear();
            self.keep_words(&thread);
        }
    }

    fn keep_words(&mut self, thread: &ThreadRef) {
        let words = std::mem::take(&mut self.together).text.to_string();
        if !words.is_empty() {
            self.lines.insert(thread.clone(), TextEdit::new(words));
        }
    }
}

pub fn register(app: &mut App) {
    app.insert(Overview::default());
    app.command(COMMAND, |app, tx| {
        if tx.key_repeat() || !is_enabled(app) {
            return;
        }
        if is_open(app) { back(app, tx) } else { open(app, tx) }
    });
    // With the switch off the keys go on to whatever has the focus.
    keys::only_when(app, COMMAND, |app, _| is_enabled(app));
    app.on::<Navigate>(|app, tx, _| back(app, tx));
    app.on::<NewThreadShown>(|app, tx, _| back(app, tx));
    app.on::<ShellChanged>(|app, tx, _| refresh(app, tx));
    app.on::<ClientSettingsChanged>(|app, tx, _| {
        if !is_enabled(app) {
            back(app, tx);
        }
    });
}

fn is_enabled(app: &App) -> bool {
    client::settings(app).overview_enabled
}

/// Whether the grid covers the page, whose composer then takes no keys. Other windows never have it.
pub fn is_open(app: &App) -> bool {
    app.window().is_none() && app.get::<Overview>().is_open
}

/// The button beside the tabs. None while the switch is off.
pub fn button(app: &App) -> Option<El> {
    if !is_enabled(app) || app.window().is_some() {
        return None;
    }
    let button = Button::icon(Icon::LayoutGrid, t(app, "All agents", &[]))
        .key(COMMAND)
        .kind(ButtonKind::GhostMuted)
        .size(ButtonSize::Compact)
        .pressed(is_open(app))
        .on_press(|app, tx| {
            app.run_command(COMMAND, tx);
        });
    let button = match keys::label(app, COMMAND) {
        Some(keys) => button.shortcut(keys),
        None => button,
    };
    Some(button.build(app).no_window_drag().shrink_by(0.0))
}

fn open(app: &mut App, tx: &mut Tx) {
    let order = order::fresh(app);
    let here = t3_composer::current(app);
    let state = app.get_mut::<Overview>();
    state.marked = here.clone().filter(|it| order.contains(it)).or_else(|| order.first().cloned());
    state.order = order;
    state.picks.clear();
    state.is_open = true;
    focus(app, tx);
    zoom::out(app, tx, here.as_ref());
    tx.animated();
}

/// Back to the page under it, which grows out of its own tile.
fn back(app: &mut App, tx: &mut Tx) {
    if !is_open(app) {
        return;
    }
    let state = app.get_mut::<Overview>();
    state.let_go();
    state.is_open = false;
    let here = t3_composer::current(app);
    zoom::into(app, here.as_ref());
    if let Some(thread) = here {
        t3_composer::focus(app, tx, &thread);
    }
    tx.animated();
}

/// Opens a thread out of its tile.
fn enter(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    mark(app, tx, thread);
    if app.route == Route::Thread(thread.clone()) {
        back(app, tx);
    } else {
        app.emit(tx, Navigate(Route::Thread(thread.clone())));
    }
}

fn refresh(app: &mut App, tx: &mut Tx) {
    if !is_open(app) {
        return;
    }
    let order = order::kept(app, &app.get::<Overview>().order);
    let state = app.get_mut::<Overview>();
    if state.order == order {
        return;
    }
    state.picks.retain(|it| order.contains(it));
    if state.marked.as_ref().is_none_or(|it| !order.contains(it)) {
        state.marked = order.first().cloned();
    }
    state.order = order;
    focus(app, tx);
    tx.animated();
}

fn mark(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    app.get_mut::<Overview>().marked = Some(thread.clone());
    tx.scroll_into_view(tile::key(thread));
    focus(app, tx);
    tx.animated();
}

fn toggle(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    app.get_mut::<Overview>().toggle(thread);
    focus(app, tx);
    tx.animated();
}

fn focus(app: &App, tx: &mut Tx) {
    if let Some(thread) = app.get::<Overview>().writer() {
        tx.focus_when_shown(tile::line_key(thread), false);
    }
}

/// Keys for the grid. The field of the marked tile asks here before it takes one.
fn on_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    let mods = event.mods;
    if event.key == Key::Down && mods.cmd && mods.alt {
        back(app, tx);
        return true;
    }
    let state = app.get::<Overview>();
    let line = state.writer().and_then(|thread| state.line(thread));
    if !state.is_open || line.is_some_and(TextEdit::is_composing) {
        return false;
    }
    let Some(marked) = state.marked.clone() else { return false };
    let is_writing = state.is_writing();
    if event.key == Key::Enter && !mods.shift && !mods.alt {
        match tx.key_repeat() {
            true => {}
            false if is_writing => send::send(app, tx),
            false => enter(app, tx, &marked),
        }
        return true;
    }
    if is_writing || mods.cmd || mods.ctrl || mods.alt || mods.logo || mods.shift {
        return false;
    }
    let step = match &event.key {
        Key::Text(space) if space == " " => {
            if !tx.key_repeat() {
                toggle(app, tx, &marked);
            }
            return true;
        }
        Key::Left => [-1, 0],
        Key::Right => [1, 0],
        Key::Up => [0, -1],
        Key::Down => [0, 1],
        _ => return false,
    };
    let at = state.order.iter().position(|it| *it == marked);
    let columns = place::Grid::new(state.order.len(), state.size.get()).columns;
    let to = at.and_then(|at| place::step(at, step, columns, state.order.len()));
    if let Some(thread) = to.map(|to| state.order[to].clone()) {
        mark(app, tx, &thread);
    }
    true
}

/// Keys while no field has the focus, such as after a click between two tiles.
fn on_loose_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    if on_key(app, event, tx) {
        return true;
    }
    let mods = event.mods;
    let Key::Text(typed) = &event.key else { return false };
    if mods.cmd || mods.ctrl || mods.alt || mods.logo || tx.text_focused() {
        return false;
    }
    let state = app.get_mut::<Overview>();
    let Some(thread) = state.writer().cloned() else { return false };
    let line = state.line_mut(&thread);
    line.set_caret(line.text.len());
    line.insert(typed);
    focus(app, tx);
    tx.animated();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(name: &str) -> ThreadRef {
        ThreadRef { environment: "here".into(), thread: name.into() }
    }

    #[test]
    fn words_go_to_the_picked_ones_and_stay_with_the_last_when_all_are_let_go() {
        let [a, b] = ["a", "b"].map(thread);
        let mut state = Overview { marked: Some(a.clone()), ..Overview::default() };
        assert_eq!(state.targets(), std::slice::from_ref(&a));
        state.line_mut(&a).insert("hello");
        state.toggle(&a);
        state.toggle(&b);
        assert_eq!(state.targets(), [a.clone(), b.clone()]);
        assert_eq!(&*state.line(&b).unwrap().text, "hello");
        state.toggle(&a);
        assert_eq!(state.writer(), Some(&b));
        state.toggle(&b);
        assert!(state.picks.is_empty());
        assert_eq!(&*state.line(&b).unwrap().text, "hello");
        assert!(state.line(&a).is_none_or(|line| line.text.is_empty()));
    }

    #[test]
    fn typing_with_an_unpicked_tile_marked_writes_to_the_picked_ones() {
        let [a, b] = ["a", "b"].map(thread);
        let mut state = Overview { marked: Some(a.clone()), ..Overview::default() };
        state.toggle(&a);
        state.marked = Some(b);
        assert_eq!(state.writer(), Some(&a));
        assert_eq!(state.targets(), [a]);
    }
}

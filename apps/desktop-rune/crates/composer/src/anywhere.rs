//! Typing and pasting while nothing has focus, such as after a click in the conversation. Both go
//! to the end of what the message box on screen writes, which is the reply while a request is open.

use rune::{ClipboardContent, Key, KeyEvent, Tx};
use t3_core::{App, ChatPane, ThreadRef};

use crate::{Composer, EditorMotion, dictation, input, typing};

/// The thread whose composer takes what is typed. None while something else could want it: a
/// focused control, terminal or page, a popup, or a screen reader, whose commands are plain
/// letters.
fn target(app: &App, tx: &Tx) -> Option<ThreadRef> {
    if tx.system_screen_reader() || app.modal.is_some() || t3_ui::any_open(app) {
        return None;
    }
    let on_screen = app.get::<EditorMotion>().places.borrow();
    let main = |thread: &&ThreadRef| ChatPane::Side.thread(app) != Some(thread);
    let thread = crate::current(app).filter(|thread| on_screen.contains_key(thread));
    // A page of its own can show a thread's composer too.
    let thread = thread.or_else(|| on_screen.keys().find(main).cloned())?;
    let taken = tx.focused_path().is_some();
    let frozen = t3_queue::is_saving_edit(app, &thread) || dictation::is_sending(app, &thread);
    let covered = app.get::<Composer>().covered.is_some_and(|covered| covered(app, &thread));
    (!taken && !frozen && !covered).then_some(thread)
}

/// For `app.on_key`, after the shortcuts. True when the key went to the composer.
pub fn type_anywhere(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    let mods = event.mods;
    if event.key == Key::Command('v') && !mods.alt {
        let Some(thread) = target(app, tx) else { return false };
        app.get_mut::<Composer>().paste_as_text = mods.shift.then_some(thread);
        // Without Shift, Rune asks for the clipboard itself.
        if mods.shift {
            tx.request_paste();
        }
        return mods.shift;
    }
    let plain = !(mods.cmd || mods.ctrl || mods.alt || mods.logo || mods.shift);
    if plain && matches!(event.key, Key::Enter | Key::Escape) {
        let Some(thread) = target(app, tx) else { return false };
        if event.key == Key::Escape {
            return t3_composer_layer::fold(app, tx, &thread);
        }
        // What was picked with the numbers goes on with Return. Declining needs its field.
        let answers = t3_requests::answering(app, &thread).is_some();
        return answers && t3_requests::send_reply(app, tx, &thread);
    }
    let Key::Text(typed) = &event.key else { return false };
    if mods.cmd || mods.ctrl || mods.alt || mods.logo || typed.chars().count() != 1 {
        return false;
    }
    let Some(thread) = target(app, tx) else { return false };
    if let Ok(number @ 1..=9) = typed.parse::<usize>()
        && crate::is_box_empty(app, &thread)
        && (crate::asks_soon(app, &thread) || t3_composer_layer::press(app, tx, &thread, number))
    {
        return true;
    }
    if t3_requests::type_reply(app, tx, &thread, typed) {
        return true;
    }
    let draft = app.get_mut::<Composer>().draft_mut(&thread);
    draft.edit.set_caret(draft.edit.text.len());
    draft.edit.insert(typed);
    let rich = draft.is_rich();
    typing::typed(&mut draft.edit, rich);
    input::changed(app, tx, &thread);
    input::typed(app, &thread);
    crate::focus(app, tx, &thread);
    tx.animated();
    true
}

/// For the window's root, which hears a paste that no field takes.
pub fn paste_anywhere(app: &mut App, content: &ClipboardContent, tx: &mut Tx) {
    let Some(thread) = target(app, tx) else { return };
    if t3_requests::paste_reply(app, tx, &thread, content) {
        return;
    }
    let edit = &mut app.get_mut::<Composer>().draft_mut(&thread).edit;
    edit.set_caret(edit.text.len());
    input::paste(app, tx, &thread, content);
    crate::focus(app, tx, &thread);
}

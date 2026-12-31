//! A citation stays in the prompt as a link, including its optional comment.

use rune::{Key, KeyEvent, TextEdit, Tx, col, row, text};
use rune_kit::Placement;
use t3_core::citation::{Citation, Cite, Reveal};
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_settings_system::voice;
use t3_ui::{Button, ButtonSize, Popover, font, text_area};

use crate::{Composer, focus, input, send, view};

const COMMENT: &str = "citation-comment";
const COMMENT_LIMIT: usize = 8000;
const FIELD: &str = "citation-field";

#[derive(Default)]
struct Editor {
    recording: t3_store::Id,
    owner: Option<ThreadRef>,
    source: String,
    at: usize,
    edit: TextEdit,
}

pub fn register(app: &mut App) {
    app.insert_per_window::<Editor>();
    app.on::<Cite>(|app, tx, Cite { target, quote }| {
        let link = quote.link();
        let draft = app.get_mut::<Composer>().draft_mut(target);
        let at = insert(draft, &link);
        input::changed(app, tx, target);
        tx.animated();
        edit(app, tx, target, &link, quote, at);
    });
}

fn insert(draft: &mut crate::draft::Draft, link: &str) -> usize {
    let (at, end) = draft.edit.range();
    // Code is literal. Keep the code intact and put the editable quote below the draft.
    let (range, prefix) = if crate::draft::block_at(&draft.edit, at) == rune::Block::Code {
        let end = draft.edit.text.len();
        (end..end, "\n")
    } else {
        (at..end, "")
    };
    let at = range.start + prefix.len();
    let doc = crate::markdown::parse(&format!("{prefix}{link} "), draft.is_rich());
    crate::draft::splice(&mut draft.edit, range, doc);
    at
}

pub fn press(app: &mut App, tx: &mut Tx, thread: &ThreadRef, source: &str) -> bool {
    let Some(quote) = Citation::parse(source) else { return false };
    if !tx.mods().cmd {
        let draft = app.get_mut::<Composer>().draft_mut(thread);
        let at = draft.edit.pills().find(|(_, id)| *id == source).map(|(range, _)| range.start);
        if let Some(at) = at {
            edit(app, tx, thread, source, &quote, at);
        }
    }
    if tx.mods().cmd || t3_core::ChatPane::of(app, &quote.thread).thread(app) == Some(&quote.thread)
    {
        app.emit(tx, Reveal(quote));
    }
    true
}

fn edit(app: &mut App, tx: &mut Tx, thread: &ThreadRef, source: &str, quote: &Citation, at: usize) {
    let mut edit = TextEdit::new(quote.comment.clone()).with_return_inserts_newline(true);
    edit.set_caret(edit.text.len());
    *app.get_mut::<Editor>() = Editor {
        recording: t3_store::new_id(),
        owner: Some(thread.clone()),
        source: source.into(),
        at,
        edit,
    };
    t3_ui::open(app, tx, COMMENT);
    tx.focus_when_shown(FIELD, false);
}

fn save(app: &mut App, tx: &mut Tx, send_now: bool) {
    let editor = app.get::<Editor>();
    if voice::busy(app, &editor.recording) {
        let owner = editor.recording.clone();
        voice::submit_after(app, tx, &owner, move |app, tx| save(app, tx, send_now));
        return;
    }
    let Some(thread) = editor.owner.clone() else { return };
    let Some(mut quote) = Citation::parse(&editor.source) else { return };
    let comment = editor.edit.text.trim();
    if comment.encode_utf16().count() > COMMENT_LIMIT {
        return;
    }
    quote.comment = comment.to_owned();
    let Some(draft) = app.get::<Composer>().drafts.get(&thread) else { return };
    let Some((range, _)) =
        draft.edit.pills().find(|(range, id)| range.start == editor.at && *id == editor.source)
    else {
        return;
    };
    input::replace(app, tx, &thread, range, &quote.link());
    t3_ui::close(app, tx, COMMENT);
    focus(app, tx, &thread);
    if send_now {
        send::send(app, tx, &thread, send::How::Default);
    }
}

pub fn draw(app: &App, thread: &ThreadRef) {
    if !t3_ui::is_open(app, COMMENT) {
        return;
    }
    let editor = app.get::<Editor>();
    if editor.owner.as_ref() != Some(thread) {
        return;
    }
    let Some(quote) = Citation::parse(&editor.source) else { return };
    let label = t(app, "Edit citation comment", &[]);
    Popover::new(COMMENT)
        .label(label.clone())
        .width(330.0)
        .padding(10.0)
        .placement(Placement::TopStart)
        .build_beside(app, &view::field_key(thread), || {
            let field = text_area(&editor.edit, label, 2, 6)
                .placeholder(t(app, "Add an optional comment...", &[]))
                .on_edit(|app: &mut App| &mut app.get_mut::<Editor>().edit)
                .on_key_preview(|app: &mut App, event: &KeyEvent, tx| {
                    if event.key == Key::Enter && !event.mods.shift {
                        save(app, tx, event.mods.cmd || event.mods.ctrl);
                        return true;
                    }
                    false
                })
                .build(&app.kit)
                .key(FIELD);
            let used = editor.edit.text.trim().encode_utf16().count();
            let too_long = used > COMMENT_LIMIT;
            let cancel = Button::new(t(app, "Cancel", &[]))
                .ghost()
                .size(ButtonSize::Sm)
                .on_press(|app, tx| {
                    let owner = app.get::<Editor>().recording.clone();
                    voice::comment::cancel(app, &owner);
                    t3_ui::close(app, tx, COMMENT);
                })
                .build(app);
            let save = Button::new(t(app, "Save", &[]))
                .primary()
                .size(ButtonSize::Sm)
                .key("save-citation")
                .on_press(|app, tx| save(app, tx, false));
            let save = if too_long {
                save.disabled(true).tooltip(t(app, "Shorten the comment to save it.", &[]))
            } else {
                save
            }
            .build(app);
            let (read, write) = (editor.recording.clone(), editor.recording.clone());
            let project = app
                .get::<t3_store::Store>()
                .thread(thread)
                .map(|thread| thread.project_id.as_ref());
            let microphone = voice::comment::microphone(
                app,
                &editor.recording,
                &thread.environment,
                project,
                move |app| {
                    let editor = app.get::<Editor>();
                    (editor.recording == read && t3_ui::is_open(app, COMMENT))
                        .then_some(&editor.edit)
                },
                move |app| {
                    let editor = app.get_mut::<Editor>();
                    (editor.recording == write).then_some(&mut editor.edit)
                },
                |_| {},
            );
            let buttons = row()
                .w_full()
                .gap(6.0)
                .items_center()
                .justify_end()
                .child(
                    text(format!("{used} / {COMMENT_LIMIT}"))
                        .font(font::SMALL)
                        .color(if too_long { app.colors.error } else { app.colors.text_muted })
                        .grow(1.0),
                )
                .children(microphone)
                .child(cancel)
                .child(save);
            col()
                .w_full()
                .gap(8.0)
                .child(text(quote.text).font(font::SMALL).color(app.colors.text_muted).truncate())
                .child(field)
                .child(buttons)
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn citing_from_a_code_block_creates_an_editable_quote_outside_it() {
        let code = "```\nx\n```";
        let mut draft = crate::draft::Draft::new(code, Vec::new(), true);
        draft.edit.set_selection(4, 5);
        let link = "[Assistant quote](t3-citation://v1/e/t/m?text=two+words&start=0&end=9&prefix=&suffix=)";
        let at = insert(&mut draft, link);
        let (range, id) = draft.edit.pills().next().unwrap();
        assert_eq!((range.start, id), (at, link));
        assert_eq!(draft.prompt().trim_end(), format!("{code}\n{link}"));
        draft.edit.undo();
        assert_eq!(draft.prompt(), code);
    }
}

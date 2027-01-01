//! The stash as a row on the message box.

use rune::{Cx, El, Key, KeyEvent, Tx, col, row, text};
use t3_composer_layer::{Action, Item, Order};
use t3_core::{App, ThreadRef, motion};
use t3_prefs::{keys, now_ms, t, t_in, tr};
use t3_store::Id;
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, font, icon};

use crate::stash::{self, Entry, Stash, snippet};
use crate::thumbs::{is_image, thumbnail};

pub const LIST: &str = "stash-list";
/// The layer's name for it.
pub const ROW: &str = "stash";
const LINE: f32 = 28.0;

pub fn row_key(id: &str) -> String {
    format!("stash-{id}")
}

/// The stash on the message box: the last prompt at rest, all of them when open.
pub fn rows(app: &App, _: &mut Cx<App>, thread: &ThreadRef) -> Vec<Item> {
    let stash = app.get::<Stash>();
    let open = stash.open_in(thread);
    let count = stash.entries.len();
    let (title, short) = if count == 0 {
        // The shortcut opens it to say how it is filled.
        let title = t_in(app, "noun, saved prompts set aside for later", "Stash", &[]);
        (title.clone(), title)
    } else {
        let words = "{count, plural, one {{count} stashed prompt} other {{count} stashed prompts}}";
        (t!(app, words, count = count), t!(app, "{count} stashed", count = count))
    };
    let item = Item::new(ROW, Order::Aside, Icon::Bookmark, title).short(short);
    let item = match (open, stash.entries.first()) {
        (Some(open), _) => item
            .body(list(app, thread, &stash.entries, open.highlighted))
            .action(Action::new(t(app, "Hide", &[]), |app, tx| stash::close(app, tx, true))),
        (None, Some(last)) => {
            let thread = thread.clone();
            let show = move |app: &mut App, tx: &mut Tx| stash::toggle_stash(app, tx, &thread);
            item.detail(snippet(app, last)).action(Action::new(t(app, "Show", &[]), show))
        }
        (None, None) => return Vec::new(),
    };
    vec![item]
}

fn list(app: &App, thread: &ThreadRef, entries: &[Entry], highlighted: usize) -> El {
    let c = &app.colors;
    let rows = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| line(app, thread, entry, index, highlighted));
    let empty = entries.is_empty().then(|| {
        let hint = keys::label(app, "composer.stash").map(|shortcut| {
            t!(
                app,
                "Press {shortcut} with a prompt in the composer to stash it.",
                shortcut = shortcut
            )
        });
        let line = |words: String, color| text(words).font(font::SMALL).color(color).wrap();
        col()
            .gap(2.0)
            .child(line(t(app, "Nothing stashed yet.", &[]), c.text_muted))
            .children(hint.map(|hint| line(hint, c.text_faint)))
    });
    let place = thread.clone();
    let owner = thread.clone();
    col()
        .key(LIST)
        .w_full()
        .role("list")
        .label(t(app, "Stashed prompts", &[]))
        .focusable(true)
        .on_key(move |app: &mut App, event: &KeyEvent, tx| key(app, event, tx, &place))
        .on_escape(|app: &mut App, tx| stash::close(app, tx, true))
        .on_focus_within_change(move |app: &mut App, inside, tx| {
            if !inside && app.get::<Stash>().open_in(&owner).is_some() {
                stash::close(app, tx, false);
            }
        })
        .children(rows)
        .children(empty)
}

fn key(app: &mut App, event: &KeyEvent, tx: &mut Tx, thread: &ThreadRef) -> bool {
    let stash = app.get::<Stash>();
    let highlighted = stash.open_in(thread).and_then(|open| stash.entries.get(open.highlighted));
    let highlighted = highlighted.map(|entry| entry.id.clone());
    let mods = &event.mods;
    let is_plain = !(mods.cmd || mods.ctrl || mods.alt || mods.shift);
    match event.key {
        Key::Up if is_plain => stash::step(app, tx, -1),
        Key::Down if is_plain => stash::step(app, tx, 1),
        Key::Enter if is_plain && !tx.key_repeat() => {
            if let Some(id) = highlighted {
                stash::restore(app, tx, thread, &id);
            }
        }
        Key::Backspace
            if (mods.cmd || mods.ctrl) && !mods.alt && !mods.shift && !tx.key_repeat() =>
        {
            if let Some(id) = highlighted {
                stash::delete(app, tx, &id);
            }
        }
        _ => return false,
    }
    true
}

fn line(app: &App, thread: &ThreadRef, entry: &Entry, index: usize, highlighted: usize) -> El {
    let c = &app.colors;
    let key = row_key(&entry.id);
    let snippet = snippet(app, entry);
    let images = entry.attachments.iter().filter(|file| is_image(file));
    let files = entry.attachments.iter().filter(|file| !is_image(file)).count();
    let pictures = images.clone().take(3).enumerate().map(|(index, image)| {
        thumbnail(app, image, 16.0, 4.0).ml(if index == 0 { 0.0 } else { -6.0 })
    });
    let pictures = images.clone().next().map(|_| row().children(pictures));
    let files = (files > 0).then(|| {
        row()
            .center_y()
            .gap(3.0)
            .child(icon(Icon::File, 12.0).color(c.text_faint))
            .child(text(files.to_string()).font(font::SMALL).color(c.text_faint))
    });
    let ago = tr(app).ago(entry.created_at, now_ms());
    let (place, id, gone): (_, Id, Id) = (thread.clone(), entry.id.clone(), entry.id.clone());
    let selection =
        (index == highlighted).then(|| t3_ui::motion::selection(app, "stash-highlight", 8.0));
    let delete = Button::icon(Icon::X, t(app, "Delete stashed prompt", &[]))
        .key(format!("{key}-delete"))
        .kind(ButtonKind::GhostMuted)
        .size(ButtonSize::Micro)
        .on_press(move |app, tx| stash::delete(app, tx, &gone))
        .build(app);
    row()
        .key(key.clone())
        .h(LINE)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .hover_group()
        .role("button")
        .label(t!(app, "Restore stashed prompt: {snippet}", snippet = &snippet))
        // Not on hover: a list opening under a still pointer keeps its first row.
        .on_pointer_move_local(move |app: &mut App, _, tx| stash::highlight(app, tx, index))
        .on_press(move |app: &mut App, tx: &mut Tx| stash::restore(app, tx, &place, &id))
        .children(selection)
        .child(icon(Icon::FileText, 14.0).key("icon").color(c.text_faint))
        .child(
            text(snippet)
                .key("snippet")
                .font(font::SMALL)
                .color(c.text_prose)
                .truncate()
                .min_w(0.0)
                .grow(1.0)
                .shrink(),
        )
        .children(pictures.map(|it| it.key("pictures")))
        .children(files.map(|it| it.key("files")))
        .child(text(ago).key("ago").font(font::SMALL).color(c.text_faint))
        .child(t3_ui::motion::reveal_on_hover(delete, key.clone()))
        .transition(motion::rise())
        .animate_layout()
}

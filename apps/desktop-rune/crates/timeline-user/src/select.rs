//! What can be done with selected text.

use rune::{El, PopupItem, PopupMenu, TextSelection, Tx};
use t3_core::citation::{Citation, Cite};
use t3_core::intent::{AddContext, OpenPanel, Panel};
use t3_core::{App, ChatPane, ThreadRef};
use t3_prefs::{t, t_in};
use t3_settings_system::read_aloud::{self, Passage};
use t3_store::{Id, ItemBody, Store};
use t3_ui::{MenuItem, Toast};

const CITE: &str = "cite";
const SIDE_CHAT: &str = "side-chat";
const READ: &str = "read";
const COPY: &str = "copy";

/// What was selected when its menu opened.
#[derive(Default)]
pub(crate) struct Selected {
    text: String,
    start: Option<Start>,
}

/// The finished reply a selection begins in, and where.
struct Start {
    item: Id,
    passage: Passage,
    single_reply: bool,
}

fn reply<'a>(app: &'a App, thread: &ThreadRef, item: &str) -> Option<&'a str> {
    let item = app.get::<Store>().detail(thread)?.item(item)?;
    let ItemBody::AssistantMessage(message) = &item.body else { return None };
    (!item.is_streaming() && !message.text.trim().is_empty()).then_some(&message.text)
}

fn row_id(key: &str) -> Option<Id> {
    let key = rune::runtime::element_path::decode_key_segment(key)?;
    let rows = ["row:", "side-row:", "third-row:", "fourth-row:"];
    rows.iter().find_map(|row| key.strip_prefix(row)).map(Id::from)
}

/// The first selected words identify where to read or jump back to.
fn start(app: &App, thread: &ThreadRef, selection: &TextSelection) -> Option<Start> {
    let part = selection.texts().iter().find(|part| part.is_selected())?;
    let item = part.path().split('/').find_map(row_id)?;
    let single_reply = selection
        .texts()
        .iter()
        .filter(|part| part.is_selected())
        .all(|part| part.path().split('/').find_map(row_id).as_ref() == Some(&item));
    reply(app, thread, &item)?;
    let passage =
        Passage { words: part.text().to_owned(), at: part.range().start, len: part.len() };
    Some(Start { item, passage, single_reply })
}

fn read(app: &mut App, tx: &mut Tx, thread: &ThreadRef, start: &Start) {
    let Some(markdown) = reply(app, thread, &start.item).map(str::to_owned) else { return };
    read_aloud::read_from_here(app, tx, thread, &start.item, &markdown, &start.passage);
}

fn actions(app: &App, thread: &ThreadRef, text: &str) -> Vec<(&'static str, String)> {
    let pane = ChatPane::of(app, thread);
    if pane.thread(app) != Some(thread)
        || text.trim().is_empty()
        || text.encode_utf16().nth(8000).is_some()
        || app.get::<Store>().is_peer_thread(thread)
        || app.get::<Store>().thread(thread).is_some_and(|it| it.is_provider_subagent())
    {
        return Vec::new();
    }
    let cite = t_in(app, "verb, button that quotes the selected text", "Cite", &[]);
    let mut actions = vec![(CITE, cite)];
    if pane == ChatPane::Main {
        actions.push((SIDE_CHAT, t(app, "Ask in side chat", &[])));
    }
    actions
}

fn read_action(app: &App) -> (&'static str, String) {
    (READ, t(app, "Read from here", &[]))
}

fn native(
    app: &App,
    thread: &ThreadRef,
    text: &str,
    start: Option<Start>,
    menu: PopupMenu,
) -> PopupMenu {
    let mut actions = actions(app, thread, text);
    actions.extend(start.filter(|_| read_aloud::enabled(app)).map(|_| read_action(app)));
    if actions.is_empty() {
        return menu;
    }
    menu.separator().items(actions.into_iter().map(|(id, label)| PopupItem::new(id, label)))
}

fn picked(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    id: &str,
    text: &str,
    dialog: Option<&str>,
    start: Option<Start>,
) {
    if id == COPY {
        return t3_ui::copy(tx, text.to_owned());
    }
    if !actions(app, thread, text).iter().any(|(action, _)| *action == id) {
        return;
    }
    if let Some(dialog) = dialog {
        t3_ui::close(app, tx, dialog);
    }
    let quote = start.and_then(|start| citation(app, thread, &start, text));
    if id == CITE {
        cite(app, tx, thread.clone(), text, quote);
    } else {
        ask_in_side_chat(app, tx, thread.clone(), text, quote);
    }
}

/// The timeline, an expanded page or an attachment.
pub fn area(
    app: &App,
    area: El,
    thread: &ThreadRef,
    key: &'static str,
    dialog: Option<&'static str>,
) -> El {
    let thread = thread.clone();
    if rune::popup_menu_supported() {
        let source = thread.clone();
        return area.selection_menu(
            move |app, ctx, menu| {
                let start = ctx.selection().and_then(|it| start(app, &source, it));
                native(app, &source, ctx.text(), start, menu)
            },
            move |app, id, ctx, tx| {
                if id == READ {
                    if let Some(start) = ctx.selection().and_then(|it| start(app, &thread, it)) {
                        read(app, tx, &thread, &start);
                    }
                    return;
                }
                let source = ctx.selection().and_then(|it| start(app, &thread, it));
                picked(app, tx, &thread, id, ctx.text(), dialog, source);
            },
        );
    }
    // Linux has no native selection menus. Snapshot the text before the menu takes focus.
    let menu_key = format!("selection:{key}");
    let area = t3_ui::context_menu(app, &menu_key, area, |menu| {
        let Selected { text, start } = app.get::<Selected>();
        let item = |(id, title): (&'static str, String)| {
            let thread = thread.clone();
            MenuItem::new(title).key(id).on_select(move |app, tx| {
                let Selected { text, start } = std::mem::take(app.get_mut::<Selected>());
                match start {
                    Some(start) if id == READ => read(app, tx, &thread, &start),
                    source => picked(app, tx, &thread, id, &text, dialog, source),
                }
            })
        };
        let menu = menu.item(item((COPY, t(app, "Copy", &[]))));
        let mut actions = actions(app, &thread, text);
        actions
            .extend(start.as_ref().filter(|_| read_aloud::enabled(app)).map(|_| read_action(app)));
        if actions.is_empty() {
            menu
        } else {
            menu.separator().items(actions.into_iter().map(item))
        }
    });
    let source = thread;
    area.on_secondary_press(move |app: &mut App, press, tx| {
        let Some(selection) = tx.text_selection() else { return };
        if selection.text.is_empty()
            || !selection.texts().iter().any(|part| part.path().contains(key))
        {
            return;
        }
        let start = start(app, &source, selection);
        *app.get_mut::<Selected>() = Selected { text: selection.text.to_string(), start };
        t3_ui::open_menu_at(app, tx, &menu_key, [press.x, press.y]);
    })
}

/// Only the host menu can choose an action. A web page supplies the selected words.
pub fn web_menu(
    app: &App,
    tx: &mut Tx,
    thread: ThreadRef,
    text: String,
    point: (f32, f32),
    dialog: Option<&'static str>,
) {
    let copy = PopupItem::new(COPY, t(app, "Copy", &[]));
    let menu = native(app, &thread, &text, None, PopupMenu::new().item(copy));
    tx.popup_menu(menu, point, move |app, id, tx| {
        if let Some(id) = id {
            picked(app, tx, &thread, id, &text, dialog, None);
        }
    });
}

/// A few words that name a passage: its start, on one line.
pub fn excerpt(passage: &str) -> String {
    const LONGEST: usize = 60;
    let words = passage.split_whitespace().collect::<Vec<_>>().join(" ");
    // A label is embedded in a Markdown reference. Only its body may contain arbitrary text.
    let words = words.replace('[', "(").replace(']', ")").replace('\\', "/");
    match words.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", words[..end].trim_end()),
        None => words,
    }
}

/// Quotes the selection in the next message.
pub fn cite_selection(app: &mut App, tx: &mut Tx) {
    let Some(selection) = tx.text_selection() else { return };
    let within = |pane: &ChatPane| {
        let first = selection.texts().first();
        pane.key().is_some_and(|key| first.is_some_and(|text| text.path().contains(key)))
    };
    let pane = ChatPane::SIDES.into_iter().find(within).unwrap_or(ChatPane::Main);
    if let Some(thread) = pane.thread(app).cloned()
        && !actions(app, &thread, &selection.text).is_empty()
    {
        let passage = selection.text.to_string();
        let quote = start(app, &thread, selection)
            .and_then(|start| citation(app, &thread, &start, &passage));
        cite(app, tx, thread, &passage, quote);
    }
}

fn citation(app: &App, thread: &ThreadRef, start: &Start, selected: &str) -> Option<Citation> {
    if !start.single_reply {
        return None;
    }
    let item = app.get::<Store>().detail(thread)?.item(&start.item)?;
    let ItemBody::AssistantMessage(message) = &item.body else { return None };
    let plain = t3_markdown::plain_text(&message.text);
    let flat = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = flat(selected);
    if text.is_empty() {
        return None;
    }
    // Selection offsets count the original bytes, including repeated spaces.
    // Locate the selection there before folding whitespace for the link.
    let whole = flat(&plain);
    let paragraph = start
        .passage
        .find(&message.text)
        .and_then(|at| message.text.get(..at))
        .map(|before| t3_markdown::plain_text(before).len())
        .unwrap_or_default();
    let hint = paragraph.saturating_add(start.passage.at);
    let hint = plain
        .match_indices(selected.trim())
        .map(|(at, _)| at)
        .min_by_key(|at| at.abs_diff(hint))
        .map(|at| {
            flat(&plain[..at]).len() + usize::from(plain[..at].ends_with(char::is_whitespace))
        })
        .unwrap_or(hint);
    let at = whole.match_indices(&text).map(|(at, _)| at).min_by_key(|at| at.abs_diff(hint))?;
    let before = &whole[..at];
    let after = whole[at..].strip_prefix(&text).unwrap_or_default();
    let mut prefix: String = before.chars().rev().take(32).collect();
    while prefix.encode_utf16().count() > 32 {
        prefix.pop();
    }
    let prefix = prefix.chars().rev().collect();
    let mut suffix = after.chars().take(32).collect::<String>();
    while suffix.encode_utf16().count() > 32 {
        suffix.pop();
    }
    Some(Citation {
        thread: thread.clone(),
        message: message.message_id.clone(),
        start: before.encode_utf16().count(),
        text,
        prefix,
        suffix,
        comment: String::new(),
    })
}

fn cite(app: &mut App, tx: &mut Tx, thread: ThreadRef, passage: &str, quote: Option<Citation>) {
    if app.get::<t3_store::Store>().thread(&thread).is_some_and(|it| it.is_provider_subagent()) {
        return;
    }
    if let Some(quote) = quote {
        app.emit(tx, Cite { target: thread, quote });
    } else {
        app.emit(tx, AddContext { thread, label: excerpt(passage), body: passage.to_owned() });
    }
    tx.clear_text_selection();
}

fn ask_in_side_chat(
    app: &mut App,
    tx: &mut Tx,
    source: ThreadRef,
    passage: &str,
    quote: Option<Citation>,
) {
    let target = std::rc::Rc::new(std::cell::OnceCell::<ThreadRef>::new());
    let made = target.clone();
    let parent = source.clone();
    let passage = passage.to_owned();
    let chat = t3_store::fork(app, tx, &source, None, true, None, move |app, tx, result| {
        if let Err(error) = result {
            let title = t(app, "Failed to start the side chat.", &[]);
            return t3_ui::toast(app, tx, Toast::error(title).description(error.to_string()));
        }
        if let Some(chat) = made.get().cloned() {
            app.emit(tx, OpenPanel { thread: parent, panel: Panel::Subagent(chat.clone()) });
            cite(app, tx, chat, &passage, quote);
        }
    });
    _ = target.set(chat);
}

#[test]
fn a_peer_selection_cannot_write_to_a_hidden_draft() {
    let mut app = App::default();
    t3_store::register(&mut app);
    let thread = ThreadRef { environment: "rack".into(), thread: "agent".into() };
    app.insert(t3_core::SideThread(Some(thread.clone())));
    t3_store::open_thread(&mut app, &thread);
    t3_store::read_via(&mut app, &thread, &"studio".into());
    assert!(actions(&app, &thread, "selected text").is_empty());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_preserves_escaped_message_ids() {
        for row in ["row:", "side-row:", "third-row:", "fourth-row:"] {
            let key = rune::path_segment(&format!("{row}a/🦀%2F"));
            assert_eq!(row_id(&key).as_deref(), Some("a/🦀%2F"));
        }
    }
}

//! What a guest wrote, on the message box until the owner sends or dismisses it. Sent ones then
//! show as normal messages with the guest's name.

use std::collections::VecDeque;

use rune::{Cx, El, Tx, col, row, text};
use serde::Deserialize;
use t3_composer_layer::{Action, Item as Row, Order};
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_store::Attachment;
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, Toast, font, toast};

use crate::{Guests, share};

#[derive(Deserialize)]
struct Message {
    id: String,
    text: String,
    #[serde(default)]
    attachments: Vec<Attachment>,
}

/// One row for all that the thread's guest wrote. A thread has one guest.
pub(crate) fn rows(app: &App, _: &mut Cx<App>, thread: &ThreadRef) -> Vec<Row> {
    let Some(share) = share(app, thread) else { return Vec::new() };
    let pending = share.messages.iter().filter(|message| message["status"] == "pending");
    let messages: Vec<Message> = pending.filter_map(|it| Message::deserialize(it).ok()).collect();
    if messages.is_empty() {
        return Vec::new();
    }
    let guest = share.guest_name.clone().unwrap_or_else(|| t(app, "Guest", &[]));
    let args = [("name", guest.as_str().into()), ("count", messages.len().into())];
    let (title, send) = match messages.len() {
        1 => ("{name} suggests a message", "Send"),
        2 => ("{name} suggests {count} messages", "Send both"),
        _ => ("{name} suggests {count} messages", "Send all"),
    };
    let several = messages.len() > 1;
    let busy = &app.get::<Guests>().busy;
    let waits = messages.iter().any(|message| busy.contains(&message.id));
    let waits = waits.then(|| t(app, "Sending...", &[]));
    let ids: VecDeque<String> = messages.iter().map(|message| message.id.clone()).collect();
    let action = |label: &str, sends: bool| {
        let (thread, ids) = (thread.clone(), ids.clone());
        Action::new(t(app, label, &[]), move |app, tx| {
            settle(app, tx, &thread, ids.clone(), sends);
        })
        .when_open()
        .disabled_because(waits.clone())
    };
    let lines = messages.iter().map(|it| words(app, thread, &guest, it, several));
    let body = col().w_full().gap(8.0).children(lines.collect::<Vec<_>>());
    let row =
        Row::new(format!("guest-{}", share.id), Order::Asks, Icon::User, t(app, title, &args))
            .body(body)
            .action(action("Dismiss", false).no_number())
            .action(action(send, true).main());
    vec![row]
}

/// One message, with a way to drop it alone while there are others.
fn words(app: &App, thread: &ThreadRef, guest: &str, message: &Message, several: bool) -> El {
    let c = &app.colors;
    let key = format!("guest-{}", message.id);
    let said = (!message.text.is_empty())
        .then(|| text(message.text.clone()).font(font::ROW).color(c.text).wrap().selectable(true));
    let files = t3_timeline_user::files(app, thread, &key, &message.attachments);
    let drop = several.then(|| {
        let (thread, id) = (thread.clone(), message.id.clone());
        let about = t3_prefs::t!(app, "Dismiss message from {guestName}", guestName = guest);
        Button::icon(Icon::X, about)
            .key(format!("{key}-dismiss"))
            .kind(ButtonKind::GhostMuted)
            .size(ButtonSize::Xs)
            .disabled(app.get::<Guests>().busy.contains(&message.id))
            .on_press(move |app, tx| settle(app, tx, &thread, [id.clone()].into(), false))
            .build(app)
    });
    row()
        .key(key)
        .w_full()
        .gap(8.0)
        .items_start()
        .child(col().grow(1.0).w(0.0).gap(6.0).children(files).children(said))
        .children(drop)
}

/// Sends or dismisses messages one after the other, so the agent gets them as they were written. It
/// stops at the first that fails, and the rest go on waiting.
fn settle(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    mut messages: VecDeque<String>,
    sends: bool,
) {
    let busy = &mut app.get_mut::<Guests>().busy;
    if messages.iter().any(|id| busy.contains(id)) {
        return;
    }
    let Some(id) = messages.pop_front() else { return };
    busy.insert(id.clone());
    let (of, settled) = (thread.clone(), id.clone());
    let done = move |app: &mut App, tx: &mut Tx, result: Result<(), t3_core::RpcError>| {
        app.get_mut::<Guests>().busy.remove(&settled);
        tx.animated();
        match result {
            Ok(()) => settle(app, tx, &of, messages, sends),
            Err(error) => {
                let title = t(app, "Failed to resolve guest message", &[]);
                toast(app, tx, Toast::error(title).description(error.to_string()));
            }
        }
    };
    if sends {
        t3_store::send_guest_message(app, tx, thread, &id, done);
    } else {
        t3_store::dismiss_guest_message(app, tx, thread, &id, done);
    }
}

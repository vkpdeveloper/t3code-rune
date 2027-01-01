//! A message made somewhere else than in the box, such as a note on a page. It goes by itself, and
//! what is being written stays.

use std::path::PathBuf;
use std::time::Duration;

use rune::Tx;
use serde_json::json;
use t3_core::{App, ThreadRef, intent};
use t3_prefs::t;
use t3_store::{NewMessage, new_id};
use t3_ui::{Toast, after, toast};

use super::{How, LIMIT, blocked, launches, mode, plain, send, truncated};
use crate::{compact, tokens};

const LOOK_AGAIN: Duration = Duration::from_millis(150);
/// How often to look for the file before it counts as refused.
const LOOKS: u32 = 20;

/// Context with a file, on its way to a thread.
#[derive(Clone)]
struct Apart {
    to: ThreadRef,
    label: String,
    body: String,
    file: PathBuf,
    /// Where the file uploads. No thread has this name, so it is in nobody's strip.
    uploads: ThreadRef,
}

/// Sends context and a file as a message of their own. Where that cannot be, they go into the box.
pub fn send_apart(
    app: &mut App,
    tx: &mut Tx,
    to: &ThreadRef,
    label: String,
    body: String,
    file: PathBuf,
) {
    let uploads = ThreadRef { thread: format!("apart-{}", new_id()).into(), ..to.clone() };
    let apart = Apart { to: to.clone(), label, body, file, uploads };
    // A thread that has not begun starts with everything that is in its box.
    if launches(app, to) {
        apart.write(app, tx);
        return send(app, tx, to, How::Default);
    }
    if crate::read_only(app, to) || t3_requests::waiting(app, to) || blocked(app, to).is_some() {
        return apart.write(app, tx);
    }
    t3_attachments::attach_files(app, tx, &apart.uploads, vec![apart.file.clone()]);
    wait(app, tx, apart, 0);
}

fn wait(app: &mut App, tx: &mut Tx, apart: Apart, looks: u32) {
    // It is looked at before it shows, and one that is refused goes away again.
    let is_missing = t3_attachments::count(app, &apart.uploads) == 0;
    if is_missing && looks >= LOOKS {
        let reason = t(app, "Could not attach the file", &[]);
        return apart.failed(app, tx, reason);
    }
    if is_missing || t3_attachments::block_reason(app, &apart.uploads).is_some() {
        return after(app, LOOK_AGAIN, move |app, tx| {
            tx.live_only();
            wait(app, tx, apart.clone(), looks + 1);
        });
    }
    let attachments = match t3_attachments::take(app, tx, &apart.uploads) {
        Ok(attachments) => attachments,
        Err(reason) => {
            t3_attachments::discard(app, tx, &apart.uploads);
            return apart.failed(app, tx, reason);
        }
    };
    let id = format!("note_{}", new_id());
    let record = json!({
        "version": 1, "kind": "note", "contextId": id, "label": apart.label,
        "payload": { "text": apart.body },
    });
    let choice = t3_model_picker::prepare_send(app, tx, &apart.to);
    let message = NewMessage {
        mode: mode(app, &apart.to, false),
        model_selection: Some(choice.model.clone()),
        attachments,
        context: Some(json!({ "version": 1, "records": [record] })),
        title_seed: Some(apart.label.clone()),
        ..NewMessage::text(tokens::context_link(&apart.label, "note", &id))
    };
    let to = apart.to.clone();
    t3_store::send_message(app, tx, &to, message, move |app, tx, result| match result {
        Ok(()) => t3_model_picker::sent(app, &apart.to, &choice),
        Err(error) => apart.failed(app, tx, error.to_string()),
    });
}

/// Sends words written somewhere else than in the box, such as on a tile of the overview, the way the
/// box sends them. What is in the box stays. `failed` hears why they did not go.
pub fn send_words(
    app: &mut App,
    tx: &mut Tx,
    to: &ThreadRef,
    words: &str,
    failed: impl FnOnce(&mut App, &mut Tx, String) + 'static,
) {
    let refused = if crate::read_only(app, to) || launches(app, to) || t3_requests::waiting(app, to)
    {
        Some(t(app, "Open the thread to answer", &[]))
    } else if words.encode_utf16().count() > LIMIT {
        Some(t(app, "The message is too long", &[]))
    } else {
        blocked(app, to)
    };
    if let Some(reason) = refused {
        return failed(app, tx, reason);
    }
    let choice = t3_model_picker::prepare_send(app, tx, to);
    let compacts = !compact::manual(words) && compact::tokens(app, to, None).is_some();
    let message = NewMessage {
        mode: mode(app, to, false),
        model_selection: Some(choice.model.clone()),
        title_seed: Some(truncated(&plain(words))),
        ..NewMessage::text(words)
    };
    let place = to.clone();
    compact::send(app, tx, to, message, compacts, move |app, tx, result| match result {
        Ok(()) => t3_model_picker::sent(app, &place, &choice),
        Err(error) => failed(app, tx, error.to_string()),
    });
}

impl Apart {
    /// Puts it into the box, to be sent from there.
    fn write(&self, app: &mut App, tx: &mut Tx) {
        let thread = self.to.clone();
        let paths = vec![self.file.clone()];
        app.emit(tx, intent::AttachFiles { thread: thread.clone(), paths });
        let (label, body) = (self.label.clone(), self.body.clone());
        app.emit(tx, intent::AddContext { thread, label, body });
    }

    fn failed(&self, app: &mut App, tx: &mut Tx, reason: String) {
        self.write(app, tx);
        let title = t(app, "Message not sent", &[]);
        toast(app, tx, Toast::error(title).description(reason));
    }
}

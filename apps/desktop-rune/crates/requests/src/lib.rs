//! Approvals, questions, secret and link requests.

mod answer;
mod approval;
mod approval_text;
mod children;
mod helpers;
mod link;
mod machines;
pub mod pasted;
mod question;
mod quick;
mod reply;
mod risk;
mod secret;
mod send;
mod source;
mod state;
mod words;

use rune::{Cx, El, Tx, col};
use t3_composer_layer::Item as Row;
use t3_core::{App, ThreadRef};
use t3_store::{DetailChanged, ItemBody, ShellChanged, Store};

use state::Requests;

pub use answer::{Asking, Step, takes_text};
pub use approval::{Choice, choices, detail as approval_detail, is_live, problem};
pub use approval_text::spelled_out;
pub use children::{WaitingChild, helper_requests, waiting_children};
pub use quick::{Asked, Quick, asked, press as press_quick};
pub use reply::{
    Reply, is_blank, just_replied, name_folder, paste_reply, reply_button, reply_field, reply_key,
    reply_keys, replying, send_reply, takes_speech, type_reply,
};
pub use send::{Answer, answer};
pub use state::waiting_items;
pub use words::{Voice, answer_text, answering, focus_answer, lend_voice, write_answer};

/// What someone typed for a request that went away before the agent got it. It belongs to the
/// thread's message now.
pub struct LeftOver {
    pub thread: ThreadRef,
    pub text: String,
}

pub fn register(app: &mut App) {
    app.insert(Requests::default());
    t3_composer_layer::provide(app, rows);
    app.on(words::accepted);
    app.on::<ShellChanged>(|app, _, _| state::shell_changed(app));
    app.on::<DetailChanged>(|app, tx, changed| {
        state::animate_news(app, tx, &changed.0);
        state::tidy(app, tx, &changed.0);
    });
}

/// Whether the agent is stopped until the person approves or answers something in this thread. A
/// message can be written meanwhile, and waits for the agent. Requests of subagents, secrets and
/// links do not count. Whether the message box writes the answer now is [`replying`].
pub fn waiting(app: &App, thread: &ThreadRef) -> bool {
    let detail = app.get::<Store>().detail(thread);
    detail.is_some_and(|detail| {
        !detail.pending_requests().is_empty() || !detail.pending_questions().is_empty()
    })
}

/// The rows on the message box for what waits for the person: approvals, questions, secrets,
/// machines to link, and the thread's helpers.
fn rows(app: &App, cx: &mut Cx<App>, thread: &ThreadRef) -> Vec<Row> {
    let detail = app.get::<Store>().detail(thread);
    let items = detail.map(state::waiting_items).unwrap_or_default();
    let others = items.iter().filter_map(|item| match &item.body {
        ItemBody::SecretRequest(request) => Some(secret::row_of(app, thread, item, request)),
        ItemBody::LinkRequest(request) => Some(link::row_of(app, thread, item, request)),
        _ => None,
    });
    let asked = question::item(app, cx, thread);
    let asks = approval::item(app, thread).into_iter().chain(asked);
    asks.chain(others).chain(helpers::row_of(app, thread)).collect()
}

/// Follows the requests of a thread and of its helpers while its message box is on screen. It has
/// nothing to show.
pub fn follow(cx: &mut Cx<App>, thread: &ThreadRef) -> El {
    // Rune would hand the focus of a field that goes away to its neighbour, such as Approve, and the
    // next Return would press it.
    cx.no_focus_rescue();
    let (opened, closed) = (thread.clone(), thread.clone());
    col()
        .key(format!("requests-{}-{}", thread.environment, thread.thread))
        .w_full()
        .on_mount(move |app: &mut App, _: &mut Tx| state::follow(app, &opened))
        .on_unmount(move |app: &mut App, tx: &mut Tx| state::unfollow(app, tx, &closed))
}

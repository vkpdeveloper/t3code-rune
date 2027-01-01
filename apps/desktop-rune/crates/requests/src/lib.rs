//! Approvals, questions, secret and link requests.

mod answer;
mod approval;
mod approval_text;
mod children;
mod link;
mod machines;
pub mod pasted;
mod question;
mod reply;
mod risk;
mod secret;
mod send;
mod source;
mod state;
mod words;

use std::sync::Arc;

use rune::{Cx, El, Transition, Tx, col};
use t3_core::{App, ThreadRef};
use t3_store::{DetailChanged, Item, ItemBody, ShellChanged, Store};
use t3_ui::{motion, separator};

use state::Requests;

pub use approval_text::spelled_out;
pub use children::{WaitingChild, waiting_children};
pub use reply::{
    Reply, is_blank, just_replied, name_folder, paste_reply, reply_button, reply_field, reply_key,
    reply_keys, replying, send_reply, takes_speech, type_reply,
};
pub use words::{Voice, answer_text, answering, focus_answer, lend_voice, write_answer};

/// What someone typed for a request that went away before the agent got it. It belongs to the
/// thread's message now.
pub struct LeftOver {
    pub thread: ThreadRef,
    pub text: String,
}

pub fn register(app: &mut App) {
    app.insert(Requests::default());
    app.on(words::accepted);
    t3_composer_layer::provide(app, rows);
    app.on::<ShellChanged>(|app, _, changed| state::shell_changed(app, &changed.0));
    app.on::<DetailChanged>(|app, tx, changed| {
        state::animate_news(app, tx, &changed.0);
        state::tidy(app, tx, &changed.0);
    });
}

/// What waits for approval and what is asked, as rows on the message box.
fn rows(app: &App, cx: &mut Cx<App>, thread: &ThreadRef) -> Vec<t3_composer_layer::Item> {
    approval::item(app, thread).into_iter().chain(question::item(app, cx, thread)).collect()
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

/// Draws a secret or link request, and nothing for any other item.
pub fn item_card(app: &App, thread: &ThreadRef, item: &Arc<Item>) -> Option<El> {
    let content = match &item.body {
        ItemBody::SecretRequest(request) => secret::view(app, thread, item, request),
        ItemBody::LinkRequest(request) => link::view(app, thread, item, request),
        _ => return None,
    };
    Some(content.key(format!("item-{}", item.id)))
}

/// Secrets and links the agent asks for, as the top of the composer's box, which they open by their
/// own height. It also follows the requests of the thread while it is on screen.
pub fn docked(app: &App, cx: &mut Cx<App>, thread: &ThreadRef) -> El {
    let cards = app.get::<Store>().detail(thread).map(state::waiting_items).unwrap_or_default();
    let cards = cards.iter().filter_map(|item| item_card(app, thread, item));
    let cards: Vec<El> =
        cards.map(|card| col().w_full().child(card).child(separator(app))).collect();
    let open = !cards.is_empty();
    let room = room(cx);
    let content = open.then(|| {
        let list = col().key("sections").w_full().max_h(room).scroll(rune::ScrollSpec::default());
        col()
            .key("docked")
            .w_full()
            .child(list.child(col().w_full().children(cards)))
            .transition(Transition::opacity())
    });
    let key = format!("requests-room-{}-{}", thread.environment, thread.thread);
    let content = motion::opening(app, cx, key, open, content);
    holder(cx, thread).child(content)
}

/// How tall the list gets before it scrolls. In a low window the buttons under a request matter
/// more than the messages above it, so there it may take almost all of the height.
fn room(cx: &Cx<App>) -> f32 {
    let height = cx.window_height();
    (height * 0.75).max((height - 88.0).min(480.0)).max(220.0)
}

fn holder(cx: &mut Cx<App>, thread: &ThreadRef) -> El {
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

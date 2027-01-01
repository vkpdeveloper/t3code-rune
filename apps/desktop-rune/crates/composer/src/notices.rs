//! What the message box has to say about the next message, as rows of the layer on it. What a row
//! says and does is in the file of its feature; here is their order, and the small ones.

use rune::Cx;
use t3_composer_layer::{Action, Item, Order};
use t3_core::{App, ThreadRef};
use t3_prefs::{now_ms, t, tr};
use t3_requests::pasted;
use t3_ui::{Icon, Tone};

use crate::{Composer, balance, clones, dictation, goal, offline, secrets, send, stop, workspace};

pub(crate) fn rows(app: &App, cx: &mut Cx<App>, thread: &ThreadRef) -> Vec<Item> {
    let answer = t3_requests::answering(app, thread);
    let has_content = !crate::is_empty(app, thread) || t3_attachments::count(app, thread) > 0;
    [
        offline::item(app, cx, thread),
        balance::item(app, thread),
        workspace::item(app, thread),
        clones::item(app, thread),
        stop::item(app, thread),
        pasted::item(app, &secrets::Message(thread.clone())),
        t3_branch::branch_notice(app, thread, has_content),
        held(app, thread),
        fresh(app, thread),
        fallback(app, thread),
        dictation::item(app, answer.as_ref().unwrap_or(thread)),
        goal::item(app, thread),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The row that says already why nothing can be sent.
pub(crate) fn blocker(app: &App, thread: &ThreadRef) -> Option<&'static str> {
    let handoff = app.get::<t3_store::Store>().thread(thread).and_then(|it| it.handoff.as_ref());
    if handoff.is_some_and(|it| matches!(&*it.state, "departing" | "departed")) {
        Some(t3_machines::MOVE_ROW)
    } else if send::is_offline(app, thread) {
        Some(offline::ROW)
    } else if workspace::blocked(app, thread) {
        Some(workspace::ROW)
    } else if clones::blocks(app, thread).is_some() {
        Some(clones::ROW)
    } else if secrets::blocks(app, thread).is_some() {
        Some(pasted::ROW)
    } else {
        None
    }
}

fn held(app: &App, thread: &ThreadRef) -> Option<Item> {
    app.get::<Composer>().held.get(thread)?;
    let of = thread.clone();
    let cancel = Action::new(t(app, "Cancel", &[]), move |app, tx| {
        app.get_mut::<Composer>().held.remove(&of);
        tx.animated();
    });
    let title = t(app, "Sending when the attachments are ready", &[]);
    Some(
        Item::new("held", Order::Stops, Icon::Paperclip, title)
            .detail(t(app, "Edit or press Esc to cancel", &[]))
            .action(cancel),
    )
}

fn fresh(app: &App, thread: &ThreadRef) -> Option<Item> {
    app.get::<Composer>().drafts.get(thread).filter(|draft| draft.fresh)?;
    let of = thread.clone();
    let keep = Action::new(t(app, "Keep the current session", &[]), move |app, tx| {
        app.get_mut::<Composer>().draft_mut(&of).fresh = false;
        tx.animated();
    });
    let title = t(app, "Your next message starts a fresh session", &[]);
    Some(
        Item::new("fresh", Order::Stops, Icon::Eraser, title)
            .short(t(app, "a fresh session", &[]))
            .detail(t(app, "The agent won't see earlier messages in this thread.", &[]))
            .action(keep),
    )
}

/// Another model takes over while the chosen one is out of usage.
fn fallback(app: &App, thread: &ThreadRef) -> Option<Item> {
    let it = t3_model_picker::fallback(app, thread)?;
    let allowance = (it.default.instance_id.clone(), it.resets_at);
    if app.get::<Composer>().quiet_fallback.as_ref() == Some(&allowance) {
        return None;
    }
    let title = t!(app, "Using {model}", model = it.model);
    let detail = match it.resets_at {
        Some(at) => t!(
            app,
            "{provider} is out of usage · resets {time}",
            provider = it.provider,
            time = tr(app).upcoming(at, now_ms())
        ),
        None => t!(app, "{provider} is out of usage", provider = it.provider),
    };
    let (default, of, shown) = (it.default, thread.clone(), thread.clone());
    let back = Action::new(t!(app, "Use {model}", model = it.default_model), move |app, tx| {
        let (instance, model) = (&default.instance_id, &default.model);
        t3_model_picker::pick_model(app, tx, &of, instance, model, false);
        crate::focus(app, tx, &of);
        tx.animated();
    });
    Some(
        Item::new("fallback", Order::Stops, Icon::Gauge, title)
            .tone(Tone::Neutral)
            .short(t(app, "another model", &[]))
            .detail(detail)
            .action(back)
            .close(move |app, tx| {
                app.get_mut::<Composer>().quiet_fallback = Some(allowance.clone());
                crate::focus(app, tx, &shown);
                tx.animated();
            }),
    )
}

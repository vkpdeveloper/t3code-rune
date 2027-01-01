//! The helpers that wait for the person, each with its reason and what answers it.

use rune::{Cx, El, Tx, col, el, row, text};
use t3_core::App;
use t3_prefs::t;
use t3_store::{DetailState, Store};
use t3_ui::{busy, font, separator};

use super::{Helper, TINY, View, peek, short_status};
use crate::{clock, problem};

/// Empty when nobody waits.
pub(super) fn list(view: &View, cx: &Cx<App>) -> Option<El> {
    let c = &view.app.colors;
    let mut helpers = view.helpers();
    helpers.retain(|helper| helper.agent.is_some_and(|agent| agent.is_stuck()));
    // Who waits longest comes first, and nobody moves when another one joins.
    helpers.sort_by_key(|helper| helper.thread.map(|thread| thread.waiting_since()));
    let room = (cx.window_height() * 0.6).max(320.0);
    let mut parts = Vec::new();
    for helper in &helpers {
        if !parts.is_empty() {
            parts.push(separator(view.app));
        }
        parts.push(one(view, helper, room));
    }
    let card = || {
        col()
            .key("subagents-stuck")
            .w_full()
            .radius(12.0)
            .fill(c.composer)
            .border(1.0, c.composer_border)
            .children(parts)
    };
    (!helpers.is_empty()).then(|| row().w_full().px(10.0).pb(10.0).child(card()))
}

fn one(view: &View, helper: &Helper, room: f32) -> El {
    let app = view.app;
    let c = &app.colors;
    let (parent, key) = (view.parent.clone(), helper.key.clone());
    let name = row()
        .key("name")
        .role("button")
        .label(helper.title.clone())
        .min_w(0.0)
        .shrink()
        .radius(4.0)
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, 1.0, c.focus)
        .hover_group()
        .on_press(move |app: &mut App, tx: &mut Tx| peek::show(app, tx, &parent, &key))
        .child(text(helper.title.clone()).font(font::ROW_MEDIUM).color(c.text_strong).truncate());
    let boss = helper.boss.as_ref().map(|boss| {
        let words = t(app, "for {title}", &[("title", boss.into())]);
        text(words).font(font::SMALL).color(c.text_faint).truncate().shrink().min_w(0.0)
    });
    let since = helper.thread.map(|thread| thread.waiting_since());
    let since = clock::elapsed(app, since, None, true, true);
    let head = row()
        .w_full()
        .px(16.0)
        .gap(8.0)
        .items_center()
        .child(name)
        .children(boss)
        .child(el().grow(1.0))
        .children(since.map(|since| text(since).font(TINY).color(c.text_faint)));
    col()
        .key(format!("stuck-{}", helper.key))
        .role("group")
        .label(helper.title.clone())
        .w_full()
        .pt(10.0)
        .pb(12.0)
        .gap(6.0)
        .child(head)
        .child(answer(view, helper, room))
}

/// Why a helper waits, and what answers it.
pub(super) fn answer(view: &View, helper: &Helper, room: f32) -> El {
    let app = view.app;
    let Some(child) = &helper.child else { return el() };
    if helper.agent.is_some_and(|agent| agent.limited) {
        let why = text(t(app, "Usage limit reached.", &[])).font(font::ROW).color(app.colors.text);
        let recovery = problem::helper_recovery(app, child);
        return col().w_full().px(16.0).child(why).child(recovery);
    }
    if let Some(requests) = t3_requests::helper_requests(app, child, room) {
        return requests;
    }
    // Its conversation is still on the way, or it waits for something only its own page shows.
    let detail = app.get::<Store>().detail(child);
    let line = row().w_full().px(16.0);
    match detail.map(|detail| (&detail.state, detail.is_loaded())) {
        Some((DetailState::Failed(reason), false)) => {
            line.child(text(reason.clone()).font(font::ROW).color(app.colors.error).wrap())
        }
        Some((_, true)) => {
            let words = short_status(app, helper.status);
            line.child(text(words).font(font::ROW).color(app.colors.text_muted))
        }
        _ => line.child(busy(app, t(app, "Loading\u{2026}", &[]))),
    }
}

//! One helper in place of the tree: its latest messages and steps as they come. The arrows go to
//! the next helper, and Escape goes back.

use rune::{Cx, El, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_store::{DetailState, Id, Item, ItemBody, Store, ThreadDetail, Visibility};
use t3_ui::{Button, ButtonKind, ButtonSize, Empty, Icon, busy, close_hover_card, font, separator};

use super::follow::{self, Teams};
use super::{
    Helper, TINY, View, avatar, for_thread, names, panel_key, read_only_words, short_status, stop,
    stuck,
};
use crate::{subagent, text as plain};

/// How many messages and steps show. All of them are one press away.
const LATEST: usize = 30;

pub(super) fn show(app: &mut App, tx: &mut Tx, parent: &ThreadRef, key: &str) {
    close_hover_card(app);
    app.get_mut::<Teams>().peeked.insert(parent.clone(), key.to_owned());
    tx.focus_when_shown(panel_key(parent), false);
    tx.animated();
}

/// Back to the tree, on the helper that was on show.
fn leave(app: &mut App, tx: &mut Tx, parent: &ThreadRef, by_key: bool) {
    let Some(key) = app.get_mut::<Teams>().peeked.remove(parent) else { return };
    tx.focus_when_shown(format!("{key}-trigger"), by_key);
    tx.animated();
}

/// The place `by` steps away from `at`, where there is one.
fn beside(at: usize, by: isize, count: usize) -> Option<usize> {
    at.checked_add_signed(by).filter(|next| *next < count)
}

fn step(app: &mut App, tx: &mut Tx, parent: &ThreadRef, by: isize) {
    let next = {
        let Some(peeked) = app.get::<Teams>().peeked.get(parent) else { return };
        let overview = for_thread(app.get::<Store>(), parent);
        let helpers = View::new(app, parent, &[], &overview, 0.0).helpers();
        let at = helpers.iter().position(|helper| helper.key == *peeked);
        let next = at.and_then(|at| beside(at, by, helpers.len()));
        next.map(|next| helpers[next].key.clone())
    };
    if let Some(next) = next {
        show(app, tx, parent, &next);
    }
}

pub(super) fn keys(app: &mut App, tx: &mut Tx, parent: &ThreadRef, event: &KeyEvent) -> bool {
    let mods = event.mods;
    let plain = !(mods.cmd || mods.ctrl || mods.alt || mods.logo || mods.shift);
    if !plain || tx.text_focused() || !app.get::<Teams>().peeked.contains_key(parent) {
        return false;
    }
    match event.key {
        Key::Escape => leave(app, tx, parent, true),
        Key::Up => step(app, tx, parent, -1),
        Key::Down => step(app, tx, parent, 1),
        _ => return false,
    }
    true
}

/// None while the panel shows the tree.
pub(super) fn view(view: &View, cx: &mut Cx<App>) -> Option<El> {
    let app = view.app;
    let peeked = app.get::<Teams>().peeked.get(view.parent)?;
    let helpers = view.helpers();
    let at = helpers.iter().position(|helper| helper.key == *peeked)?;
    let helper = &helpers[at];
    let body = match &helper.child {
        Some(child) => conversation(view, cx, helper, child),
        None => col().w_full().children(reported(view, cx, helper)),
    };
    // Keyed by helper, so each opens at its end.
    let body = col()
        .key(format!("peek-scroll-{}", helper.key))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        .child(col().w_full().px(16.0).py(12.0).child(body));
    let whole = col()
        .key("subagents-peek")
        .role("group")
        .label(helper.title.clone())
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(head(view, helper, at, helpers.len()))
        .child(separator(app))
        .child(body)
        .children(foot(view, cx, helper));
    Some(whole)
}

fn head(view: &View, helper: &Helper, at: usize, count: usize) -> El {
    let app = view.app;
    let c = &app.colors;
    let button = |glyph, label: &str, key: &str| {
        let label = t(app, label, &[]);
        Button::icon(glyph, label.clone())
            .key(format!("peek-{key}"))
            .kind(ButtonKind::GhostMuted)
            .size(ButtonSize::Xs)
            .tooltip(label)
    };
    let arrow = |glyph, label: &str, key: &str, by: isize| {
        let parent = view.parent.clone();
        button(glyph, label, key)
            .disabled(beside(at, by, count).is_none())
            .on_press(move |app, tx| step(app, tx, &parent, by))
            .build(app)
    };
    let parent = view.parent.clone();
    let back = button(Icon::ArrowLeft, "Back to subagents", "back")
        .on_press(move |app, tx| leave(app, tx, &parent, false));
    let open = helper.child.clone().map(|child| {
        let parent = view.parent.clone();
        Button::new(t(app, "Open", &[]))
            .key("peek-open")
            .size(ButtonSize::Xs)
            .on_press(move |app, tx| subagent::open(app, tx, &parent, &child))
            .build(app)
    });
    let stop =
        helper.agent.and_then(|agent| stop::button(app, view.parent, agent, "peek", &helper.title));

    let model = helper.model.map(|it| names::model(app, helper.environment, helper.instance, it));
    let on = helper
        .remote
        .map(|remote| t(app, "on {environment}", &[("environment", (&remote.label).into())]));
    let state = if helper.agent.is_some_and(|agent| agent.limited) {
        view.words(helper).0
    } else {
        short_status(app, helper.status)
    };
    // The model is cut before the state is.
    let facts = [Some(state), helper.spent(app, true), on, model];
    let facts: Vec<String> = facts.into_iter().flatten().collect();
    let words = col()
        .grow(1.0)
        .w(0.0)
        .child(text(helper.title.clone()).font(font::ROW_MEDIUM).color(c.text).truncate())
        .child(text(facts.join(" \u{b7} ")).font(TINY).color(c.text_muted).truncate());
    row()
        .w_full()
        .h(48.0)
        .pl(8.0)
        .pr(8.0)
        .gap(6.0)
        .items_center()
        .child(back.build(app))
        .child(avatar(app, helper.environment, helper.instance, helper.driver, helper.status))
        .child(words)
        .children(stop)
        .child(arrow(Icon::ChevronUp, "Previous subagent", "previous", -1))
        .child(arrow(Icon::ChevronDown, "Next subagent", "next", 1))
        .children(open)
}

/// What answers it, or why nothing here can.
fn foot(view: &View, cx: &Cx<App>, helper: &Helper) -> Option<El> {
    let app = view.app;
    let content = if helper.is_read_only(app) {
        let words = read_only_words(app, helper);
        row()
            .w_full()
            .px(16.0)
            .child(text(words).font(font::SMALL).color(app.colors.text_muted).wrap())
    } else if helper.agent.is_some_and(|agent| agent.is_stuck()) {
        let room = (cx.window_height() * 0.5).max(260.0);
        let answer = stuck::answer(view, helper, room);
        col().key("peek-answer").w_full().max_h(room).scroll(ScrollSpec::default()).child(answer)
    } else {
        return None;
    };
    Some(col().w_full().child(separator(app)).child(col().w_full().py(12.0).child(content)))
}

fn conversation(view: &View, cx: &mut Cx<App>, helper: &Helper, child: &ThreadRef) -> El {
    let app = view.app;
    let detail = app.get::<Store>().detail(child);
    let content = match detail.map(|detail| (&detail.state, detail.is_loaded())) {
        Some((_, true)) => latest(app, cx, child, detail.expect("it is loaded"), helper.active),
        Some((DetailState::Failed(reason), _)) => {
            let (parent, retried) = (view.parent.clone(), child.clone());
            let retry =
                Button::new(t(app, "Retry", &[])).key("peek-retry").on_press(move |app, tx| {
                    follow::close(app, &retried);
                    follow::open(app, &parent, &retried);
                    tx.animated();
                });
            let title = t(app, "Could not load subagents", &[]);
            let empty = Empty::new(title).description(reason.clone()).compact().action(retry);
            vec![empty.build(app)]
        }
        _ => {
            vec![row().w_full().justify_center().child(busy(app, t(app, "Loading\u{2026}", &[])))]
        }
    };
    let (opens, closes, parent) = (child.clone(), child.clone(), view.parent.clone());
    col()
        .key(format!("peek-{}-{}", child.environment, child.thread))
        .w_full()
        .gap(10.0)
        .on_mount(move |app: &mut App, tx: &mut Tx| {
            follow::open(app, &parent, &opens);
            tx.instant();
        })
        .on_unmount(move |app: &mut App, _: &mut Tx| follow::close(app, &closes))
        .children(content)
}

/// Whether a peek shows an item. What still waits for an answer stands below the conversation.
fn is_shown(item: &Item) -> bool {
    match &item.body {
        ItemBody::UserMessage(_) => true,
        ItemBody::AssistantMessage(message) => !message.text.trim().is_empty(),
        ItemBody::ApprovalRequest(_) | ItemBody::UserInputRequest(_) => !item.status.is_active(),
        _ if t3_timeline_work::is_work(item) => t3_timeline_work::is_shown(item),
        _ => crate::owns(item) && crate::is_shown(item),
    }
}

fn latest(
    app: &App,
    cx: &mut Cx<App>,
    child: &ThreadRef,
    detail: &ThreadDetail,
    active: bool,
) -> Vec<El> {
    let own = detail.rows().iter().filter(|row| row.visibility == Visibility::Local);
    let mut items: Vec<_> = own
        .rev()
        .filter_map(|row| detail.item(&row.item))
        .filter(|item| is_shown(item))
        .take(LATEST)
        .collect();
    items.reverse();
    let mut shown = Vec::new();
    let mut steps: Vec<Id> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if t3_timeline_work::is_work(item) && !crate::owns(item) {
            steps.push(item.id.clone());
            let more = items.get(index + 1);
            if more.is_none_or(|next| !t3_timeline_work::is_work(next) || crate::owns(next)) {
                let at_it = active && more.is_none();
                shown.push(t3_timeline_work::group(app, cx, child, &steps, at_it));
                steps.clear();
            }
            continue;
        }
        shown.push(match &item.body {
            ItemBody::UserMessage(message) => asked(app, &message.text),
            ItemBody::AssistantMessage(message) => {
                let key = format!("peek-{}", item.id);
                let streaming = item.is_streaming();
                t3_markdown::markdown(app, cx, &key, &message.text, streaming, Some(child))
            }
            _ => crate::item_row(app, cx, child, item),
        });
    }
    if shown.is_empty() {
        let words = t(app, "Nothing yet", &[]);
        shown.push(text(words).font(font::ROW).color(app.colors.text_muted));
    }
    shown
}

/// A helper without a conversation here: what it was asked, and what it says for itself.
fn reported(view: &View, cx: &mut Cx<App>, helper: &Helper) -> Vec<El> {
    let app = view.app;
    let prompt = helper.prompt.filter(|prompt| !prompt.trim().is_empty());
    let report = helper.report.map(|report| {
        let key = format!("peek-{}", helper.key);
        t3_markdown::markdown(app, cx, &key, report, false, Some(view.parent))
    });
    let words = report.unwrap_or_else(|| {
        let (words, ink) = view.words(helper);
        text(words).font(font::ROW).color(ink).wrap()
    });
    prompt
        .map(|prompt| asked(app, prompt))
        .into_iter()
        .chain([el().pt(10.0).child(words)])
        .collect()
}

/// A message to the helper. Most are long orders from another agent, so only the start shows.
fn asked(app: &App, words: &str) -> El {
    let c = &app.colors;
    let words = plain::cut(words.trim(), 600, "\u{2026}");
    let bubble = row()
        .shrink()
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .radius(12.0)
        .fill(c.raised)
        .child(text(words).font(font::ROW).color(c.text).wrap().max_lines(6));
    row().w_full().pl(36.0).justify_end().child(bubble)
}

#[cfg(test)]
mod tests {
    use super::beside;

    #[test]
    fn the_arrows_stop_at_both_ends() {
        assert_eq!(beside(0, -1, 3), None);
        assert_eq!(beside(0, 1, 3), Some(1));
        assert_eq!(beside(2, 1, 3), None);
    }
}

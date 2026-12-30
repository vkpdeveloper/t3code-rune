//! The timeline's slot: the list, the button back to its end, and what shows without any rows.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rune::{Cx, El, GrowthSpec, ScrollSpec, Tx, VisibleRows, col, el, row};
use rune_kit::ScrollBar;
use t3_core::{App, ChatPane, Route, ThreadRef};
use t3_prefs::client::{self, ChatWidth, HtmlPreviewWidth};
use t3_prefs::t;
use t3_settings_appearance::library::themed;
use t3_settings_system::read_aloud;
use t3_store::{DetailState, Item, ItemBody, Store};
use t3_ui::{Button, ButtonKind, ButtonSize, Empty, Icon, motion};

use crate::agent_notice;
use crate::derive::RowKind;
use crate::minimap;
use crate::place;
use crate::rows::{self, list_row};
use crate::select;
use crate::state::{Laid, Timeline, laid, row_key, rows_key, viewport_key};

fn frame(app: &App, thread: &ThreadRef) -> &'static str {
    match ChatPane::of(app, thread) {
        ChatPane::Main => "timeline",
        ChatPane::Side => "side-timeline",
    }
}
/// Space beside the conversation in a narrow window.
const SIDE: f32 = 20.0;
/// The find bar with the space above it.
const FIND_BAR: f32 = 52.0;

pub fn timeline(app: &App, cx: &mut Cx<App>) -> El {
    match &app.route {
        Route::Home if t3_onboarding::shows_home(app) => t3_onboarding::home(app, cx),
        Route::Home => match t3_composer::current(app) {
            Some(thread) => agent_notice::notice(app, cx, &thread),
            None => el(),
        },
        Route::Thread(thread) => themed(app, cx, |cx| conversation(app, cx, thread)),
        _ => el(),
    }
}

pub(crate) fn conversation(app: &App, cx: &mut Cx<App>, thread: &ThreadRef) -> El {
    let sync = crate::sync::line(app, cx, thread);
    let Some(laid) = laid(app, thread) else {
        let detail = app.get::<Store>().detail(thread);
        return match detail.map(|detail| &detail.state) {
            Some(DetailState::Failed(reason)) => failed(app, thread, reason),
            _ => loading(app, sync),
        };
    };
    if laid.rows.is_empty() && laid.lead.is_none() && !t3_guest_share::is_waiting(app, thread) {
        if sync.is_some() {
            return loading(app, sync);
        }
        let empty = Empty::new(t(app, "No messages yet", &[]))
            .description(t(app, "Send a message to start the conversation.", &[]))
            .icon(Icon::MessageSquare)
            .build(app);
        let notice = agent_notice::notice(app, cx, thread);
        let empty = col().w_full().grow(1.0).center().child(empty);
        let status = t3_timeline_cards::thread_status(app, thread).map(|line| {
            let width = lane(app);
            let content = col().w_full();
            let content = if width.is_finite() { content.max_w(width) } else { content };
            col().w_full().items_center().px(SIDE).pb(28.0).child(content.child(line))
        });
        return col().w_full().h_full().child(notice).child(empty).children(status);
    }
    let lane = lane(app);
    let size = cx.layout_size(frame(app, thread));
    let minimap =
        size.and_then(|size| minimap::minimap(app, cx, thread, &laid, size, lane + 2.0 * SIDE));
    let find_room = col()
        .key("find-room")
        .w_full()
        .animated_height_auto(t3_thread_find::is_open(app, thread), motion::LAYOUT)
        .child(el().w_full().h(FIND_BAR));
    let notice = agent_notice::notice(app, cx, thread);
    let list = list(app, cx, thread, &laid, lane, size.unwrap_or_default(), sync);
    let conversation = el()
        .key(frame(app, thread))
        .w_full()
        .h_full()
        .child(col().w_full().h_full().child(find_room).child(notice).child(list))
        .children(minimap)
        .children(jump_button(app, thread));
    if app.get::<Store>().has_preview(thread) {
        conversation.inert().instant_changes()
    } else {
        conversation
    }
}

/// The most the chat takes of the window's width.
fn lane(app: &App) -> f32 {
    match client::settings(app).chat_width {
        ChatWidth::Comfortable => 736.0,
        ChatWidth::Wide => 1152.0,
        ChatWidth::Full => f32::INFINITY,
    }
}

/// A page as wide as the setting has it, centred on the chat.
pub fn widened(app: &App, cx: &Cx<App>, thread: &ThreadRef, page: El) -> El {
    let most = match client::settings(app).html_preview_width {
        HtmlPreviewWidth::Chat => 0.0,
        HtmlPreviewWidth::Wide => 1152.0,
        HtmlPreviewWidth::Full => f32::INFINITY,
    };
    let room = cx.layout_size(frame(app, thread)).map_or(0.0, |[width, _]| width - 2.0 * SIDE);
    let (chat, width) = (room.min(lane(app)), room.min(most));
    let page = el().px(4.0).child(page);
    if width <= chat {
        return page.w_full();
    }
    el().w_full().child(page.w(width).ml((chat - width) / 2.0))
}

fn failed(app: &App, thread: &ThreadRef, reason: &str) -> El {
    let thread = thread.clone();
    let title = t(app, "Could not load this thread", &[]);
    let error = t3_ui::error_state(app, title, reason, move |app, tx| {
        t3_store::close_thread(app, &thread);
        t3_store::open_thread(app, &thread);
        place::refresh(app, tx, ChatPane::of(app, &thread));
    });
    col().w_full().h_full().center().child(error)
}

fn content(width: f32) -> El {
    if width.is_finite() { col().w_full().max_w(width) } else { col().w_full() }
}

fn loading(app: &App, sync: Option<El>) -> El {
    let Some(line) = sync else { return el() };
    col()
        .w_full()
        .h_full()
        .items_center()
        .justify_end()
        .px(SIDE)
        .pb(28.0)
        .child(content(lane(app)).child(line))
}

fn list(
    app: &App,
    cx: &mut Cx<App>,
    thread: &ThreadRef,
    laid: &Rc<Laid>,
    lane: f32,
    size: [f32; 2],
    sync: Option<El>,
) -> El {
    let pane = ChatPane::of(app, thread);
    tick(app, cx, laid, pane);
    let timeline = pane.get::<Timeline>(app);
    // The rows on screen are drawn here, and the list takes them, for two reasons. A row that opens
    // a popup hands it to the window while the window is put together, which is before the list
    // draws its rows. And a row that reads its own size, such as a page or a diagram, is drawn again
    // when that size changes only if it reads it from this `cx`. What `late` reads is forgotten.
    let on_screen = timeline.visible.start.min(laid.len())..timeline.visible.end.min(laid.len());
    let ready: HashMap<usize, El> =
        on_screen.map(|index| (index, list_row(app, cx, thread, laid, index))).collect();
    let ready = RefCell::new(ready);
    let late = RefCell::new(cx.retype::<App>());

    let keys = {
        let laid = Rc::clone(laid);
        move |_: &App, index: usize, emit: &mut dyn FnMut(&str)| match laid.row(index) {
            Some(row) => emit(&row_key(pane, &row.key)),
            None => emit("lead"),
        }
    };
    let build = {
        let (laid, thread) = (Rc::clone(laid), thread.clone());
        move |app: &App, index: usize| {
            let ready = ready.borrow_mut().remove(&index);
            ready.unwrap_or_else(|| list_row(app, &mut late.borrow_mut(), &thread, &laid, index))
        }
    };
    let estimates = {
        let (laid, thread) = (Rc::clone(laid), thread.clone());
        move |app: &App, index: usize| {
            let row = laid.row(index);
            row.map_or(40.0, |row| rows::estimate(app, &thread, row, laid.row(index + 1)))
        }
    };
    let visible = {
        let (laid, thread) = (Rc::clone(laid), thread.clone());
        move |app: &mut App, seen: VisibleRows| {
            let first = seen.overlapping.clone().find_map(|index| {
                let row = laid.row(index)?;
                row.item().or(match &row.kind {
                    RowKind::Group { items, .. } => items.first(),
                    _ => None,
                })
            });
            if let Some(first) = first {
                t3_thread_find::set_viewport(app, &thread, first);
            }
            let rail_lane = lane + 2.0 * SIDE;
            let before_steps = minimap::steps(app, pane, &laid, size, rail_lane);
            let prev_visible = pane.get::<Timeline>(app).visible.clone();
            let had_working = has_working_row(&laid, &prev_visible);
            let entered_sized = seen.overlapping.clone().any(|index| {
                !prev_visible.contains(&index) && reads_own_size(app, &thread, &laid, index)
            });
            let timeline = pane.get_mut::<Timeline>(app);
            timeline.visible = seen.overlapping;
            timeline.whole = seen.fully_visible;
            let has_working = has_working_row(&laid, &timeline.visible);
            let sync = minimap::sync_visible(app, pane, &laid, size, rail_lane);
            matches!(sync, minimap::SyncState::NeedsRebuild)
                || before_steps != sync.steps()
                || (!had_working && has_working)
                || entered_sized
        }
    };
    let rows = col()
        .key(rows_key(pane))
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows_key_with(laid.len(), 60.0, keys, build)
        .virtual_rows_version(laid.version)
        .virtual_row_estimates(estimates)
        .virtual_row_estimates_version(laid.version)
        .on_visible_rows_detail(visible)
        .selection_group(true);
    let rows = select::area(app, rows, thread, rows_key(pane), None);
    let stopping = t3_composer::is_stopping(app, thread);
    let now = t3_timeline_cards::now(app, thread, stopping, t3_composer::stop_background);
    let lane = content(lane);
    let page = col().w_full().items_center().px(SIDE).pt(16.0).pb(28.0).child(
        lane.child(rows)
            .children(now)
            .children(t3_guest_share::waiting(app, thread))
            .children(sync),
    );
    // A split's other half already has a focusable background. A second one
    // here would intercept clicks on messages before the half can activate.
    let viewport = col().key(viewport_key(thread));
    let viewport = if t3_core::Split::thread(app) == Some(thread) {
        viewport
    } else {
        viewport
            .role("region")
            .label(t(app, "Conversation", &[]))
            .landmark_entry()
            .focusable(true)
            .keyboard_focus_only()
            .tab_index(-1)
            .focus_ring(1.5, -1.5, app.colors.focus)
    };
    let viewport = viewport
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::stick_bottom())
        .scroll_margin(44.0)
        .on_scroll_tail_gap_if(64.0, move |app: &mut App, far| {
            std::mem::replace(&mut pane.get_mut::<Timeline>(app).far, far) != far
        })
        .on_near_top_if(600.0, move |app: &mut App, near| on_near_top(app, pane, near))
        .child(page)
        .on_unmount({
            let thread = thread.clone();
            move |app: &mut App, _: &mut Tx| read_aloud::leave_thread(app, &thread)
        })
        .scroll_bar(&app.kit);
    read_aloud::watch_scroll(app, thread, viewport)
}

/// Updates top-proximity state and requests older history only on a `false -> true` transition.
/// Returns `true` only if a new history fetch started and changed visible state.
fn on_near_top(app: &mut App, pane: ChatPane, near: bool) -> bool {
    let prev = std::mem::replace(&mut pane.get_mut::<Timeline>(app).near_top, near);
    if prev == near {
        return false;
    }
    near && place::load_older_if_near(app, pane)
}

fn has_working_row(laid: &Laid, visible: &std::ops::Range<usize>) -> bool {
    visible
        .clone()
        .filter_map(|index| laid.row(index))
        .any(|row| matches!(row.kind, RowKind::Working { since: Some(_), .. }))
}

/// Whether `index` can read its own layout size through `cx` (pages, tool apps, Mermaid diagrams)
/// and therefore needs one view pass on the window's `cx` when it enters the viewport.
fn reads_own_size(app: &App, thread: &ThreadRef, laid: &Laid, index: usize) -> bool {
    let Some(row) = laid.row(index) else { return false };
    let Some(detail) = app.get::<Store>().timeline(thread) else { return false };
    match &row.kind {
        RowKind::Card { item } | RowKind::Work { item } | RowKind::Assistant { item, .. } => {
            detail.item(item).is_some_and(|item| item_reads_own_size(item))
        }
        _ => false,
    }
}

fn item_reads_own_size(item: &Item) -> bool {
    let text = match &item.body {
        ItemBody::AssistantMessage(message) => &message.text,
        ItemBody::ProposedPlan(plan) => &plan.markdown,
        _ => return t3_timeline_cards::is_page(item),
    };
    let has =
        |word: &[u8]| text.as_bytes().windows(word.len()).any(|w| w.eq_ignore_ascii_case(word));
    (text.contains("```") || text.contains("~~~") || has(b"<pre")) && has(b"mermaid")
}

/// Draws again when the running time reads differently, while it is on screen.
fn tick(app: &App, cx: &Cx<App>, laid: &Laid, pane: ChatPane) {
    let visible = pane.get::<Timeline>(app).visible.clone();
    let since = visible.filter_map(|index| laid.row(index)).find_map(|row| match row.kind {
        RowKind::Working { since, .. } => since,
        _ => None,
    });
    if let Some(since) = since {
        cx.wake_at_unix(rows::next_tick(since));
    }
}

fn jump_button(app: &App, thread: &ThreadRef) -> Option<El> {
    let pane = ChatPane::of(app, thread);
    let finding = t3_thread_find::query(app, thread).is_some();
    let shown = pane.get::<Timeline>(app).far && !finding;
    let button = shown.then(|| {
        let button = Button::icon(Icon::ArrowDown, t(app, "Scroll to end", &[]))
            .key("scroll-to-end")
            .kind(ButtonKind::Secondary)
            .size(ButtonSize::Md)
            .tooltip_side(rune::Side::Top)
            .pill()
            .on_press(move |app, tx| place::jump_to_end(app, tx, pane))
            .build(app);
        row().key("jump").transition(motion::popup(0.5, 1.0)).child(button)
    });
    let line = row().pin(Some(0.0), None, Some(0.0), Some(12.0)).justify_center();
    Some(line.children(button))
}

#[cfg(test)]
mod tests {
    use t3_core::intent::Navigate;
    use t3_store::fixtures;

    use super::*;

    #[test]
    fn on_near_top_only_rebuilds_when_a_history_load_actually_starts() {
        let mut app = App::default();
        t3_store::register(&mut app);
        t3_ui::register(&mut app);
        t3_timeline_cards::register(&mut app);
        crate::register(&mut app);
        let thread = fixtures::fill(&mut app).long;
        app.emit(&mut Tx::default(), Navigate(Route::Thread(thread)));

        // No older history to fetch: entering near-top updates state without a root rebuild.
        assert!(!on_near_top(&mut app, ChatPane::Main, true));
        assert!(ChatPane::Main.get::<Timeline>(&app).near_top);
        // Staying near top is a no-op.
        assert!(!on_near_top(&mut app, ChatPane::Main, true));
        // Leaving near top updates state without a root rebuild.
        assert!(!on_near_top(&mut app, ChatPane::Main, false));
        assert!(!ChatPane::Main.get::<Timeline>(&app).near_top);
    }

    #[test]
    fn replies_and_plans_with_a_diagram_read_their_own_size() {
        let reads = |kind: &str, field: &str, words: &str| {
            let mut item = serde_json::json!({
                "id": "item", "threadId": "thread", "status": "completed", "type": kind,
                "messageId": "message", "planId": "plan",
            });
            item[field] = words.into();
            item_reads_own_size(&Item::from_wire(item).unwrap())
        };
        for (kind, field) in [("assistant_message", "text"), ("proposed_plan", "markdown")] {
            assert!(reads(kind, field, "```mermaid\ngraph TD\n```"), "{kind}");
            assert!(reads(kind, field, "<PRE><CODE class=\"language-mermaid\">"), "{kind}");
            assert!(!reads(kind, field, "Draw it with mermaid"), "{kind}");
        }
    }
}

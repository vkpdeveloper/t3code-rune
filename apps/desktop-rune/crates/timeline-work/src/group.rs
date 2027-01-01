//! A run of steps behind one line that sums them up.

use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use rune::{Cx, El, GrowthSpec, ScrollSpec, Spring, col, el, row, text};
use rune_kit::ScrollBar;
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_store::{Item, ItemBody, Store, Timestamp};
use t3_ui::{Icon, icon, motion};

use crate::detail;
use crate::entry::{Action, Entry, Progress, changed_lines};
use crate::labels::Words;
use crate::look::{self, GAP, INDENT, LINE, MARK, TEXT};
use crate::row::{Line, Now, Place};
use crate::state::{self, Work};
use crate::{row as step, summary, thought};

const LIST_HEIGHT: f32 = 288.0;
/// More room once a step inside is open, so its details are not read through a slot.
const OPEN_LIST_HEIGHT: f32 = 560.0;

pub fn draw(app: &App, cx: &mut Cx<App>, thread: &ThreadRef, ids: &[Arc<str>], active: bool) -> El {
    let Some(detail) = app.get::<Store>().timeline(thread) else { return el() };
    let items: Vec<&Arc<Item>> = ids
        .iter()
        .filter_map(|id| detail.item(id))
        .filter(|item| Entry::is_visible(item))
        .collect();
    if items.is_empty() {
        return el();
    }
    // Named after the first id asked for, so it stays open while its steps come and go.
    let key = format!("{}-group", state::row_key(thread, &ids[0]));
    let has_tools = items.iter().any(|item| !matches!(item.body, ItemBody::Reasoning(_)));
    if let [only] = items.as_slice()
        && has_tools
    {
        return step::draw(app, cx, thread, only, Place::Alone { active });
    }

    let (open, has_rows) = app.get::<Work>().group(&key);
    let root = look::root(app, thread);
    let tr = t3_prefs::tr(app);
    let words = Words { tr: &tr, root: &root };
    let mut hash = DefaultHasher::new();
    items.iter().for_each(|item| item.revision.hash(&mut hash));
    let revision = hash.finish();
    let live = if active {
        Some(state::caption(app, &key, Caption::new(&items, &words)))
    } else {
        state::forget_caption(app, &key);
        None
    };
    let works = active && !look::waits(app, thread);
    let since = live.as_ref().and_then(|live| live.since).filter(|_| works);
    let spent = since.and_then(|since| look::running_for(app, cx, thread, since));
    let thought = format!("{key}-thought");
    let tall = live.is_some() && {
        let height = cx.layout_size(&thought).map(|[_, height]| height);
        state::is_tall(app, &key, height)
    };
    let version = (revision, &live, tall, works, &spent, open, tr.code(), &root);
    let head = rune::memo(format!("{key}-head"), version, || {
        let now = Now { open, works, spent: spent.clone() };
        head(app, thread, &items, live.as_ref().map(|live| (live, tall)), &words, &key, now)
    });

    let rows = if !has_rows {
        el()
    } else if !has_tools {
        let inside = items.iter().map(|item| thinking(app, cx, thread, item));
        col().w_full().pl(INDENT).py(4.0).gap(8.0).children(inside.collect::<Vec<_>>())
    } else {
        list(app, cx, thread, &items, active, &key, revision)
    };
    col()
        .key(key.clone())
        .w_full()
        .role("group")
        .label(t(app, "Activity", &[]))
        .child(head)
        .child(motion::expand(format!("{key}-below"), open, rows))
}

fn head(
    app: &App,
    thread: &ThreadRef,
    items: &[&Arc<Item>],
    live: Option<(&Caption, bool)>,
    words: &Words,
    key: &str,
    now: Now,
) -> El {
    let open = now.open;
    let (glyph, label, progress) = match live {
        Some((live, _)) => (live.icon, live.label.clone(), live.progress),
        None => {
            let entries: Vec<_> = items.iter().map(|item| Entry::new(item)).collect();
            let last_tool = entries.iter().rev().find(|entry| !entry.is_thought());
            let summary = summary::of(words.tr, &entries);
            let failed = last_tool.is_some_and(Entry::failed);
            (summary.icon, summary.text, if failed { Progress::Failed } else { Progress::Done })
        }
    };
    let line = Line {
        key: format!("{key}-line"),
        icon: glyph,
        label,
        progress,
        warns: false,
        opens: Some(open),
        at: items.first().map(|item| item.started_at.unwrap_or(item.updated_at)),
        changed: live.is_none().then(|| changed_lines(items.iter().map(|item| &***item))).flatten(),
        now,
    };
    let (thread, target) = (thread.clone(), key.to_owned());
    let line = line.build(app, words.tr, move |app, tx| {
        state::toggle_group(app, tx, &thread, &target);
    });
    let latest_thought = live.filter(|_| !open).and_then(|_| latest_thought(items));
    let shows = latest_thought.is_some();
    let thought = latest_thought.map_or_else(el, |words| {
        let c = &app.colors;
        let mark = row().size(MARK, LINE).center();
        let words = text(words).font(TEXT).color(c.text_muted).wrap().max_lines(2);
        row()
            .key(format!("{key}-thought"))
            .w_full()
            .min_h(if live.is_some_and(|(_, tall)| tall) {
                2.0 * TEXT.line_height + 6.0
            } else {
                LINE
            })
            .gap(GAP)
            .items_start()
            .child(mark.child(icon(Icon::Brain, 16.0).color(c.text_faint)))
            .child(words.grow(1.0).w(0.0).py(3.0))
    });
    col().w_full().child(motion::expand(format!("{key}-latest"), shows, thought)).child(line)
}

/// What the line of a working group says.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Caption {
    pub icon: Icon,
    pub label: String,
    pub progress: Progress,
    /// When the command it names began.
    pub since: Option<Timestamp>,
    /// Over almost as soon as it starts.
    is_quick: bool,
}

impl Caption {
    fn new(items: &[&Arc<Item>], words: &Words) -> Self {
        let under_way = under_way(items);
        if let Some(entry) = under_way.as_ref().filter(|entry| !is_quick(entry)) {
            return Self {
                icon: entry.icon(),
                label: words.live(entry),
                progress: Progress::Running,
                since: entry
                    .item
                    .started_at
                    .filter(|_| matches!(entry.item.body, ItemBody::CommandExecution(_))),
                is_quick: entry.is_thought(),
            };
        }
        // Reads and searches in a row count up on one line. It stays between two of them.
        let tools = items.iter().rev().map(|item| Entry::new(item));
        let mut quick: Vec<_> =
            tools.filter(|entry| !entry.is_thought()).take_while(is_quick).collect();
        quick.reverse();
        let (icon, label, progress) = match quick.as_slice() {
            [] => {
                let all: Vec<_> = items.iter().map(|item| Entry::new(item)).collect();
                let summary = summary::of(words.tr, &all);
                (summary.icon, summary.text, Progress::Done)
            }
            [only] => (only.icon(), words.live(only), Progress::Running),
            several => {
                let summary = summary::of(words.tr, several);
                (summary.icon, summary.text, Progress::Running)
            }
        };
        Self { icon, label, progress, since: None, is_quick: !quick.is_empty() }
    }

    /// Whether `next` waits until this one could be read.
    pub fn holds_back(&self, next: &Self) -> bool {
        self.is_quick && next.is_quick && self.label != next.label
    }
}

fn is_quick(entry: &Entry) -> bool {
    matches!(entry.action, Action::Read | Action::FileSearch | Action::CodeSearch)
}

/// The step a working group is named after: the latest one running. A read or a search ends almost
/// as soon as it starts, so beside another running tool it is only waiting and gives way.
fn under_way<'a>(items: &[&'a Arc<Item>]) -> Option<Entry<'a>> {
    let mut quick = None;
    let mut thought = None;
    // Completed steps can have large command outputs. The live label needs none of them.
    for item in items.iter().rev().filter(|item| item.status.is_active()) {
        let entry = Entry::new(item);
        if entry.is_thought() {
            thought.get_or_insert(entry);
        } else if is_quick(&entry) {
            quick.get_or_insert(entry);
        } else {
            return Some(entry);
        }
    }
    quick.or(thought)
}

/// The latest thought as a line above the step it led to.
fn latest_thought(items: &[&Arc<Item>]) -> Option<String> {
    let body = items.iter().rev().find_map(|item| match &item.body {
        ItemBody::Reasoning(body) if !body.text.trim().is_empty() => Some(body),
        _ => None,
    })?;
    Some(thought::live_line(&body.text)).filter(|line| !line.is_empty())
}

fn thinking(app: &App, cx: &mut Cx<App>, thread: &ThreadRef, item: &Item) -> El {
    let ItemBody::Reasoning(body) = &item.body else { return el() };
    let key = state::row_key(thread, &item.id);
    detail::thought(app, cx, &key, thread, &body.text, body.streaming, false)
}

fn list(
    app: &App,
    cx: &mut Cx<App>,
    thread: &ThreadRef,
    items: &[&Arc<Item>],
    active: bool,
    key: &str,
    revision: u64,
) -> El {
    let work = app.get::<Work>();
    let any_open = items.iter().any(|item| work.is_open(&state::row_key(thread, &item.id)));
    let most = if any_open { OPEN_LIST_HEIGHT } else { LIST_HEIGHT };
    let most = most.min(cx.window_height() * if any_open { 0.7 } else { 0.5 });
    let list = col()
        .key(format!("{key}-list"))
        .w_full()
        .pl(INDENT)
        .max_h(most)
        .role("list")
        .label(t(app, "Tool calls", &[]))
        .scroll(ScrollSpec { stick_bottom: active })
        .scroll_edge_fade(20.0);
    // Virtualize only groups taller than the largest viewport even with all steps closed.
    if items.len() as f32 * LINE <= OPEN_LIST_HEIGHT {
        let rows = items.iter().map(|item| step::draw(app, cx, thread, item, Place::List));
        return list.children(rows).scroll_bar(&app.kit);
    }
    let ids: Rc<[_]> = items.iter().map(|item| item.id.clone()).collect();
    let keys = {
        let (ids, thread) = (ids.clone(), thread.clone());
        move |_: &App, index: usize, emit: &mut dyn FnMut(&str)| {
            emit(&state::row_key(&thread, &ids[index]))
        }
    };
    let late = RefCell::new(cx.retype::<App>());
    let thread = thread.clone();
    let build = move |app: &App, index: usize| {
        let Some(item) = app.get::<Store>().timeline(&thread).and_then(|d| d.item(&ids[index]))
        else {
            return el();
        };
        step::draw(app, &mut late.borrow_mut(), &thread, item, Place::List)
    };
    let rows = col()
        .key("steps")
        .w_full()
        .growth(GrowthSpec { spring: Spring::NONE, ..GrowthSpec::default() })
        .virtual_rows_key_with(items.len(), LINE, keys, build)
        .virtual_rows_version(revision);
    list.child(rows).scroll_bar(&app.kit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn live_label_prefers_a_running_command_then_a_quick_tool_then_a_thought() {
        let item = |kind: &str, status: &str| {
            Arc::new(
                Item::from_wire(json!({
                    "id": kind, "threadId": "chat", "type": kind, "status": status
                }))
                .unwrap(),
            )
        };
        let done = item("command_execution", "completed");
        let command = item("command_execution", "running");
        let quick = item("file_search", "running");
        let thought = item("reasoning", "running");
        assert!(under_way(&[&done]).is_none());
        assert!(under_way(&[&thought, &done]).unwrap().is_thought());
        assert_eq!(under_way(&[&quick, &thought]).unwrap().item.id, quick.id);
        assert_eq!(under_way(&[&command, &quick, &thought]).unwrap().item.id, command.id);
    }

    #[test]
    fn quick_steps_count_up_on_one_line_and_a_command_cuts_in() {
        let tr = t3_prefs::Translator::load("en", Default::default());
        let words = Words { tr: &tr, root: "" };
        let item = |id: &str, kind: &str, status: &str| {
            let item = json!({
                "id": id, "threadId": "chat", "type": kind, "status": status, "input": "ls",
            });
            Arc::new(Item::from_wire(item).unwrap())
        };
        let edit = item("edit", "file_change", "completed");
        let one = item("one", "file_search", "completed");
        let two = item("two", "file_search", "running");
        let command = item("command", "command_execution", "running");

        let first = Caption::new(&[&edit, &one], &words);
        let both = Caption::new(&[&edit, &one, &two], &words);
        assert_eq!((&*both.label, both.progress), ("Searched code 2 times", Progress::Running));
        assert!(!first.holds_back(&first) && both.is_quick);

        let command = Caption::new(&[&edit, &one, &two, &command], &words);
        assert_eq!(command.label, "Running ls");
        assert!(!both.holds_back(&command), "a command shows at once");
    }
}

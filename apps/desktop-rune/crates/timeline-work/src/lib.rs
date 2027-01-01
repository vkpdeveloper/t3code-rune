//! Tool calls, commands, edits, reasoning, live command output and the item inspector.

mod command;
mod content;
mod detail;
mod entry;
mod group;
mod labels;
mod look;
mod output;
mod patch;
mod paths;
mod read_excerpt;
mod row;
mod state;
mod summary;
mod t3_tools;
mod thought;

use std::sync::Arc;

use rune::{Cx, El, el};
use t3_core::{App, ThreadRef};
use t3_store::{Item, ItemBody, Store};

pub use command::display as command_text;
pub use entry::{Action, changed_lines};
pub use state::{Toggled, point_out};

pub fn register(app: &mut App) {
    state::register(app);
}

/// Draws one work item by id: a command, a file read, an edit, a search, a tool call, a thought.
/// It keeps what is costly between frames itself. Do not wrap it in a `rune::memo` keyed on the
/// item alone: what it shows also depends on whether it is open.
pub fn row(app: &App, cx: &mut Cx<App>, thread: &ThreadRef, item: &str) -> El {
    let detail = app.get::<Store>().timeline(thread);
    match detail.and_then(|detail| detail.item(item)) {
        Some(item) => row::draw(app, cx, thread, item, row::Place::Alone { active: false }),
        None => el(),
    }
}

/// Draws neighbouring work items of one run as a line that sums them up and opens to the list.
/// `active` is true while the run works and this is its last group: the line then names the step
/// under way. A single item draws as [`row`] does. `items[0]` names the group, so it must stay
/// the same while later items join.
pub fn group(
    app: &App,
    cx: &mut Cx<App>,
    thread: &ThreadRef,
    items: &[Arc<str>],
    active: bool,
) -> El {
    group::draw(app, cx, thread, items, active)
}

/// Whether an item belongs in a [`group`] with its neighbours.
pub fn is_work(item: &Item) -> bool {
    matches!(
        item.body,
        ItemBody::Reasoning(_)
            | ItemBody::CommandExecution(_)
            | ItemBody::FileChange(_)
            | ItemBody::FileSearch(_)
            | ItemBody::WebSearch(_)
            | ItemBody::DynamicTool(_)
    )
}

/// Whether an item has anything to draw. Thoughts without words and tools that never began do not.
pub fn is_shown(item: &Item) -> bool {
    entry::Entry::is_visible(item)
}

/// What kind of work an item was.
pub fn action(item: &Item) -> Action {
    entry::Entry::new(item).action
}

/// What a step's row says, and whether it failed.
pub fn step_label(app: &App, thread: &ThreadRef, item: &Item) -> (String, bool) {
    let entry = entry::Entry::new(item);
    let (tr, root) = (t3_prefs::tr(app), look::root(app, thread));
    let label = labels::Words { tr: &tr, root: &root }.label(&entry);
    (labels::one_line(&label), entry.failed())
}

/// Reuse the live tool label for speech. Reasoning gets the word "Thinking", never its text.
pub fn spoken_step(app: &App, thread: &ThreadRef, item: &Item) -> Option<String> {
    let entry = entry::Entry::new(item);
    if matches!(
        entry.progress,
        entry::Progress::Declined | entry::Progress::Stopped | entry::Progress::Failed
    ) {
        return None;
    }
    let tr = t3_prefs::tr(app);
    let root = look::root(app, thread);
    let label = labels::Words { tr: &tr, root: &root }.live(&entry);
    let short = label.split_whitespace().collect::<Vec<_>>().join(" ");
    (!short.is_empty()).then(|| short.chars().take(120).collect())
}

//! Reads a finished turn from the store, and keeps what came out while nothing in it changes.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use t3_core::{App, ThreadRef};
use t3_store::{Id, Item, ItemBody, Status, Store, ThreadDetail, Timestamp};
use t3_timeline_work::Action;

use crate::TimeMap;
use crate::command::{self, Called};
use crate::map::{self, Kind, Map, Step};

/// Fewer steps than this are quicker to read than a map of them.
const FEWEST: usize = 3;
/// And nobody asks where a few seconds went.
const SHORTEST: i64 = 10_000;
/// A run may end a little after its last words.
const SLACK: i64 = 5_000;
const KEPT: usize = 64;

/// What the line of a finished turn knows about it.
pub struct Finished<'a> {
    /// Its own run, then those that news woke.
    pub runs: &'a [Id],
    pub start: Timestamp,
    /// Without the time it waited for the person. None while its question is open.
    pub worked: Option<i64>,
}

pub struct Turn {
    pub map: Map,
    /// The item of each step.
    pub items: Vec<Arc<Item>>,
    pub repeated: Option<Repeated>,
}

/// The command that ran again and again for the longest.
#[derive(Debug, PartialEq)]
pub struct Repeated {
    pub name: String,
    pub times: usize,
    /// Every test ran each time, for a good part of the turn.
    pub too_many_tests: bool,
}

pub struct Kept {
    revision: u64,
    print: u64,
    turn: Option<Rc<Turn>>,
}

pub fn key(thread: &ThreadRef, run: &str) -> String {
    format!("time-map/{}/{}/{run}", thread.environment, thread.thread)
}

pub fn of(app: &App, thread: &ThreadRef, finished: &Finished) -> Option<Rc<Turn>> {
    if !t3_prefs::client::settings(app).time_map_enabled {
        return None;
    }
    let (run, worked) = (finished.runs.first()?, finished.worked?);
    let detail = app.get::<Store>().timeline(thread)?;
    let revision = detail.timeline_revision();
    let mut kept = app.get::<TimeMap>().kept.borrow_mut();
    let key = key(thread, run);
    // Another turn's progress changes the thread's revision, and then this one is looked through.
    if let Some(kept) = kept.get(&key).filter(|kept| kept.revision == revision) {
        return kept.turn.clone();
    }
    let items = items(detail, finished.runs);
    let mut print = DefaultHasher::new();
    items.iter().for_each(|item| item.revision.hash(&mut print));
    (finished.start.0, worked).hash(&mut print);
    let print = print.finish();
    if let Some(kept) = kept.get_mut(&key).filter(|kept| kept.print == print) {
        kept.revision = revision;
        return kept.turn.clone();
    }
    let turn = read(detail, finished, worked, items).map(Rc::new);
    if kept.len() >= KEPT {
        kept.clear();
    }
    kept.insert(key, Kept { revision, print, turn: turn.clone() });
    turn
}

fn items(detail: &ThreadDetail, runs: &[Id]) -> Vec<Arc<Item>> {
    let in_turn = |item: &&Arc<Item>| item.run_id.as_ref().is_some_and(|run| runs.contains(run));
    // What a subagent did is part of its own bar.
    let inside = |item: &Item| {
        item.parent_item_id.as_ref().is_some_and(|parent| detail.item(parent).is_some())
    };
    let rows = detail.rows().iter().filter_map(|row| detail.item(&row.item));
    rows.filter(in_turn).filter(|item| !inside(item)).cloned().collect()
}

fn read(
    detail: &ThreadDetail,
    finished: &Finished,
    worked: i64,
    items: Vec<Arc<Item>>,
) -> Option<Turn> {
    let (steps, items): (Vec<Step>, Vec<Arc<Item>>) =
        items.into_iter().filter_map(|item| Some((step(&item)?, item))).unzip();
    let spans = spans(detail, finished, worked, &steps);
    let map = map::map(&steps, &spans);
    let lasting = map.ran.iter().filter(|(from, to)| to > from).count();
    if lasting < FEWEST || map.total < SHORTEST {
        return None;
    }
    let repeated = repeated(&items, &map);
    Some(Turn { map, items, repeated })
}

/// The same start and end as the line above the map counts from, so the two agree.
fn spans(
    detail: &ThreadDetail,
    finished: &Finished,
    worked: i64,
    steps: &[Step],
) -> Vec<(i64, i64)> {
    let times = |run: &Id| {
        let run = detail.run(run)?;
        Some((run.started_at?.0, run.completed_at?.0))
    };
    let all: Vec<_> = finished.runs.iter().filter_map(times).collect();
    if finished.runs.len() > 1 && all.len() == finished.runs.len() {
        return all;
    }
    let is_latest = detail.latest_run().map(|run| &run.id) == finished.runs.first();
    let own = finished.runs.first().and_then(times);
    let start = own.filter(|_| is_latest).map_or(finished.start.0, |(start, _)| start);
    let end = map::end_after(start, worked, steps);
    let ended = own.map(|(_, end)| end).filter(|ended| *ended > end + SLACK);
    vec![(start, ended.unwrap_or(end))]
}

fn step(item: &Item) -> Option<Step> {
    let kind = match &item.body {
        ItemBody::Reasoning(_) => Kind::Think,
        ItemBody::AssistantMessage(_) => Kind::Answer,
        ItemBody::Subagent(_) => Kind::Helper,
        ItemBody::ApprovalRequest(_) | ItemBody::UserInputRequest(_) => Kind::Wait,
        ItemBody::Compaction(_) => Kind::Other,
        ItemBody::CommandExecution(_)
        | ItemBody::FileChange(_)
        | ItemBody::FileSearch(_)
        | ItemBody::WebSearch(_)
        | ItemBody::DynamicTool(_) => match t3_timeline_work::action(item) {
            Action::Command => Kind::Command,
            Action::Edit => Kind::Edit,
            Action::Read | Action::FileSearch | Action::CodeSearch | Action::WebSearch => {
                Kind::Read
            }
            _ => Kind::Other,
        },
        _ => return None,
    };
    // It was announced and never began.
    if item.status == Status::Idle {
        return None;
    }
    let seen = item.updated_at.0;
    // Words end with their last letter, and a question with its answer.
    let ends = matches!(kind, Kind::Think | Kind::Answer | Kind::Wait) && !item.status.is_active();
    Some(Step {
        kind,
        from: item.started_at.unwrap_or(item.updated_at).0,
        to: item.completed_at.map(|at| at.0).or(ends.then_some(seen)),
        seen,
    })
}

fn repeated(items: &[Arc<Item>], map: &Map) -> Option<Repeated> {
    let mut by_name: HashMap<String, (usize, i64, usize, i64)> = HashMap::new();
    for (item, (from, to)) in items.iter().zip(&map.ran) {
        let ItemBody::CommandExecution(body) = &item.body else { continue };
        let Some(Called { name, all_tests }) =
            command::called(&t3_timeline_work::command_text(&body.input))
        else {
            continue;
        };
        let sum = by_name.entry(name).or_default();
        (sum.0, sum.1) = (sum.0 + 1, sum.1 + to - from);
        if all_tests {
            (sum.2, sum.3) = (sum.2 + 1, sum.3 + to - from);
        }
    }
    let (name, (times, _, tests, testing)) = by_name
        .into_iter()
        .filter(|(_, sum)| sum.0 > 1)
        .max_by(|a, b| (a.1.1, &b.0).cmp(&(b.1.1, &a.0)))?;
    let too_many_tests = tests > 1 && testing >= 30_000 && testing * 5 >= map.total;
    Some(Repeated { name, times, too_many_tests })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn command(input: &str, from: i64, to: i64) -> (Arc<Item>, (i64, i64)) {
        let item = Item::from_wire(json!({
            "id": format!("{input}{from}"), "threadId": "chat", "type": "command_execution",
            "status": "completed", "input": input,
        }));
        (Arc::new(item.unwrap()), (from, to))
    }

    fn repeats(commands: &[(Arc<Item>, (i64, i64))], total: i64) -> Option<Repeated> {
        let (items, ran): (Vec<_>, Vec<_>) = commands.iter().cloned().unzip();
        repeated(&items, &Map { total, ran, ..Map::default() })
    }

    #[test]
    fn a_note_is_offered_only_when_all_tests_ran_often_and_long() {
        let tests = "bash -lc 'cargo test --workspace'";
        let often = [
            command(tests, 0, 90_000),
            command("git status", 90_000, 90_100),
            command("git status", 90_100, 90_200),
            command(tests, 100_000, 190_000),
        ];
        let found = repeats(&often, 300_000).unwrap();
        assert_eq!((&*found.name, found.times, found.too_many_tests), ("cargo test", 2, true));
        // A small part of a long turn.
        assert!(!repeats(&often, 3_000_000).unwrap().too_many_tests);
        let some = [command("cargo test -p a", 0, 90_000), command("cargo test -p a", 0, 90_000)];
        assert!(!repeats(&some, 200_000).unwrap().too_many_tests);
        assert_eq!(repeats(&often[..2], 300_000), None);
    }

    #[test]
    fn steps_read_their_times_and_kinds_from_their_items() {
        let of = |more: serde_json::Value| {
            let mut whole = json!({
                "id": "a", "threadId": "chat", "status": "completed",
                "startedAt": "2027-01-01T00:00:01.000Z", "updatedAt": "2027-01-01T00:00:09.000Z",
            });
            whole.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            step(&Item::from_wire(whole).unwrap())
        };
        let thought = of(json!({ "type": "reasoning", "text": "x" })).unwrap();
        assert_eq!(thought.to.map(|to| to - thought.from), Some(8_000));
        // A tool that only stopped being heard of did not end then.
        let tool = of(json!({ "type": "dynamic_tool", "toolName": "Read", "input": {} })).unwrap();
        assert_eq!((tool.kind, tool.to), (Kind::Read, None));
        assert_eq!(of(json!({ "type": "file_change", "status": "idle" })), None);
        assert_eq!(of(json!({ "type": "checkpoint" })), None);
    }
}

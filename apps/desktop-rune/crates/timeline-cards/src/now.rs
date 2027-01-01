//! What the thread is doing now: the work that still runs after the turn, for the end of the
//! conversation, and what only the person can finish, for the message box.

use std::sync::Arc;

use rune::{El, ScrollSpec, Span, Tx, col, el, rich, row, text};
use t3_composer_layer::{Action, Item as Row, Order};
use t3_core::intent::{OpenPanel, Panel};
use t3_core::{App, ThreadRef};
use t3_prefs::{t, t_in};
use t3_requests::{WaitingChild, waiting_children};
use t3_store::{
    BackgroundTask, Id, Item, ItemBody, Store, Subagent, TaskKind, Thread, ThreadDetail,
};
use t3_ui::{Icon, Toast, font, icon, motion, text_button, toast};

use crate::overview::AgentStatus;
use crate::text::{display_title, one_line};
use crate::{clock, line, state, subagent};

const MARK: f32 = 14.0;
const GAP: f32 = 6.0;
/// The details scroll from this height on.
const DETAILS: f32 = 384.0;
/// Starts the id of a task that waits for news of a pull request, before the pull request's name.
const WATCH: &str = "pull-request-watch:";
/// In the order they are named.
const KINDS: [TaskKind; 4] =
    [TaskKind::Subagent, TaskKind::Command, TaskKind::Monitor, TaskKind::BackgroundTask];

/// Ends the work of the run named by the line.
pub type Stop = fn(&mut App, &mut Tx, &ThreadRef, &str);

/// The row and conversation arrive separately. Either can be the first to show a new turn.
fn can_stop_background(app: &App, thread: &ThreadRef) -> bool {
    let store = app.get::<Store>();
    let Some(own) = store.thread(thread) else { return false };
    !own.pending_background_tasks.is_empty()
        && (own.latest_run_id.is_some() || only_watches(own))
        && own.active_run_id.is_none()
        && !own.status.is_active()
        && !own.activity_run_status.is_some_and(t3_store::Status::is_active)
        && store
            .detail(thread)
            .is_some_and(|detail| detail.runs.iter().all(|run| !run.status.is_active()))
        && store.sending(thread).next().is_none()
        && app.environments.contains_key(&thread.environment)
        && t3_settings_connections::permission(app, &thread.environment, "orchestration:operate")
            == Some(true)
}

fn only_watches(own: &Thread) -> bool {
    own.pending_background_tasks.iter().all(|task| task.task_id.starts_with(WATCH))
}

fn unwatched(app: &mut App, tx: &mut Tx, result: Result<(), t3_core::RpcError>) {
    if let Err(error) = result {
        let title = t(app, "Failed to stop background work.", &[]);
        toast(app, tx, Toast::error(title).description(error.to_string()));
    }
}

/// Background work and the thread status at the end of the chat.
pub fn now(app: &App, thread: &ThreadRef, is_stopping: bool, stop: Stop) -> Vec<El> {
    let Some(own) = app.get::<Store>().thread(thread) else { return Vec::new() };
    let (_, works) = works(app, thread, own);
    let work = (!works.is_empty()).then(|| {
        let children = waiting_children(app, thread);
        let lines = Lines { app, thread, own, children: &children };
        lines.work(&works, can_stop_background(app, thread).then_some((is_stopping, stop)))
    });
    work.into_iter().chain(crate::thread_status(app, thread)).collect()
}

/// The row on the message box for work that only the person can finish, such as a sign-in link a
/// command waits for.
pub(crate) fn waits(app: &App, thread: &ThreadRef, is_stopping: bool, stop: Stop) -> Option<Row> {
    let own = app.get::<Store>().thread(thread)?;
    if own.pending_background_tasks.iter().all(|task| task.needs_user_action != Some(true)) {
        return None;
    }
    let (mut needed, rest) = works(app, thread, own);
    let children = waiting_children(app, thread);
    let lines = Lines { app, thread, own, children: &children };
    // A helper that waits has a row of its own.
    needed.retain(|work| lines.request_of(work).is_none());
    let first = needed.first()?;
    let key = format!("waits-{}", first.task.task_id);
    let title = t(app, "Waiting on you", &[]);
    let mut row =
        Row::new(key, Order::Asks, Icon::UserExclamation, title).detail(labels(app, &needed));
    if needed.len() > 1 || lines.adds(first, true) {
        row = row.body(lines.rows(&needed));
    }
    // One Stop ends all of it. While other work has a line in the conversation, it is there.
    if rest.is_empty() && can_stop_background(app, thread) {
        let (thread, run) = (thread.clone(), own.latest_run_id.clone());
        let label = t_in(app, "verb, stops background work", "Stop", &[]);
        let end = Action::new(label, move |app, tx| end(app, tx, &thread, run.as_ref(), stop));
        let waits = is_stopping.then(|| t(app, "Stopping...", &[]));
        row = row.action(end.no_number().disabled_because(waits));
    }
    Some(row)
}

/// The background work of a thread: what only the person can finish, and the rest.
fn works<'a>(app: &'a App, thread: &ThreadRef, own: &'a Thread) -> (Vec<Work<'a>>, Vec<Work<'a>>) {
    let detail = app.get::<Store>().detail(thread);
    let tasks = own.pending_background_tasks.iter();
    let mut works: Vec<Work> = tasks.map(|task| Work::new(app, detail, task)).collect();
    works.sort_by_key(|work| KINDS.iter().position(|kind| *kind == work.task.kind));
    works.into_iter().partition(|work| work.task.needs_user_action == Some(true))
}

/// Ends the work, unless the turn has changed since it was offered.
fn end(app: &mut App, tx: &mut Tx, thread: &ThreadRef, run: Option<&Id>, stop: Stop) {
    let Some(own) = app.get::<Store>().thread(thread).cloned() else { return };
    if !can_stop_background(app, thread) || own.latest_run_id.as_ref() != run {
        return;
    }
    // A watch can outlive every run. An interrupt alone cannot reach it then.
    if only_watches(&own) {
        for link in own.shown_pull_requests().filter(|link| link.watch.is_some()) {
            t3_store::watch_pull_request(app, tx, thread, link, None, unwatched);
        }
    } else if let Some(run) = run {
        stop(app, tx, thread, run);
    }
}

/// One piece of work in the background, with what the conversation knows about it.
struct Work<'a> {
    task: &'a BackgroundTask,
    item: Option<&'a Item>,
    agent: Option<&'a Subagent>,
    /// As the line shows it.
    label: String,
    /// The label only says what kind of work it is.
    is_unnamed: bool,
}

impl<'a> Work<'a> {
    fn new(app: &App, detail: Option<&'a ThreadDetail>, task: &'a BackgroundTask) -> Self {
        let item = detail.and_then(|detail| item_of(detail, task));
        let agent = match item.map(|item| &item.body) {
            Some(ItemBody::Subagent(agent)) => Some(&agent.subagent_id),
            _ if task.kind == TaskKind::Subagent => Some(&task.task_id),
            _ => None,
        };
        let agent = agent.and_then(|id| detail?.subagent(id));
        let name = match (task.kind, task.description.as_deref().map(str::trim).unwrap_or("")) {
            (TaskKind::Subagent, said) => display_title(said),
            (TaskKind::Command | TaskKind::Monitor, said) => t3_timeline_work::command_text(said),
            (_, said) => said.to_owned(),
        };
        let is_unnamed = name.is_empty();
        let label = if is_unnamed { noun(app, task.kind) } else { name };
        Self { task, item, agent, label, is_unnamed }
    }

    fn command(&self) -> Option<String> {
        let ran = match self.item.map(|item| &item.body) {
            Some(ItemBody::CommandExecution(command)) => Some(&command.input),
            _ => None,
        };
        let command = t3_timeline_work::command_text(self.task.command.as_ref().or(ran)?);
        (!command.is_empty()).then_some(command)
    }

    /// What a subagent does right now.
    fn activity(&self) -> Option<String> {
        let said = one_line(self.agent?.progress.as_deref()?);
        (!said.is_empty()).then_some(said)
    }

    /// The agent's own conversation.
    fn child(&self, app: &App, thread: &ThreadRef) -> Option<ThreadRef> {
        let own = self
            .task
            .child_thread_id
            .clone()
            .map(|child| ThreadRef { environment: thread.environment.clone(), thread: child });
        own.or_else(|| subagent::thread_of(app, thread, self.agent?))
    }

    fn is_watch(&self) -> bool {
        self.task.task_id.starts_with(WATCH)
    }

    fn spent(&self, app: &App) -> Option<El> {
        let spent = clock::elapsed(app, self.item?.started_at, None, true, false)?;
        Some(line::note(app, spent))
    }
}

/// The step of the conversation that began the work.
fn item_of<'a>(detail: &'a ThreadDetail, task: &BackgroundTask) -> Option<&'a Item> {
    if let Some(id) = &task.item_id {
        return detail.item(id).map(Arc::as_ref);
    }
    let key = task.native_item_id.as_ref().unwrap_or(&task.task_id);
    let is_it = |item: &&Arc<Item>| {
        let native = item.native_item_ref.as_ref().and_then(|native| native.native_id.as_ref());
        item.id == *key
            || native == Some(key)
            || task.kind == TaskKind::Subagent
                && matches!(&item.body, ItemBody::Subagent(agent) if agent.subagent_id == task.task_id)
    };
    detail.items().rev().find(is_it).map(Arc::as_ref)
}

fn noun(app: &App, kind: TaskKind) -> String {
    let noun = match kind {
        TaskKind::Subagent => "subagent",
        TaskKind::Command => "command",
        TaskKind::Monitor => "monitor",
        _ => "background task",
    };
    t(app, noun, &[])
}

/// `a, b and c`.
fn joined(app: &App, parts: &[String]) -> String {
    let Some((last, before)) = parts.split_last() else { return String::new() };
    let before = before.iter().rev().cloned().reduce(|rest, first| {
        let args = [("first", first.into()), ("rest", rest.into())];
        t_in(app, "an item followed by the rest of a list", "{first}, {rest}", &args)
    });
    match before {
        Some(items) => t3_prefs::t!(app, "{items} and {last}", items = items, last = last),
        None => last.clone(),
    }
}

/// `Running · bun test`, or how much there is of each kind.
fn headline(app: &App, works: &[Work]) -> String {
    let waits = works.iter().any(|work| work.task.is_waited_for());
    if let [only] = works {
        let label = one_line(&only.label);
        return match (waits, only.task.kind) {
            (true, _) if !only.is_unnamed => t3_prefs::t!(app, "Waiting · {label}", label = label),
            (false, _) if !only.is_unnamed => t3_prefs::t!(app, "Running · {label}", label = label),
            (true, TaskKind::Subagent) => t(app, "Waiting on a subagent", &[]),
            (false, TaskKind::Subagent) => t(app, "Running a subagent", &[]),
            (true, TaskKind::Command) => t(app, "Waiting on a command", &[]),
            (false, TaskKind::Command) => t(app, "Running a command", &[]),
            (true, TaskKind::Monitor) => t(app, "Waiting on a monitor", &[]),
            (false, TaskKind::Monitor) => t(app, "Running a monitor", &[]),
            (true, _) => t(app, "Waiting on a background task", &[]),
            (false, _) => t(app, "Running a background task", &[]),
        };
    }
    let counted = |kind: &TaskKind| {
        let count = works.iter().filter(|work| work.task.kind == *kind).count();
        let words = match kind {
            TaskKind::Subagent => {
                "{count, plural, one {{count} subagent} other {{count} subagents}}"
            }
            TaskKind::Command => "{count, plural, one {{count} command} other {{count} commands}}",
            TaskKind::Monitor => "{count, plural, one {{count} monitor} other {{count} monitors}}",
            _ => "{count, plural, one {{count} background task} other {{count} background tasks}}",
        };
        (count > 0).then(|| t(app, words, &[("count", count.into())]))
    };
    let groups = joined(app, &KINDS.iter().filter_map(counted).collect::<Vec<_>>());
    if waits {
        t3_prefs::t!(app, "Waiting on {groups}", groups = groups)
    } else {
        t3_prefs::t!(app, "Running {groups}", groups = groups)
    }
}

/// The names of all the work, with several pull requests that are watched as one.
fn labels(app: &App, works: &[Work]) -> String {
    let watched: Vec<&str> =
        works.iter().filter_map(|work| work.task.task_id.strip_prefix(WATCH)).collect();
    let mut names: Vec<String> = Vec::new();
    let mut told = false;
    for work in works {
        if !work.is_watch() || watched.len() < 2 {
            names.push(one_line(&work.label));
        } else if !std::mem::replace(&mut told, true) {
            let number = |of: &str| of.rfind('#').map(|at| of[at..].to_owned());
            let mut short: Vec<String> = watched.iter().filter_map(|of| number(of)).collect();
            short.sort();
            short.dedup();
            let is_clear = short.len() == watched.len();
            let shown = |of: &&str| if is_clear { number(of) } else { Some((*of).to_owned()) };
            let references = joined(app, &watched.iter().filter_map(shown).collect::<Vec<_>>());
            let words = "Watching pull requests {references}";
            names.push(t(app, words, &[("references", references.into())]));
        }
    }
    names.join(", ")
}

/// What a line says after its title: what the agent does, or what the title only counts.
fn description(app: &App, works: &[Work]) -> String {
    if let [only] = works {
        return only.activity().unwrap_or_default();
    }
    let doing =
        works.iter().filter_map(|work| Some((work.agent?.updated_at, work, work.activity()?)));
    match doing.max_by_key(|(at, ..)| *at) {
        Some((_, work, activity)) => format!("{}: {activity}", one_line(&work.label)),
        None => labels(app, works),
    }
}

struct Lines<'a> {
    app: &'a App,
    thread: &'a ThreadRef,
    own: &'a Thread,
    children: &'a [WaitingChild],
}

impl Lines<'_> {
    fn work(&self, works: &[Work], stop: Option<(bool, Stop)>) -> El {
        let Self { app, thread, .. } = *self;
        let c = &app.colors;
        let mark = if works.iter().all(|work| work.task.kind != TaskKind::Subagent) {
            icon(Icon::Terminal, MARK).color(c.text_muted)
        } else {
            icon(Icon::CircleDashed, MARK).color(c.text_muted)
        };
        let (title, about) = (headline(app, works), description(app, works));
        let mut spans = Vec::new();
        let only = if let [only] = works { Some(only) } else { None };
        if let Some(command) = only.and_then(Work::command)
            && let Some(at) = title.rfind(&command)
        {
            spans.push(Span::new(at, at + command.len()).mono());
        }
        if !about.is_empty() {
            spans.push(Span::new(title.len(), title.len() + 1 + about.len()).color(c.text_faint));
        }
        let said = if about.is_empty() { title } else { format!("{title} {about}") };
        let words = rich(said.clone(), spans)
            .font(font::SMALL)
            .color(c.text_muted)
            .truncate()
            .min_w(0.0)
            .shrink()
            .help_when_truncated(said);

        let key = format!("now-work-{}-{}", thread.environment, thread.thread);
        let is_open = state::is_open(app, &key, false);
        let more = only.is_none_or(|only| self.adds(only, false) || is_open).then(|| {
            let label = t(app, if is_open { "Hide" } else { "Details" }, &[]);
            let toggled = key.clone();
            text_button(app, format!("{key}-more"), label, move |app, tx| {
                state::set_open(app, tx, &toggled, !is_open);
            })
            .expanded(is_open)
        });
        let stop = stop.map(|(is_stopping, stop)| {
            if is_stopping {
                return line::note(app, t(app, "Stopping...", &[]));
            }
            let thread = thread.clone();
            let run = self.own.latest_run_id.clone();
            let label = t_in(app, "verb, stops background work", "Stop", &[]);
            text_button(app, "now-stop", label, move |app, tx| {
                end(app, tx, &thread, run.as_ref(), stop);
            })
        });
        let spent = only.and_then(|only| only.spent(app));
        let ends = [spent, more, stop].into_iter().flatten().collect();
        let details = state::was_opened(app, &key, false).then(|| self.details(works));
        let details = motion::expand(format!("{key}-details"), is_open, details.unwrap_or_else(el));
        col()
            .key(key)
            .w_full()
            .transition(motion::swap())
            .child(now_line(mark, words, ends))
            .child(details)
    }

    /// Whether the details of a single piece of work say more than its line.
    fn adds(&self, work: &Work, for_user: bool) -> bool {
        // The line of what waits for the person says no command.
        let shown = (!for_user).then_some(work.label.as_str());
        let command = work.command();
        work.is_watch()
            || work.agent.is_some()
            || work.child(self.app, self.thread).is_some()
            || command.is_some_and(|command| Some(command.as_str()) != shown)
    }

    fn details(&self, works: &[Work]) -> El {
        col()
            .w_full()
            .max_h(DETAILS)
            .scroll(ScrollSpec::default())
            .role("region")
            .label(t(self.app, "Background work", &[]))
            .child(self.rows(works).pl(MARK + GAP).pt(2.0).pb(8.0))
    }

    fn rows(&self, works: &[Work]) -> El {
        let (mut agents, rest): (Vec<_>, Vec<_>) =
            works.iter().partition(|work| work.task.kind == TaskKind::Subagent);
        agents.sort_by_key(|work| self.request_of(work).is_none());
        let rows = agents.into_iter().map(|work| self.agent(work));
        let rows = rows.chain(rest.into_iter().map(|work| self.other(work)));
        col().w_full().gap(4.0).children(rows)
    }

    /// What the subagent asks, if it waits for the person.
    fn request_of(&self, work: &Work) -> Option<&WaitingChild> {
        let child = work.child(self.app, self.thread)?;
        self.children.iter().find(|waiting| waiting.thread == child)
    }

    fn agent(&self, work: &Work) -> El {
        let Self { app, thread, .. } = *self;
        let c = &app.colors;
        let child = work.child(app, thread);
        let end = match self.request_of(work) {
            Some(request) => {
                Some(text(open_words(app, request)).font(font::SMALL_MEDIUM).color(c.attention))
            }
            None => work.spent(app).or_else(|| {
                let its = app.get::<Store>().thread(child.as_ref()?)?;
                let status = AgentStatus::of(Some(its), its.activity()?);
                Some(line::note(app, subagent::status_label(app, status)))
            }),
        };
        let row = detail_row(app, work, work.activity(), end);
        match child {
            Some(child) => {
                let parent = thread.clone();
                pressed(app, row, move |app, tx| subagent::open(app, tx, &parent, &child))
            }
            None => row,
        }
    }

    fn other(&self, work: &Work) -> El {
        let Self { app, thread, .. } = *self;
        let c = &app.colors;
        if work.is_watch() {
            let link = self.own.shown_pull_requests().find(|link| {
                let name = format!("{}/{}", link.host, link.repository).to_lowercase();
                work.task.task_id.strip_prefix(WATCH) == Some(&format!("{name}#{}", link.number))
            });
            let snapshot = link.and_then(|link| link.snapshot.as_ref());
            let title = snapshot.map(|it| it.title.clone());
            let checks = snapshot.and_then(|it| {
                let words = match it.checks_state.as_deref()? {
                    "passing" | "success" => "Checks passing",
                    "failing" | "failure" => "Checks failing",
                    "pending" => "Checks running",
                    _ => return None,
                };
                Some(line::note(app, t(app, words, &[])))
            });
            let row = detail_row(app, work, title, checks);
            let Some(url) = link.map(|link| link.url.clone()) else { return row };
            let thread = thread.clone();
            return pressed(app, row, move |app, tx| {
                let (thread, url) = (thread.clone(), url.clone());
                let panel = Panel::PullRequest { environment: thread.environment.clone(), url };
                app.emit(tx, OpenPanel { thread, panel });
            });
        }
        let word = if work.task.is_waited_for() { "Waiting" } else { "Running" };
        let end = work
            .spent(app)
            .unwrap_or_else(|| line::note(app, t_in(app, "status of background work", word, &[])));
        let block = |command: String, end: Option<El>| {
            let words =
                text(command).font(font::MONO).color(c.text_prose).wrap_anywhere().selectable(true);
            row()
                .w_full()
                .px(10.0)
                .py(6.0)
                .gap(12.0)
                .items_start()
                .radius(6.0)
                .fill(c.code_background)
                .border(1.0, c.code_border)
                .child(words.grow(1.0).w(0.0))
                .children(end)
        };
        let column = col().key(format!("now-task-{}", work.task.task_id)).w_full().gap(2.0);
        match work.command() {
            Some(command) if work.is_unnamed || work.label == command => {
                column.child(block(command, Some(end)))
            }
            command => column
                .child(detail_row(app, work, None, Some(end)))
                .children(command.map(|command| block(command, None))),
        }
    }
}

fn now_line(mark: El, words: El, ends: Vec<El>) -> El {
    row()
        .w_full()
        .min_h(24.0)
        .gap(GAP)
        .items_center()
        .child(mark)
        .child(words)
        .child(row().pl(GAP).gap(10.0).items_center().children(ends))
}

fn detail_row(app: &App, work: &Work, about: Option<String>, end: Option<El>) -> El {
    let c = &app.colors;
    let small = |value: String| text(value).font(font::SMALL).truncate();
    let title = small(one_line(&work.label)).color(c.text_muted).group_color(c.text);
    row()
        .key(format!("now-task-{}", work.task.task_id))
        .w_full()
        .min_h(24.0)
        .gap(8.0)
        .items_center()
        .child(title.shrink())
        .child(el().w(0.0).grow(1.0).children(about.map(|about| small(about).color(c.text_faint))))
        .children(end)
}

/// A row of the details that opens what it is about.
fn pressed(app: &App, row: El, press: impl Fn(&mut App, &mut Tx) + 'static) -> El {
    row.hover_group()
        .role("button")
        .focusable(true)
        .press_on_return()
        .radius(6.0)
        .focus_ring(1.5, 0.0, app.colors.focus)
        .on_press(press)
}

fn open_words(app: &App, child: &WaitingChild) -> String {
    t(app, if child.approval { "Open approval" } else { "Open question" }, &[])
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn tasks(tasks: Value) -> Vec<BackgroundTask> {
        serde_json::from_value(tasks).expect("tasks")
    }

    /// The title of the line and what follows it.
    fn said(of: Value) -> (String, String) {
        let app = App::default();
        let tasks = tasks(of);
        let works: Vec<Work> = tasks.iter().map(|task| Work::new(&app, None, task)).collect();
        (headline(&app, &works), description(&app, &works))
    }

    #[test]
    fn one_task_is_named_and_several_are_counted() {
        let dev =
            json!({ "kind": "command", "taskId": "a", "description": "bash -lc 'bun run dev'" });
        let agent = json!({ "kind": "subagent", "taskId": "b", "description": "/root/fix_tests" });
        let other = json!({ "kind": "command", "taskId": "c" });
        assert_eq!(said(json!([dev])).0, "Running · bun run dev");
        assert_eq!(said(json!([agent])).0, "Waiting · Fix Tests");
        assert_eq!(said(json!([other])).0, "Running a command");
        let (title, about) = said(json!([agent, dev, other]));
        assert_eq!(title, "Waiting on 1 subagent and 2 commands");
        assert_eq!(about, "Fix Tests, bun run dev, command");
    }

    #[test]
    fn watched_pull_requests_are_named_together() {
        let watch = |name: &str, number: u32| {
            json!({
                "kind": "monitor", "taskId": format!("{WATCH}github.com/{name}#{number}"),
                "description": format!("Watching pull request #{number}"),
            })
        };
        let (_, about) = said(json!([watch("a/b", 1), watch("a/b", 2), watch("a/b", 3)]));
        assert_eq!(about, "Watching pull requests #1, #2 and #3");
        // The numbers alone would not tell them apart.
        let (_, about) = said(json!([watch("a/b", 1), watch("a/c", 1)]));
        assert_eq!(about, "Watching pull requests github.com/a/b#1 and github.com/a/c#1");
        assert_eq!(said(json!([watch("a/b", 1)])).0, "Running · Watching pull request #1");
    }
}

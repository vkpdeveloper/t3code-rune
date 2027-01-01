//! Every agent a thread started, as the tree the subagents panel lists. Follows
//! `deriveThreadSubagentsOverview` and `subagentRuntime.ts`.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use t3_core::ThreadRef;
use t3_store::{
    Relationship, Run, Status, Store, Subagent, Thread, Timestamp, Workflow, WorkflowAgent,
};

use crate::problem;

/// A request can outlive the run. Stop and timing still use the actual run state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AgentStatus {
    NeedsApproval,
    NeedsInput,
    Run(Status),
}

impl AgentStatus {
    pub fn of(thread: Option<&Thread>, status: Status) -> Self {
        match thread.filter(|thread| !thread.is_provider_subagent()) {
            Some(thread) if thread.wants_approval() => Self::NeedsApproval,
            Some(thread) if thread.wants_input() => Self::NeedsInput,
            _ => Self::Run(status),
        }
    }

    pub fn needs_user(self) -> bool {
        !matches!(self, Self::Run(_))
    }
}

/// One agent in the list.
pub(crate) struct Agent<'a> {
    pub key: String,
    pub depth: usize,
    pub record: Option<&'a Subagent>,
    pub thread: Option<&'a Thread>,
    pub thread_id: Option<&'a str>,
    /// Its thread started again since the record ended, so the record's report is out of date.
    pub restarted: bool,
    pub status: AgentStatus,
    pub active: bool,
    pub subtree_active: bool,
    /// Its account ran into a limit, and nothing is planned for when that ends.
    pub limited: bool,
    /// It or one below it waits for the person.
    needs_user: bool,
    /// How many of those right below it are not finished.
    pub busy_children: usize,
    pub started: Option<Timestamp>,
    pub ended: Option<Timestamp>,
    pub updated: Option<Timestamp>,
    began: i64,
    recent: i64,
}

impl<'a> Agent<'a> {
    /// Nothing happens here until the person does something.
    pub fn is_stuck(&self) -> bool {
        self.status.needs_user() || self.limited
    }

    pub fn is_finished(&self) -> bool {
        !self.subtree_active && !self.needs_user
    }

    pub fn workflow(&self) -> Option<&'a Workflow> {
        self.record.filter(|record| record.remote_child.is_none())?.workflow.as_ref()
    }
}

#[derive(Default)]
pub(crate) struct Overview<'a> {
    pub agents: Vec<Agent<'a>>,
    /// How many of `agents` come before the teams that are finished.
    pub live: usize,
    /// Agents the members of a workflow started, by the member's thread.
    pub under_members: HashMap<&'a str, Vec<Agent<'a>>>,
    pub counts: Counts,
}

impl<'a> Overview<'a> {
    pub fn everyone(&self) -> impl Iterator<Item = &Agent<'a>> {
        self.agents.iter().chain(self.under_members.values().flatten())
    }
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Counts {
    pub waiting: usize,
    pub working: usize,
    pub done: usize,
    pub failed: usize,
    pub stopped: usize,
    pub idle: usize,
}

impl Counts {
    fn add(&mut self, agent: &Agent) {
        use AgentStatus::*;
        *match agent.status {
            _ if agent.limited => &mut self.waiting,
            NeedsInput | NeedsApproval => &mut self.waiting,
            Run(Status::Pending | Status::Running | Status::Waiting) => &mut self.working,
            Run(Status::Completed) => &mut self.done,
            Run(Status::Failed) => &mut self.failed,
            Run(Status::Idle) => &mut self.idle,
            _ => &mut self.stopped,
        } += 1;
    }

    pub fn total(&self) -> usize {
        self.waiting + self.working + self.done + self.failed + self.stopped + self.idle
    }
}

/// The few states an agent is shown in.
pub(crate) fn plain_status(status: Status) -> Status {
    match status {
        Status::Preparing | Status::Starting | Status::Queued => Status::Pending,
        Status::RolledBack => Status::Interrupted,
        Status::Unknown => Status::Idle,
        status => status,
    }
}

fn thread_status(thread: &Thread) -> Status {
    plain_status(thread.activity_run_status.unwrap_or(thread.status))
}

/// What a child thread says about its agent once it did more than the record knows of.
pub(crate) struct Restart {
    pub status: Status,
    pub started: Option<Timestamp>,
    pub ended: Option<Timestamp>,
}

pub(crate) fn restart(record: &Subagent, thread: &Thread) -> Option<Restart> {
    if record.workflow.is_some() || plain_status(record.status).is_active() {
        return None;
    }
    let queued = (thread.status == Status::Queued).then_some(Status::Queued);
    let live = thread.activity_run_status.or(queued);
    let known = record.completed_at.unwrap_or(record.updated_at);
    let latest = thread.latest_run_requested_at.max(thread.latest_run_started_at);
    match live {
        Some(status) => Some(Restart {
            status: plain_status(status),
            started: thread.activity_run_started_at,
            ended: None,
        }),
        None if latest.is_some_and(|latest| latest > known) => Some(Restart {
            status: plain_status(thread.status),
            started: thread.latest_run_started_at,
            ended: thread.latest_run_completed_at,
        }),
        None => None,
    }
}

/// Whether `a` rather than `b` shows the state of the thread both were given to.
pub(crate) fn is_newer(a: &Subagent, b: &Subagent) -> bool {
    let rank = |record: &Subagent| match plain_status(record.status) {
        Status::Pending => 1,
        status if status.is_active() => 2,
        _ => 0,
    };
    let order = |record: &Subagent| {
        (rank(record), record.started_at.unwrap_or(record.updated_at), record.updated_at)
    };
    order(a) >= order(b)
}

/// An agent this thread owns, before it has its place in the tree.
struct Entry<'a> {
    key: String,
    thread: Option<&'a str>,
    record: Option<&'a Subagent>,
    /// What agents it launched name as their parent.
    launcher: Option<&'a str>,
}

struct Tree<'a> {
    agent: Agent<'a>,
    children: Vec<Tree<'a>>,
}

struct Builder<'a> {
    store: &'a Store,
    threads: HashMap<&'a str, &'a Thread>,
    by_parent: HashMap<&'a str, Vec<&'a Thread>>,
    entries: Vec<Entry<'a>>,
    launched: HashMap<&'a str, Vec<usize>>,
    placed: HashSet<usize>,
    visited: HashSet<&'a str>,
}

pub(crate) fn overview<'a>(
    store: &'a Store,
    root: &'a str,
    runs: &[Run],
    records: &'a [Subagent],
    threads: impl Iterator<Item = &'a Arc<Thread>>,
) -> Overview<'a> {
    let undone: HashSet<&str> =
        runs.iter().filter(|run| run.status == Status::RolledBack).map(|run| &*run.id).collect();
    let is_undone =
        |record: &Subagent| record.run_id.as_deref().is_some_and(|run| undone.contains(run));
    let (gone, kept): (Vec<_>, Vec<_>) = records.iter().partition(|record| is_undone(record));

    // One agent can be asked several times; only its latest task counts.
    let mut latest: Vec<&Subagent> = Vec::new();
    let mut by_thread: HashMap<String, usize> = HashMap::new();
    for record in kept {
        let Some(place) = place_of(record) else {
            latest.push(record);
            continue;
        };
        match by_thread.get(&place) {
            Some(&index) => {
                if is_newer(record, latest[index]) {
                    latest[index] = record;
                }
            }
            None => {
                by_thread.insert(place, latest.len());
                latest.push(record);
            }
        }
    }

    let mut builder = Builder {
        store,
        threads: HashMap::new(),
        by_parent: HashMap::new(),
        entries: Vec::new(),
        launched: HashMap::new(),
        placed: HashSet::new(),
        visited: HashSet::from([root]),
    };
    for thread in threads {
        let lineage = &thread.lineage;
        if lineage.relationship_to_parent != Some(Relationship::Subagent) || lineage.side_chat {
            continue;
        }
        builder.threads.insert(&thread.id, thread);
        if let Some(parent) = lineage.parent_thread_id.as_deref().filter(|id| *id != &*thread.id) {
            builder.by_parent.entry(parent).or_default().push(thread);
        }
    }
    let members: Vec<&str> = latest
        .iter()
        .filter_map(|record| record.workflow.as_ref())
        .flat_map(member_threads)
        .collect();
    builder.visited.extend(&members);
    builder.collect(root, &latest, &gone);

    let mut trees = builder.roots();
    let mut under_members = HashMap::new();
    for member in members {
        let children = builder.children_of(member, 1);
        if !children.is_empty() {
            under_members.insert(member, flatten(children));
        }
    }
    let mut counts = Counts::default();
    for tree in &mut trees {
        let Some(workflow) = tree.agent.workflow() else { continue };
        for id in member_threads(workflow) {
            if let Some(thread) = builder.threads.get(id) {
                tree.agent.subtree_active |= thread_status(thread).is_active();
                tree.agent.needs_user |= AgentStatus::of(Some(thread), thread.status).needs_user();
            }
            for child in under_members.get(id).into_iter().flatten() {
                tree.agent.subtree_active |= child.subtree_active;
                tree.agent.needs_user |= child.needs_user;
            }
        }
    }
    let (finished, live): (Vec<_>, Vec<_>) =
        trees.into_iter().partition(|tree| tree.agent.is_finished());
    let mut agents = flatten(live);
    let live = agents.len();
    let mut finished: Vec<_> = finished.into_iter().map(|tree| (tree.agent.recent, tree)).collect();
    finished
        .sort_by(|(a, one), (b, other)| b.cmp(a).then_with(|| one.agent.key.cmp(&other.agent.key)));
    agents.extend(finished.into_iter().flat_map(|(_, tree)| flatten(vec![tree])));
    agents.iter().chain(under_members.values().flatten()).for_each(|agent| counts.add(agent));
    Overview { agents, live, under_members, counts }
}

/// The thread an agent works in, here or on another machine.
fn place_of(record: &Subagent) -> Option<String> {
    if let Some(thread) = &record.child_thread_id {
        return Some(format!("thread:{thread}"));
    }
    let remote = record.remote_child.as_ref()?;
    Some(format!("remote:{}:{}", remote.environment_id, remote.thread_id))
}

fn member_threads(workflow: &Workflow) -> impl Iterator<Item = &str> {
    workflow.agents.iter().filter_map(|agent| agent.child_thread_id.as_deref())
}

/// The oldest first, whatever they do, so that nobody changes places while you look at them.
fn in_order(a: &Agent, b: &Agent) -> Ordering {
    a.began.cmp(&b.began).then_with(|| a.key.cmp(&b.key))
}

fn flatten<'a>(mut trees: Vec<Tree<'a>>) -> Vec<Agent<'a>> {
    trees.sort_by(|a, b| in_order(&a.agent, &b.agent));
    let mut agents = Vec::new();
    for tree in trees {
        agents.push(tree.agent);
        agents.extend(flatten(tree.children));
    }
    agents
}

impl<'a> Builder<'a> {
    fn collect(&mut self, root: &str, latest: &[&'a Subagent], gone: &[&'a Subagent]) {
        for &record in latest {
            let thread = record.child_thread_id.as_deref();
            if thread.is_some_and(|thread| self.visited.contains(thread)) {
                continue;
            }
            let key = place_of(record).unwrap_or_else(|| format!("subagent:{}", record.id));
            self.entries.push(Entry {
                key,
                thread,
                record: Some(record),
                launcher: Some(&record.id),
            });
        }
        let known: HashSet<&str> = latest
            .iter()
            .chain(gone)
            .filter_map(|record| record.child_thread_id.as_deref())
            .chain(self.visited.iter().copied())
            .collect();
        for &thread in self.by_parent.get(root).into_iter().flatten() {
            if known.contains(&*thread.id) {
                continue;
            }
            let launcher = thread.forked_from.as_ref().filter(|from| &*from.kind == "node");
            self.entries.push(Entry {
                key: format!("thread:{}", thread.id),
                thread: Some(&thread.id),
                record: None,
                launcher: launcher.and_then(|from| from.node_id.as_deref()),
            });
        }
        let launchers: HashSet<&str> =
            self.entries.iter().filter_map(|entry| entry.launcher).collect();
        for (index, entry) in self.entries.iter().enumerate() {
            let parent = entry
                .record
                .filter(|record| &*record.origin == "provider_native")
                .and_then(|record| record.parent_node_id.as_deref())
                .filter(|parent| launchers.contains(parent) && Some(*parent) != entry.launcher);
            if let Some(parent) = parent {
                self.launched.entry(parent).or_default().push(index);
            }
        }
    }

    fn roots(&mut self) -> Vec<Tree<'a>> {
        let nested: HashSet<usize> = self.launched.values().flatten().copied().collect();
        let working = |entry: &Entry| {
            let own = entry.record.is_some_and(|record| plain_status(record.status).is_active());
            let thread = entry.thread.and_then(|id| self.threads.get(id));
            own || thread.is_some_and(|thread| thread_status(thread).is_active())
        };
        // A resumed agent can hang under another one as well. Whoever is built first keeps it, so
        // working agents go first, and those launched in a circle last.
        let mut order: Vec<usize> = (0..self.entries.len()).collect();
        order.sort_by_key(|&index| (nested.contains(&index), !working(&self.entries[index])));
        order.into_iter().filter_map(|index| self.place(index, 0)).collect()
    }

    fn place(&mut self, index: usize, depth: usize) -> Option<Tree<'a>> {
        let entry = &self.entries[index];
        let (key, thread, record, launcher) =
            (entry.key.clone(), entry.thread, entry.record, entry.launcher);
        if thread.is_some_and(|thread| self.visited.contains(thread)) || !self.placed.insert(index)
        {
            return None;
        }
        Some(self.build(key, depth, thread, record, launcher))
    }

    fn children_of(&mut self, thread: &str, depth: usize) -> Vec<Tree<'a>> {
        let mut children = Vec::new();
        for child in self.by_parent.get(thread).cloned().unwrap_or_default() {
            if !self.visited.contains(&*child.id) {
                let key = format!("thread:{}", child.id);
                children.push(self.build(key, depth, Some(&child.id), None, None));
            }
        }
        children
    }

    fn build(
        &mut self,
        key: String,
        depth: usize,
        thread_id: Option<&'a str>,
        record: Option<&'a Subagent>,
        launcher: Option<&str>,
    ) -> Tree<'a> {
        self.visited.extend(thread_id);
        let thread = thread_id.and_then(|id| self.threads.get(id).copied()).or_else(|| {
            let remote = record?.remote_child.as_ref()?;
            let child = ThreadRef {
                environment: remote.environment_id.clone(),
                thread: remote.thread_id.clone(),
            };
            self.store.thread(&child).map(|it| &**it)
        });
        let launched = launcher.and_then(|launcher| self.launched.get(launcher)).cloned();
        let mut children: Vec<Tree> = launched
            .into_iter()
            .flatten()
            .filter_map(|index| self.place(index, depth + 1))
            .collect();
        if let Some(thread) = thread_id {
            children.extend(self.children_of(thread, depth + 1));
        }
        let mut agent = agent(key, depth, thread_id, thread, record);
        agent.busy_children = children.iter().filter(|it| !it.agent.is_finished()).count();
        agent.subtree_active |= children.iter().any(|child| child.agent.subtree_active);
        agent.needs_user |= children.iter().any(|child| child.agent.needs_user);
        Tree { agent, children }
    }
}

pub(crate) fn agent<'a>(
    key: String,
    depth: usize,
    thread_id: Option<&'a str>,
    thread: Option<&'a Thread>,
    record: Option<&'a Subagent>,
) -> Agent<'a> {
    let restart = record.zip(thread).and_then(|(record, thread)| restart(record, thread));
    let status = match (&restart, record, thread) {
        (Some(restart), ..) => restart.status,
        (None, Some(record), _) => plain_status(record.status),
        (None, None, Some(thread)) => thread_status(thread),
        (None, None, None) => Status::Idle,
    };
    let active = status.is_active();
    let (started, ended) = match (&restart, record, thread) {
        (Some(restart), ..) => (restart.started, restart.ended),
        (None, Some(record), _) => (record.started_at, record.completed_at),
        (None, None, Some(thread)) if active => (thread.working_since(), None),
        (None, None, Some(thread)) => (
            thread.latest_run_started_at.or(Some(thread.created_at)),
            thread.latest_run_completed_at,
        ),
        (None, None, None) => (None, None),
    };
    let status = AgentStatus::of(thread, status);
    let limited = !active && thread.is_some_and(problem::stopped_at_limit);
    let ended = ended.filter(|_| !active);
    let recorded = record.map(|record| record.updated_at);
    let changed = thread.map(|thread| thread.updated_at);

    Agent {
        key,
        depth,
        record,
        thread,
        thread_id,
        restarted: restart.is_some(),
        status,
        active,
        subtree_active: active,
        limited,
        needs_user: status.needs_user() || limited,
        busy_children: 0,
        started,
        ended: ended.filter(|_| !status.needs_user()),
        updated: changed.or(ended).or(recorded).or(started),
        // Not when it started last: asked again, it stays where it was.
        began: thread.map(|thread| thread.created_at).or(started).or(recorded).map_or(0, |at| at.0),
        recent: [started, ended, recorded, changed]
            .into_iter()
            .flatten()
            .max()
            .map_or(0, |at| at.0),
    }
}

/// An agent a workflow runs.
#[derive(Clone)]
pub(crate) struct Member<'a> {
    pub agent: &'a WorkflowAgent,
    pub status: Status,
    pub started: Option<Timestamp>,
    pub ended: Option<Timestamp>,
}

pub(crate) struct Phase<'a> {
    /// None for members that name no phase; those come last.
    pub index: Option<u32>,
    pub title: Option<&'a str>,
    pub members: Vec<Member<'a>>,
}

impl Phase<'_> {
    pub fn is_running(&self) -> bool {
        self.members.iter().any(|member| member.status.is_active())
    }

    pub fn settled(&self) -> usize {
        self.members.iter().filter(|member| member.status.is_terminal()).count()
    }

    pub fn started(&self) -> Option<Timestamp> {
        self.members.iter().filter_map(|member| member.started).min()
    }

    pub fn ended(&self) -> Option<Timestamp> {
        self.members.iter().filter_map(|member| member.ended).max()
    }
}

/// A workflow's members by phase. Phases nobody is in yet are left out.
pub(crate) fn phases<'a>(record: &'a Subagent, workflow: &'a Workflow) -> Vec<Phase<'a>> {
    let mut agents: Vec<&WorkflowAgent> = workflow.agents.iter().collect();
    agents.sort_by_key(|agent| agent.index);
    let mut phases: Vec<Phase> = Vec::new();
    for agent in agents {
        let named = agent.phase_title.as_deref();
        let phase = match phases.iter_mut().position(|phase| phase.index == agent.phase_index) {
            Some(at) => &mut phases[at],
            None => {
                let declared = workflow.phases.iter().find(|p| Some(p.index) == agent.phase_index);
                let title = declared.map(|phase| phase.title.as_str());
                phases.push(Phase { index: agent.phase_index, title, members: Vec::new() });
                phases.last_mut().expect("just pushed")
            }
        };
        phase.title = phase.title.or(named);
        phase.members.push(member(record, agent));
    }
    phases.sort_by_key(|phase| (phase.index.is_none(), phase.index));
    phases
}

fn member<'a>(record: &Subagent, agent: &'a WorkflowAgent) -> Member<'a> {
    let whole = plain_status(record.status);
    // Nobody reports the end of a member that was still waiting when its workflow ended.
    let status = match plain_status(agent.state) {
        _ if agent.stopped == Some(true) => Status::Cancelled,
        status if status.is_active() && whole.is_terminal() => whole,
        status => status,
    };
    let started = agent.started_at.map(Timestamp);
    let ended = agent.completed_at.map(Timestamp).or_else(|| {
        started.zip(agent.duration_ms).map(|(started, spent)| started.plus(spent as i64))
    });
    let ended = if status.is_active() { None } else { ended.or(record.completed_at) };
    Member { agent, status, started, ended }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn record(value: Value) -> Subagent {
        let mut fields = json!({
            "id": "a", "threadId": "root", "origin": "app_owned", "status": "completed",
            "updatedAt": "2026-01-01T00:00:10Z",
        });
        merge(&mut fields, value);
        serde_json::from_value(fields).unwrap()
    }

    fn thread(value: Value) -> Arc<Thread> {
        let mut fields = json!({
            "id": "t", "status": "idle",
            "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:10Z",
        });
        let parent = value["parent"].as_str().unwrap_or("root").to_owned();
        merge(&mut fields, value);
        fields["lineage"] = json!({
            "parentThreadId": parent, "relationshipToParent": "subagent", "rootThreadId": "root",
        });
        Arc::new(serde_json::from_value(fields).unwrap())
    }

    fn merge(into: &mut Value, from: Value) {
        let Value::Object(from) = from else { return };
        into.as_object_mut().unwrap().extend(from);
    }

    fn listed<'a>(overview: &'a Overview) -> Vec<(&'a str, usize)> {
        overview.agents.iter().map(|agent| (agent.key.as_str(), agent.depth)).collect()
    }

    #[test]
    fn an_agent_asked_twice_is_listed_once_with_what_it_does_now() {
        let records = [
            record(json!({ "id": "1", "childThreadId": "t", "status": "running" })),
            record(json!({ "id": "2", "childThreadId": "t", "updatedAt": "2026-01-02T00:00:00Z" })),
        ];
        let store = Store::default();
        let found = overview(&store, "root", &[], &records, [].iter());
        assert_eq!(listed(&found), [("thread:t", 0)]);
        assert_eq!(found.agents[0].status, AgentStatus::Run(Status::Running));
    }

    #[test]
    fn agents_nest_by_thread_and_by_launcher_and_finished_teams_come_last() {
        let records = [
            record(json!({ "id": "old", "childThreadId": "t1" })),
            record(json!({ "id": "native", "origin": "provider_native", "status": "running" })),
            record(
                json!({ "id": "helper", "origin": "provider_native", "parentNodeId": "native" }),
            ),
        ];
        let threads =
            [thread(json!({ "id": "t1" })), thread(json!({ "id": "t2", "parent": "t1" }))];
        let store = Store::default();
        let found = overview(&store, "root", &[], &records, threads.iter());
        let expected =
            [("subagent:native", 0), ("subagent:helper", 1), ("thread:t1", 0), ("thread:t2", 1)];
        assert_eq!(listed(&found), expected);
        assert_eq!(found.live, 2, "the helper is done, but the one it works for is not");
        assert_eq!(found.counts, Counts { working: 1, done: 2, idle: 1, ..Counts::default() });
    }

    #[test]
    fn agents_keep_their_places_until_their_whole_team_is_finished() {
        let ids = |status: [&str; 3]| {
            let threads = [
                thread(json!({"id":"a","status":status[0],"createdAt":"2026-01-01T00:00:01Z"})),
                thread(json!({"id":"b","status":status[1],"createdAt":"2026-01-01T00:00:02Z"})),
                thread(json!({"id":"b1","parent":"b","status":status[2]})),
            ];
            let store = Store::default();
            let found = overview(&store, "root", &[], &[], threads.iter());
            let ids: Vec<_> = found.agents.iter().map(|it| it.key.replace("thread:", "")).collect();
            (ids.join(" "), found.live)
        };
        assert_eq!(ids(["running", "running", "running"]), ("a b b1".into(), 3));
        assert_eq!(ids(["running", "completed", "running"]), ("a b b1".into(), 3));
        assert_eq!(ids(["completed", "running", "completed"]), ("b b1 a".into(), 2));
        assert_eq!(ids(["running", "completed", "completed"]), ("a b b1".into(), 1));
    }

    #[test]
    fn an_agent_at_its_limit_waits_for_the_person_until_a_resume_is_planned() {
        let at = |plan: Value| {
            let threads = [thread(json!({
                "status": "failed", "latestRunId": "r", "lastErrorClass": "usage_limit",
                "usageLimitResetAt": "2100-01-01T00:00:00Z", "limitRecovery": plan,
            }))];
            let store = Store::default();
            let found = overview(&store, "root", &[], &[], threads.iter());
            (found.agents[0].is_stuck(), found.live, found.counts.waiting)
        };
        assert_eq!(at(Value::Null), (true, 1, 1));
        let plan = json!({ "runId": "r", "resetAt": "2100-01-01T00:00:00Z", "autoResume": true });
        assert_eq!(at(plan), (false, 0, 0));
    }

    #[test]
    fn an_approval_in_a_nested_agent_keeps_its_whole_team_out_of_the_finished_ones() {
        let threads = [
            thread(json!({"id":"done"})),
            thread(json!({"id":"parent"})),
            thread(json!({"id":"child","parent":"parent", "pendingRuntimeRequest": {
                "id":"request", "kind":"command", "createdAt":"2026-01-01T00:00:00Z", "blocking":true
            }})),
        ];
        let store = Store::default();
        let found = overview(&store, "root", &[], &[], threads.iter());
        assert_eq!(listed(&found), [("thread:parent", 0), ("thread:child", 1), ("thread:done", 0)]);
        assert_eq!(found.live, 2);
    }

    #[test]
    fn an_open_request_outlives_a_stopped_run_without_restarting_it() {
        let store = Store::default();
        let records = [record(json!({"childThreadId":"t","status":"interrupted"}))];
        for (kind, expected) in
            [("user_input", AgentStatus::NeedsInput), ("command", AgentStatus::NeedsApproval)]
        {
            let threads = [thread(json!({
                "status":"interrupted", "pendingRuntimeRequest": {
                    "id":"request","kind":kind,"createdAt":"2026-01-01T00:00:00Z","userOnly":true
                }
            }))];
            let found = overview(&store, "root", &[], &records, threads.iter());
            assert_eq!(found.agents[0].status, expected);
            assert!(!found.agents[0].active);
            assert_eq!(found.counts, Counts { waiting: 1, ..Counts::default() });
            assert_eq!(found.counts.total(), 1);
        }
        let answered = [thread(json!({"status":"interrupted"}))];
        let found = overview(&store, "root", &[], &records, answered.iter());
        assert_eq!(found.counts, Counts { stopped: 1, ..Counts::default() });
    }

    #[test]
    fn agents_of_an_undone_turn_are_gone_with_their_threads() {
        let runs: Vec<Run> =
            vec![serde_json::from_value(json!({ "id": "r", "status": "rolled_back" })).unwrap()];
        let records = [record(json!({ "runId": "r", "childThreadId": "t" }))];
        let threads = [thread(json!({ "id": "t" }))];
        assert!(
            overview(&Store::default(), "root", &runs, &records, threads.iter()).agents.is_empty()
        );
    }

    #[test]
    fn a_finished_agent_follows_its_thread_when_it_starts_again() {
        let records = [record(json!({ "childThreadId": "t" }))];
        let threads = [thread(json!({
            "id": "t", "activityRunStatus": "running",
            "activityRunStartedAt": "2026-01-01T00:01:00Z",
        }))];
        let store = Store::default();
        let found = overview(&store, "root", &[], &records, threads.iter());
        let agent = &found.agents[0];
        assert!(agent.restarted && agent.active && agent.ended.is_none());
    }

    #[test]
    fn launching_in_a_circle_still_lists_everyone_once() {
        let native = |id, parent| {
            record(json!({ "id": id, "origin": "provider_native", "parentNodeId": parent }))
        };
        let records = [native("a", "b"), native("b", "a")];
        assert_eq!(overview(&Store::default(), "root", &[], &records, [].iter()).agents.len(), 2);
    }

    #[test]
    fn members_end_with_their_workflow() {
        let record = record(json!({
            "completedAt": "2026-01-01T00:00:10Z",
            "workflow": { "phases": [{ "index": 1, "title": "Check" }], "agents": [
                { "index": 2, "label": "b", "state": "running", "phaseIndex": 1 },
                { "index": 1, "label": "a", "state": "failed", "phaseIndex": 0 },
                { "index": 3, "label": "c", "state": "queued", "stopped": true },
            ] },
        }));
        let phases = phases(&record, record.workflow.as_ref().unwrap());
        let seen: Vec<_> =
            phases.iter().map(|p| (p.index, p.title, p.members[0].status, p.settled())).collect();
        assert_eq!(
            seen,
            [
                (Some(0), None, Status::Failed, 1),
                (Some(1), Some("Check"), Status::Completed, 1),
                (None, None, Status::Cancelled, 1),
            ]
        );
    }
}

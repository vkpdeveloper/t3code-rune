//! One environment's projects and threads: the compact shell stream, decoded and applied.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value, json};

use crate::model::{Project, Status, Thread, VisibleMessage};
use crate::next_revision;
use crate::status::{ChildRequest, child_requests};
use crate::wire::{Id, Timestamp, record};

const BACKGROUND_WORK_RUNNING: &str = "background_work_running";
/// The server's log leaves out rows it rebuilt, so what it misses grows with the age of the list.
const RESUME_WITHIN_MS: i64 = 12 * 60 * 60 * 1000;

pub fn is_background_work_refusal(error: &t3_core::RpcError) -> bool {
    matches!(error, t3_core::RpcError::Failed(data) if data["code"] == BACKGROUND_WORK_RUNNING)
}

type ThreadChange = Box<dyn Fn(&mut Thread, Timestamp, bool)>;

/// A change shown before the server confirms it.
struct Overlay {
    job: u64,
    thread: Id,
    change: ThreadChange,
    made: Timestamp,
    /// The command's place in the event log, once accepted. The overlay goes when the stream has
    /// caught up with it.
    sequence: Option<u64>,
}

/// Where the last whole list came from. Only changes to that list can be asked for later.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Origin {
    /// The server's build and this app's, which leaves out fields it does not know.
    build: String,
    at: Timestamp,
}

/// What one environment's sidebar knows. Kept, marked stale, while the server is out of reach.
#[derive(Default)]
pub struct Shell {
    /// What its machine was last called.
    pub(crate) label: String,
    loaded: bool,
    stale: bool,
    pub(crate) synchronized: bool,
    error: Option<String>,
    sequence: u64,
    event_log: Option<Id>,
    /// What the next whole list will be from. None when the server did not say.
    build: Option<String>,
    origin: Option<Origin>,
    /// Asked only for what changed since `sequence`.
    resuming: bool,
    revision: u64,
    projects: BTreeMap<Id, Arc<Project>>,
    /// As the server sent them.
    threads: BTreeMap<Id, Arc<Thread>>,
    /// The same rows with their overlays, for those that have any.
    shown: BTreeMap<Id, Arc<Thread>>,
    archived: Option<BTreeMap<Id, Arc<Thread>>>,
    overlays: Vec<Overlay>,
    children: OnceCell<BTreeMap<Id, Vec<Id>>>,
    /// Only these children can raise a request on an ancestor.
    asking: BTreeSet<Id>,
    pub(crate) child_requests: BTreeMap<Id, ChildRequest>,
}

/// One entry of the shell stream. Decoded off the UI thread.
#[derive(Debug)]
pub(crate) enum ShellEvent {
    Snapshot(Box<Snapshot>),
    Cursor(u64),
    Project(u64, Box<Project>),
    ProjectRemoved(u64, Id),
    /// False when the thread now lives in the archive.
    Thread(u64, Box<Thread>, bool),
    Patched(u64, Id, Map<String, Value>),
    Progress(u64, Id, Progress),
    ThreadRemoved(u64, Id),
    SnapshotRequired,
    /// Everything up to this place in the log has been sent.
    Synchronized(u64, Option<Id>),
}

#[derive(Debug)]
pub(crate) struct Snapshot {
    sequence: u64,
    event_log: Option<Id>,
    projects: Vec<Project>,
    threads: BTreeMap<Id, Arc<Thread>>,
    asking: BTreeSet<Id>,
    /// Set on a late report of the repositories behind these folders. It changes nothing else.
    resolved_roots: Option<Vec<String>>,
}

// An explicit field keeps the on-disk format while letting serde stream the rows
// directly into their final types without buffering an internally tagged enum.
#[derive(Serialize, Deserialize)]
enum SavedKind {
    #[serde(rename = "snapshot")]
    Snapshot,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SavedShell {
    kind: SavedKind,
    snapshot: SavedRows,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedRows {
    snapshot_sequence: u64,
    event_log_id: Option<Id>,
    #[serde(default)]
    origin: Option<Origin>,
    projects: Vec<Arc<Project>>,
    #[serde(serialize_with = "without_nulls")]
    threads: Vec<Arc<Thread>>,
}

/// Most of a thread's fields are empty, and one left out reads back as empty.
fn without_nulls<S: Serializer>(threads: &[Arc<Thread>], to: S) -> Result<S::Ok, S::Error> {
    to.collect_seq(threads.iter().map(|thread| {
        let mut row = serde_json::to_value(&**thread).unwrap_or_default();
        if let Value::Object(row) = &mut row {
            row.retain(|_, value| !value.is_null());
        }
        row
    }))
}

impl SavedShell {
    pub(crate) fn origin(&self) -> Option<Origin> {
        self.snapshot.origin.clone()
    }

    pub(crate) fn into_event(self) -> ShellEvent {
        let rows = self.snapshot;
        let mut asking = BTreeSet::new();
        let threads = index_threads(rows.threads.into_iter(), &mut asking);
        ShellEvent::Snapshot(Box::new(Snapshot {
            sequence: rows.snapshot_sequence,
            event_log: rows.event_log_id,
            projects: rows.projects.into_iter().map(Arc::unwrap_or_clone).collect(),
            threads,
            asking,
            resolved_roots: None,
        }))
    }

    pub(crate) fn thread_ids(&self) -> impl Iterator<Item = &Id> {
        self.snapshot.threads.iter().map(|thread| &thread.id)
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Applied {
    Yes,
    /// The stream refers to something not held, so it has to start over.
    Resync,
}

fn index_threads(
    threads: impl Iterator<Item = Arc<Thread>>,
    asking: &mut BTreeSet<Id>,
) -> BTreeMap<Id, Arc<Thread>> {
    threads
        .map(|mut thread| {
            let row = Arc::make_mut(&mut thread);
            row.revision = next_revision();
            set_refusal(row, None);
            if asking_child(row) {
                asking.insert(row.id.clone());
            }
            (row.id.clone(), thread)
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProgressKind {
    Counts,
    Preview,
}

/// Frequent patches that cannot move a thread between runs or change a request.
/// Decode on the socket thread. Mixed or malformed patches use the full record decoder.
#[derive(Debug, Default)]
pub(crate) struct Progress {
    items: Option<u64>,
    visible: Option<u64>,
    updated: Option<Timestamp>,
    // Missing leaves the message alone, null clears it.
    message: Option<Option<VisibleMessage>>,
}

impl Progress {
    fn read(patch: &Map<String, Value>) -> Option<Self> {
        let mut progress = Self::default();
        for (key, value) in patch {
            match key.as_str() {
                "itemCount" => progress.items = Some(value.as_u64()?),
                "visibleItemCount" => progress.visible = Some(value.as_u64()?),
                "updatedAt" => progress.updated = Some(Timestamp::deserialize(value).ok()?),
                "latestVisibleMessage" => progress.message = Some(Option::deserialize(value).ok()?),
                _ => return None,
            }
        }
        Some(progress)
    }

    fn apply(self, row: &mut Arc<Thread>) -> bool {
        let items = self.items.unwrap_or(row.item_count);
        let visible = self.visible.unwrap_or(row.visible_item_count);
        let updated = self.updated.unwrap_or(row.updated_at);
        if (items, visible, updated) == (row.item_count, row.visible_item_count, row.updated_at)
            && self.message.as_ref().is_none_or(|msg| msg == &row.latest_visible_message)
        {
            return false;
        }
        let row = Arc::make_mut(row);
        row.item_count = items;
        row.visible_item_count = visible;
        row.updated_at = updated;
        if let Some(message) = self.message {
            row.latest_visible_message = message;
        }
        row.revision = next_revision();
        true
    }
}

impl ShellEvent {
    pub(crate) fn read(mut value: Value) -> Option<Self> {
        let sequence = value.get("sequence").and_then(Value::as_u64).unwrap_or(0);
        let id = |key: &str| value.get(key).and_then(Value::as_str).map(Id::from);
        let active = value.get("location").and_then(Value::as_str) == Some("active");
        Some(match value.get("kind")?.as_str()? {
            "snapshot" => {
                let resolved_roots = value
                    .get("resolvedRepositoryIdentityRoots")
                    .and_then(|roots| Vec::deserialize(roots).ok());
                let snapshot = value.get_mut("snapshot")?;
                // Build the initial index on the socket thread. A late repository report
                // only updates projects, even when the server repeats all its threads.
                let mut asking = BTreeSet::new();
                let threads = if resolved_roots.is_some() {
                    BTreeMap::new()
                } else {
                    let threads = rows(snapshot, "threads").filter_map(read_thread).map(Arc::new);
                    index_threads(threads, &mut asking)
                };
                Self::Snapshot(Box::new(Snapshot {
                    sequence: snapshot.get("snapshotSequence").and_then(Value::as_u64).unwrap_or(0),
                    event_log: snapshot.get("eventLogId").and_then(Value::as_str).map(Id::from),
                    projects: rows(snapshot, "projects").filter_map(read_project).collect(),
                    threads,
                    asking,
                    resolved_roots,
                }))
            }
            "cursor" => Self::Cursor(sequence),
            "project.updated" => {
                Self::Project(sequence, Box::new(read_project(value.get_mut("project")?.take())?))
            }
            "project.removed" => Self::ProjectRemoved(sequence, id("projectId")?),
            "thread.updated" => {
                let thread = read_thread(value.get_mut("thread")?.take())?;
                Self::Thread(sequence, Box::new(thread), active)
            }
            "thread.patched" if active => {
                let id = id("threadId")?;
                let Value::Object(patch) = value.get_mut("patch")?.take() else { return None };
                match Progress::read(&patch) {
                    Some(progress) => Self::Progress(sequence, id, progress),
                    None => Self::Patched(sequence, id, patch),
                }
            }
            "thread.patched" | "thread.removed" => Self::ThreadRemoved(sequence, id("threadId")?),
            "snapshot-required" => Self::SnapshotRequired,
            "synchronized" => Self::Synchronized(
                value.get("throughSequence").and_then(Value::as_u64).unwrap_or(0),
                id("eventLogId"),
            ),
            _ if sequence > 0 => Self::Cursor(sequence),
            _ => return None,
        })
    }
}

fn rows(snapshot: &mut Value, key: &str) -> impl Iterator<Item = Value> {
    match snapshot.get_mut(key).map(Value::take) {
        Some(Value::Array(rows)) => rows.into_iter(),
        _ => Vec::new().into_iter(),
    }
}

fn read_project(row: Value) -> Option<Project> {
    let updated = row.get("updatedAt").is_some();
    let mut project: Project = record(row)?;
    if !updated {
        project.updated_at = project.created_at;
    }
    Some(project)
}

/// Restore compact fields from the decoded row so ids share storage and timestamps only
/// need parsing once. Explicit values, including zero, take precedence.
fn read_thread(row: Value) -> Option<Thread> {
    let updated = row.get("updatedAt").is_some();
    let provider = row.get("providerInstanceId").is_some();
    let count = row.get("visibleItemCount").is_some();
    let root = row.get("lineage").and_then(|lineage| lineage.get("rootThreadId")).is_some();
    let mut thread: Thread = record(row)?;
    if !updated {
        thread.updated_at = thread.settled_at.unwrap_or(thread.created_at);
    }
    if !provider {
        thread.provider_instance_id = thread.model_selection.instance_id.clone();
    }
    if !count {
        thread.visible_item_count = thread.item_count;
    }
    if !root {
        thread.lineage.root_thread_id = thread.id.clone();
    }
    Some(thread)
}

/// Puts `next` in `rows`, keeping the old row, revision and all, when nothing in it changed. Tells
/// whether something did.
macro_rules! put {
    ($rows:expr, $next:expr) => {{
        let mut next = $next;
        let old = $rows.get(&next.id);
        next.revision = old.map_or(0, |old| old.revision);
        let changed = old.is_none_or(|old| **old != next);
        if changed {
            next.revision = next_revision();
            $rows.insert(next.id.clone(), Arc::new(next));
        }
        changed
    }};
}

fn asking_child(thread: &Thread) -> bool {
    thread.lineage.parent_thread_id.is_some()
        && (thread.pending_runtime_request.is_some() || thread.needs_user_action())
}

fn set_refusal(next: &mut Thread, old: Option<&Thread>) {
    let prior = old.filter(|old| old.latest_run_id == next.latest_run_id);
    let refused = |row: &Thread| {
        row.status == Status::Failed
            && row.last_error_code.as_deref() == Some(BACKGROUND_WORK_RUNNING)
    };
    // Once the tasks are listed, their disappearance ends the refusal, even when the
    // latest run still carries its old error.
    next.background_work_refused = next.pending_background_tasks.is_empty()
        && next.latest_run_stop_requested != Some(true)
        && (prior.is_some_and(|old| old.background_work_refused)
            || (refused(next) && !prior.is_some_and(refused)));
}

impl Shell {
    /// Asks for the changes since the list held, or for the whole list when that may miss some.
    /// The rules are those of `packages/client-runtime/src/state/environmentShells.ts`.
    pub(crate) fn subscribe_payload(&mut self, build: Option<&str>) -> Value {
        let app = option_env!("T3CODE_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
        self.build = build.map(|build| format!("{build} {app}"));
        if self.loaded && !self.stale {
            self.set_stale();
        }
        let mut payload = json!({
            "requestCompletionMarker": true, "compactShell": true, "acceptShellDeltas": true
        });
        let is_current = |origin: &Origin| {
            let age = Timestamp::now().0 - origin.at.0;
            self.build.as_ref() == Some(&origin.build) && (0..RESUME_WITHIN_MS).contains(&age)
        };
        let log = self.event_log.as_ref();
        let log = log.filter(|_| self.loaded && self.origin.as_ref().is_some_and(is_current));
        self.resuming = log.is_some();
        if let Some(log) = log {
            payload["eventLogId"] = json!(log);
            payload["afterSequence"] = self.sequence.into();
        }
        payload
    }

    /// Makes the next request ask for the whole list.
    pub(crate) fn forget_origin(&mut self) {
        self.origin = None;
    }

    /// Takes a list off the disk, as old as it is.
    pub(crate) fn restore(&mut self, saved: ShellEvent, origin: Option<Origin>) {
        self.apply([saved]);
        self.origin = origin;
        self.set_stale();
    }

    fn put_thread(&mut self, mut next: Thread) -> bool {
        let old = self.threads.get(&next.id).map(Arc::as_ref);
        set_refusal(&mut next, old);
        if asking_child(&next) {
            self.asking.insert(next.id.clone());
        } else {
            self.asking.remove(&next.id);
        }
        put!(self.threads, next)
    }

    fn remove_thread(&mut self, id: &Id) -> bool {
        self.asking.remove(id);
        self.threads.remove(id).is_some()
    }

    pub(crate) fn command_result(
        &mut self,
        id: &str,
        command: &Value,
        result: &Result<Value, t3_core::RpcError>,
    ) {
        let refused = match result {
            Err(error) if is_background_work_refusal(error) => true,
            Ok(_) if command["type"] == "thread.stop" => false,
            _ => return,
        };
        if let Some(row) = self.threads.get_mut(id)
            && row.pending_background_tasks.is_empty()
            && row.background_work_refused != refused
        {
            let row = Arc::make_mut(row);
            row.background_work_refused = refused;
            row.revision = next_revision();
        }
    }

    /// Whether there is something to show: the server's answer, or what was saved of an earlier
    /// one, which is stale.
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// Whether this is what we last heard before losing the server.
    pub fn is_stale(&self) -> bool {
        self.stale
    }

    /// The current subscription has delivered its initial projects and caught up with changes.
    pub fn is_synchronized(&self) -> bool {
        self.synchronized
    }

    /// Why the server refused to send its projects and threads.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Changes whenever anything here does.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The last event of the server's log this reflects.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn project(&self, id: &str) -> Option<&Arc<Project>> {
        self.projects.get(id)
    }

    /// Every project, archived ones too, by id.
    pub fn projects(&self) -> impl ExactSizeIterator<Item = &Arc<Project>> {
        self.projects.values()
    }

    /// A previous command's reply can beat the shell update. Include those accepted
    /// changes in the replay check, but never the queued change itself.
    pub(crate) fn confirmed(&self, id: &str) -> Option<Arc<Thread>> {
        let mut row = self.threads.get(id)?.clone();
        for overlay in &self.overlays {
            if overlay.sequence.is_some() && &*overlay.thread == id {
                (overlay.change)(Arc::make_mut(&mut row), overlay.made, true);
            }
        }
        Some(row)
    }

    /// A thread as it should be shown: changes on their way to the server are already in it.
    /// Finds archived threads too once [`crate::load_archived`] has run.
    pub fn thread(&self, id: &str) -> Option<&Arc<Thread>> {
        self.shown
            .get(id)
            .or_else(|| self.threads.get(id))
            .or_else(|| self.archived.as_ref()?.get(id))
    }

    /// Every thread the server lists, by id: subagents, side chats and workflow steps too.
    /// [`Thread::is_listed`] tells which belong in a list. A thread being archived or deleted has
    /// `archived_at` set until the server drops it.
    pub fn threads(&self) -> impl ExactSizeIterator<Item = &Arc<Thread>> {
        self.threads.iter().map(|(id, thread)| self.shown.get(id).unwrap_or(thread))
    }

    /// Share the scan across the requests view, thread details and recursive agent lists.
    pub(crate) fn children(&self, parent: &str) -> Vec<&Arc<Thread>> {
        let index = self.children.get_or_init(|| {
            let mut index = BTreeMap::<Id, Vec<Id>>::new();
            for thread in self.threads() {
                if let Some(parent) = &thread.lineage.parent_thread_id
                    && !thread.is_archived()
                {
                    index.entry(parent.clone()).or_default().push(thread.id.clone());
                }
            }
            index
        });
        let Some(ids) = index.get(parent) else { return Vec::new() };
        let mut children: Vec<_> = ids.iter().filter_map(|id| self.thread(id)).collect();
        children
            .sort_unstable_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.id.cmp(&b.id)));
        children
    }

    /// None until [`crate::load_archived`] has run.
    pub fn archived(&self) -> Option<impl ExactSizeIterator<Item = &Arc<Thread>>> {
        Some(self.archived.as_ref()?.values())
    }

    /// Even a cursor can confirm an optimistic change. Notify those immediately.
    pub(crate) fn progress_kind(&self, events: &[ShellEvent]) -> Option<ProgressKind> {
        if !self.overlays.is_empty() {
            return None;
        }
        let mut kind = ProgressKind::Counts;
        for event in events {
            match event {
                ShellEvent::Progress(_, _, patch) if patch.message.is_some() => {
                    kind = ProgressKind::Preview;
                }
                ShellEvent::Progress(..) | ShellEvent::Cursor(_) => {}
                _ => return None,
            }
        }
        Some(kind)
    }

    /// Takes in what arrived together. The server sends word of every event in its log, most of
    /// which change no row, so [`Shell::revision`] stays the same unless one did.
    pub(crate) fn apply(&mut self, events: impl IntoIterator<Item = ShellEvent>) -> Applied {
        let mut changed = false;
        let mut end = Applied::Yes;
        let mut progress_only = self.overlays.is_empty();
        for event in events {
            progress_only &= matches!(event, ShellEvent::Progress(..) | ShellEvent::Cursor(_));
            end = self.take(event, &mut changed);
            if end == Applied::Resync {
                break;
            }
        }
        let caught_up =
            |it: &Overlay| it.sequence.is_some_and(|sequence| sequence <= self.sequence);
        if changed && progress_only {
            // Counts and previews cannot change ancestry or outstanding requests.
            self.revision = next_revision();
        } else if changed || self.overlays.iter().any(caught_up) {
            self.settle_overlays();
        }
        end
    }

    fn take(&mut self, event: ShellEvent, changed: &mut bool) -> Applied {
        let sequence = match &event {
            ShellEvent::Snapshot(_) | ShellEvent::Synchronized(..) => u64::MAX,
            ShellEvent::SnapshotRequired => return Applied::Resync,
            ShellEvent::Cursor(sequence)
            | ShellEvent::Project(sequence, _)
            | ShellEvent::ProjectRemoved(sequence, _)
            | ShellEvent::Thread(sequence, ..)
            | ShellEvent::Patched(sequence, ..)
            | ShellEvent::Progress(sequence, ..)
            | ShellEvent::ThreadRemoved(sequence, _) => *sequence,
        };
        if sequence <= self.sequence {
            return Applied::Yes;
        }
        match event {
            ShellEvent::Snapshot(snapshot) => {
                self.apply_snapshot(*snapshot);
                *changed = true;
                return Applied::Yes;
            }
            ShellEvent::Synchronized(through, log) => {
                if std::mem::take(&mut self.resuming) {
                    // A new server run can accept the old cursor, but later events belong to its log.
                    if let Some(log) = log {
                        self.event_log = Some(log);
                    }
                    self.sequence = self.sequence.max(through);
                    (self.stale, self.error) = (false, None);
                    *changed = true;
                }
                self.synchronized = self.loaded && !self.stale;
                return Applied::Yes;
            }
            ShellEvent::SnapshotRequired => return Applied::Resync,
            ShellEvent::Cursor(_) => {}
            ShellEvent::Project(_, mut project) => {
                self.keep_repository(&mut project);
                *changed |= put!(self.projects, *project);
            }
            ShellEvent::ProjectRemoved(_, id) => *changed |= self.projects.remove(&id).is_some(),
            ShellEvent::Thread(_, thread, true) => {
                if let Some(archived) = &mut self.archived {
                    *changed |= archived.remove(&thread.id).is_some();
                }
                *changed |= self.put_thread(*thread);
            }
            ShellEvent::Thread(_, thread, false) => {
                *changed |= self.remove_thread(&thread.id);
                if let Some(archived) = &mut self.archived {
                    *changed |= put!(archived, *thread);
                }
            }
            ShellEvent::Progress(_, id, progress) => {
                let Some(row) = self.threads.get_mut(&id) else { return Applied::Resync };
                *changed |= progress.apply(row);
            }
            ShellEvent::Patched(_, id, patch) => {
                let Some(old) = self.threads.get(&id) else { return Applied::Resync };
                let Ok(Value::Object(mut row)) = serde_json::to_value(&**old) else {
                    return Applied::Resync;
                };
                row.extend(patch);
                let Some(next) = record::<Thread>(Value::Object(row)) else {
                    return Applied::Resync;
                };
                *changed |= self.put_thread(next);
            }
            ShellEvent::ThreadRemoved(_, id) => {
                *changed |= self.remove_thread(&id);
                if let Some(archived) = &mut self.archived {
                    *changed |= archived.remove(&id).is_some();
                }
            }
        }
        self.sequence = sequence;
        Applied::Yes
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot) {
        if let Some(roots) = &snapshot.resolved_roots {
            for project in snapshot.projects {
                let Some(held) = self.projects.get(&project.id) else { continue };
                let same_folder = held.workspace_root == project.workspace_root;
                let better = roots.contains(&project.workspace_root)
                    || held.repository_identity.is_none() && project.repository_identity.is_some();
                if same_folder && better {
                    let identity = project.repository_identity;
                    put!(
                        self.projects,
                        Project { repository_identity: identity, ..(**held).clone() }
                    );
                }
            }
            return;
        }
        (self.synchronized, self.resuming) = (false, false);
        self.origin = self.build.clone().map(|build| Origin { build, at: Timestamp::now() });
        let same_log = self.event_log == snapshot.event_log;
        let mut projects = std::mem::take(&mut self.projects);
        for mut next in snapshot.projects {
            self.projects.extend(projects.remove_entry(&next.id));
            self.keep_repository(&mut next);
            put!(self.projects, next);
        }
        let mut threads = snapshot.threads;
        // On reconnect preserve unchanged rows and their cached views.
        for (id, held) in &self.threads {
            let Some(entry) = threads.get_mut(id) else { continue };
            let next = Arc::make_mut(entry);
            if next.pull_requests.is_none() {
                next.pull_requests = held.pull_requests.clone();
            }
            set_refusal(next, Some(held));
            let revision = std::mem::replace(&mut next.revision, held.revision);
            if *next == **held {
                *entry = held.clone();
            } else {
                next.revision = revision;
            }
        }
        self.threads = threads;
        self.asking = snapshot.asking;
        (self.loaded, self.stale, self.error) = (true, false, None);
        self.sequence = snapshot.sequence;
        self.event_log = snapshot.event_log;
        if !same_log {
            // The database was replaced, so accepted changes are not coming.
            self.overlays.retain(|overlay| overlay.sequence.is_none());
        }
    }

    /// The server looks repositories up late; a project keeps its known one until it does.
    fn keep_repository(&self, next: &mut Project) {
        if next.repository_identity.is_none()
            && let Some(held) = self.projects.get(&next.id)
            && held.workspace_root == next.workspace_root
        {
            next.repository_identity = held.repository_identity.clone();
        }
    }

    /// Without the changes that are still on their way to the server.
    pub(crate) fn to_saved(&self) -> SavedShell {
        SavedShell {
            kind: SavedKind::Snapshot,
            snapshot: SavedRows {
                snapshot_sequence: self.sequence,
                event_log_id: self.event_log.clone(),
                origin: self.origin.clone(),
                projects: self.projects.values().cloned().collect(),
                threads: self.threads.values().cloned().collect(),
            },
        }
    }

    /// Whether the server lists the thread, which it does not for an archived one.
    pub(crate) fn lists(&self, thread: &str) -> bool {
        self.threads.contains_key(thread)
    }

    pub(crate) fn set_stale(&mut self) {
        self.stale = true;
        self.synchronized = false;
        self.revision = next_revision();
    }

    pub(crate) fn fail(&mut self, error: String) {
        self.error = Some(error);
        self.revision = next_revision();
    }

    /// Takes the reply of `orchestration.getArchivedShellSnapshot`.
    pub(crate) fn set_archived(&mut self, threads: Vec<Thread>) {
        let archived = self.archived.get_or_insert_default();
        let mut old = std::mem::take(archived);
        for thread in threads {
            archived.extend(old.remove_entry(&thread.id));
            put!(archived, thread);
        }
        self.revision = next_revision();
    }

    pub(crate) fn has_archived(&self) -> bool {
        self.archived.is_some()
    }

    pub(crate) fn show(
        &mut self,
        job: u64,
        thread: Id,
        change: impl Fn(&mut Thread, Timestamp, bool) + 'static,
    ) {
        let made = Timestamp::now();
        self.overlays.push(Overlay { job, thread, change: Box::new(change), made, sequence: None });
        self.settle_overlays();
    }

    /// Reports the end of a command: its place in the log, or None when it failed.
    pub(crate) fn settled(&mut self, job: u64, sequence: Option<u64>) {
        match sequence {
            Some(sequence) => {
                for overlay in self.overlays.iter_mut().filter(|overlay| overlay.job == job) {
                    overlay.sequence = Some(sequence);
                }
            }
            None => self.overlays.retain(|overlay| overlay.job != job),
        }
        self.settle_overlays();
    }

    fn settle_overlays(&mut self) {
        // Both server changes and optimistic edits can move or archive a child.
        self.children.take();
        self.overlays.retain(|it| it.sequence.is_none_or(|sequence| sequence > self.sequence));
        self.revision = next_revision();
        let mut before = std::mem::take(&mut self.shown);
        for overlay in &self.overlays {
            let id = &overlay.thread;
            let Some(base) = self.shown.get(id).or_else(|| self.threads.get(id)) else { continue };
            let mut thread = Thread::clone(base);
            (overlay.change)(&mut thread, overlay.made, overlay.sequence.is_some());
            self.shown.insert(id.clone(), Arc::new(thread));
        }
        for (id, thread) in &mut self.shown {
            let next = Arc::make_mut(thread);
            let old = before.remove(id).or_else(|| self.threads.get(id).cloned());
            next.revision = old.as_ref().map_or(0, |old| old.revision);
            match old {
                Some(old) if *old == *next => *thread = old,
                _ => next.revision = next_revision(),
            }
        }
        let find = |id: &str| self.shown.get(id).or_else(|| self.threads.get(id));
        // An optimistic action may dismiss a request before the server acknowledges it.
        let children = self
            .asking
            .iter()
            .filter(|id| !self.shown.contains_key(*id))
            .filter_map(|id| self.threads.get(id))
            .chain(self.shown.values());
        self.child_requests = child_requests(children, find);
    }
}

pub(crate) fn read_archived(mut snapshot: Value) -> Vec<Thread> {
    rows(&mut snapshot, "threads").filter_map(read_thread).collect()
}

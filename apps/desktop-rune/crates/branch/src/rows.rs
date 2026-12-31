//! What the pickers offer, in order. The view draws these and the keyboard walks them.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use rune::Tx;
use serde_json::json;
use t3_core::{App, EnvironmentId, ThreadRef, intent};
use t3_prefs::{server, t, t_in};
use t3_store::{Id, Project, Store};
use t3_ui::{Icon, Toast, toast};

use crate::draft::{self, Machine, Mode, move_draft};
use crate::logic::{self, Ref};
use crate::picker::{self, Column};
use crate::place::{self, Place};
use crate::{Branches, actions, checkout, pull_request};

#[derive(Clone)]
pub(crate) enum Act {
    Mode(Mode),
    Worktree {
        branch: Option<String>,
        path: String,
    },
    PullRequest(String),
    Create(String),
    Ref(Ref),
    LoadMore,
    Move(EnvironmentId, Id),
    /// Without a project, one is made there for threads that have none.
    Machine(EnvironmentId, Option<Id>),
    /// Clones the project to a machine that does not have it.
    AddToMachine,
    Balance,
}

pub(crate) enum Lead {
    Icon(Icon),
    Host(String),
    Machine(String),
    Project(EnvironmentId, Arc<Project>),
}

pub(crate) struct Row {
    pub key: String,
    pub label: String,
    pub lead: Option<Lead>,
    pub note: Option<String>,
    /// Its shortcut is shown on the row.
    pub command: Option<&'static str>,
    pub selected: bool,
    pub disabled_reason: Option<&'static str>,
    pub act: Act,
}

impl Row {
    fn new(key: impl Into<String>, label: String, lead: Lead, act: Act) -> Self {
        let (key, lead) = (key.into(), Some(lead));
        Self {
            key,
            label,
            lead,
            note: None,
            command: None,
            selected: false,
            disabled_reason: None,
            act,
        }
    }
}

fn filtered(rows: Vec<Row>, query: &str) -> Vec<Row> {
    let query = query.trim().to_lowercase();
    rows.into_iter().filter(|row| row.label.to_lowercase().contains(&query)).collect()
}

/// The rows of a column of the place picker.
pub(crate) fn column(app: &App, place: &Place, column: Column, query: &str) -> Vec<Row> {
    match column {
        Column::Project => filtered(projects(app, place), query),
        Column::Machine => filtered(machines(app, place), query),
        Column::Branch => {
            let mut rows = filtered(modes(app, place), query);
            if place.is_repo(app) {
                rows.extend(refs(app, place, query));
                let listing = checkout::get(app, place.environment(), place.cwd())
                    .map(|checkout| checkout.listing(query.trim()))
                    .unwrap_or_default();
                if listing.has_more {
                    let label = t(app, "Load more", &[]);
                    let row = Row::new("load-more", label, Lead::Icon(Icon::Plus), Act::LoadMore);
                    rows.push(Row { lead: None, ..row });
                }
            }
            rows
        }
    }
}

fn modes(app: &App, place: &Place) -> Vec<Row> {
    let disabled_reason = place.mode_lock();
    let mode = |key: &str, label, icon, mode| Row {
        selected: place.starts_worktree() == (mode == Mode::Worktree),
        disabled_reason,
        ..Row::new(key, label, Lead::Icon(icon), Act::Mode(mode))
    };
    let folder = if place.worktree.is_some() { Icon::FolderGit } else { Icon::Folder };
    let worktree = mode("worktree", t(app, "New worktree", &[]), Icon::FolderGit2, Mode::Worktree);
    let mut rows = vec![
        Row { command: Some("composer.toggleWorktree"), ..worktree },
        mode("local", place.checkout_label(app), folder, Mode::Local),
    ];
    if let Some((branch, path)) = actions::previous_worktree(app, place) {
        let label = match &branch {
            Some(branch) => t!(app, "Previous worktree ({branch})", branch = branch),
            None => t(app, "Previous worktree", &[]),
        };
        let act = Act::Worktree { branch, path };
        rows.push(Row::new("previous-worktree", label, Lead::Icon(Icon::FolderGit), act));
    }
    rows
}

/// A pull request to check out, the refs that match, and a new one by this name.
pub(crate) fn refs(app: &App, place: &Place, query: &str) -> Vec<Row> {
    let query = query.trim();
    let checkout = checkout::get(app, place.environment(), place.cwd());
    let listing = checkout.map(|checkout| checkout.listing(query)).unwrap_or_default();
    let shown = actions::shown_branch(app, place);
    let status = checkout::status(app, place.environment(), place.root());
    let host = status.and_then(|status| status.host.as_ref()).map(|(kind, _)| kind.clone());
    let mut rows = Vec::with_capacity(listing.refs.len() + 2);
    if let Some(reference) = logic::pull_request_reference(query) {
        let label = pull_request::checkout_label(app, place);
        let lead = Lead::Host(host.unwrap_or_default());
        let row = Row::new("pull-request", label, lead, Act::PullRequest(reference.clone()));
        rows.push(Row { note: Some(reference), ..row });
    }
    let matching = listing.refs.iter().filter(|item| logic::matches(&item.name, query));
    rows.extend(matching.map(|item| {
        // Remotes and local branches may share a name.
        let kind = if item.is_remote { "remote" } else { "ref" };
        let lead = Lead::Icon(Icon::GitBranch);
        Row {
            note: badge(app, place, item),
            selected: shown.as_ref() == Some(&item.name),
            disabled_reason: actions::ref_lock(app, place, item),
            ..Row::new(
                format!("{kind}:{}", item.name),
                item.name.clone(),
                lead,
                Act::Ref(item.clone()),
            )
        }
    }));
    let name = logic::new_ref_name(query);
    let taken = listing.refs.iter().any(|item| item.name == name);
    if !name.is_empty() && !taken && !place.starts_worktree() {
        let label = t!(app, "Create new ref \"{name}\"", name = &name);
        rows.push(Row::new("create", label, Lead::Icon(Icon::Plus), Act::Create(name)));
    }
    rows
}

fn badge(app: &App, place: &Place, item: &Ref) -> Option<String> {
    let elsewhere = item.worktree_path.as_deref().is_some_and(|path| path != place.root());
    let (context, word) = if item.current {
        ("git ref badge, the checked-out branch", "current")
    } else if elsewhere {
        ("git ref badge, checked out in another worktree", "worktree")
    } else if item.is_remote {
        ("git ref badge, a remote branch", "remote")
    } else if item.is_default {
        ("git ref badge, the default branch", "default")
    } else {
        return None;
    };
    Some(t_in(app, context, word, &[]))
}

pub(crate) fn cycle_host(app: &mut App, tx: &mut Tx) {
    if tx.key_repeat() {
        return;
    }
    let Some(thread) =
        t3_core::ChatPane::focused(tx).thread(app).cloned().or_else(|| actions::on_screen(app))
    else {
        return;
    };
    let Some(place) = Place::of(app, &thread) else { return };
    // Skip the picker's automatic balancing and clone actions.
    let hosts: Vec<_> = machines(app, &place)
        .into_iter()
        .filter_map(|row| match row.act {
            Act::Machine(id, project)
                if row.disabled_reason.is_none()
                    && (&id == place.environment() || app.environments.contains_key(&id)) =>
            {
                Some((id, project))
            }
            _ => None,
        })
        .collect();
    if hosts.len() < 2 {
        return;
    }
    let Some(at) = hosts.iter().position(|(id, _)| id == place.environment()) else { return };
    let (id, project) = hosts[(at + 1) % hosts.len()].clone();
    run(app, tx, &thread, Act::Machine(id, project));
}

fn machines(app: &App, place: &Place) -> Vec<Row> {
    let all = place::machines(app, place);
    let kept = place::keeps_machine(app, place.thread);
    let can_balance = place::can_balance(app, place);
    let balanced = can_balance && place.draft.is_some_and(|it| it.machine != Machine::Picked);
    let row = |(environment, project): (&EnvironmentId, Option<&Arc<Project>>)| Row {
        selected: !balanced && environment == place.environment(),
        disabled_reason: if place.started {
            Some("This thread has already started.")
        } else if environment == place.environment() {
            None
        } else if place.server.is_some() {
            Some("This thread already exists on the current machine.")
        } else {
            kept
        },
        ..Row::new(
            &**environment,
            place::machine_label(app, environment),
            Lead::Machine(place::machine_kind(app, environment)),
            Act::Machine(environment.clone(), project.map(|it| it.id.clone())),
        )
    };
    let auto = can_balance.then(|| {
        let label = t(app, "Auto balance", &[]);
        let row = Row::new("auto-balance", label, Lead::Icon(Icon::Scale), Act::Balance);
        Row { selected: balanced, ..row }
    });
    let add = place::can_add_to_machine(app, place).then(|| {
        let label = t(app, "Add to another machine", &[]);
        let row = Row::new("add-to-machine", label, Lead::Icon(Icon::Plus), Act::AddToMachine);
        Row { disabled_reason: kept, ..row }
    });
    auto.into_iter().chain(all.into_iter().map(row)).chain(add).collect()
}

/// One row for each repository, whatever machines have it, the busiest first. Picking one keeps
/// the machine when it can.
fn projects(app: &App, place: &Place) -> Vec<Row> {
    let store = app.get::<Store>();
    let mut latest: HashMap<(&EnvironmentId, &Id), t3_store::Timestamp> = HashMap::new();
    for (environment, thread) in store.threads() {
        let time = latest.entry((environment, &thread.project_id)).or_default();
        *time = (*time).max(thread.active_at());
    }
    struct Group<'a> {
        members: Vec<(&'a EnvironmentId, &'a std::sync::Arc<Project>)>,
        latest: t3_store::Timestamp,
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut by_repository: HashMap<String, usize> = HashMap::new();
    for (environment, project) in store.projects() {
        if server::is_scratch(app, environment, &project.workspace_root) {
            continue;
        }
        let known = project.repository_identity.as_ref().map(|it| it.canonical_key.to_string());
        let own = format!("{environment}/{}", project.id);
        let at = *by_repository.entry(known.unwrap_or(own)).or_insert_with(|| {
            groups.push(Group { members: Vec::new(), latest: t3_store::Timestamp::default() });
            groups.len() - 1
        });
        let used = latest.get(&(environment, &project.id)).copied().unwrap_or_default();
        groups[at].latest = groups[at].latest.max(used);
        groups[at].members.push((environment, project));
    }
    groups.sort_by_key(|group| std::cmp::Reverse(group.latest));
    let kept = place::keeps_machine(app, place.thread);
    let pinned = place::keeps_project(app, place.thread);
    let disabled_reason = |environment: &EnvironmentId, selected: bool| {
        kept.filter(|_| environment != place.environment()).or(pinned.filter(|_| !selected))
    };
    let row = |group: Group| {
        let here = |(environment, _): &&(&EnvironmentId, _)| *environment == place.environment();
        let is_own = |(environment, project): &&(&EnvironmentId, &std::sync::Arc<Project>)| {
            *environment == place.environment() && project.id == place.project.id
        };
        let own = group.members.iter().find(is_own);
        let target = own.or_else(|| group.members.iter().find(here)).or(group.members.first());
        let (environment, project) = target?;
        let lead = Lead::Project((*environment).clone(), (*project).clone());
        let act = Act::Move((*environment).clone(), project.id.clone());
        let key = format!("{environment}/{}", project.id);
        let row = Row::new(key, project.title.to_string(), lead, act);
        Some(Row {
            selected: own.is_some(),
            disabled_reason: disabled_reason(environment, own.is_some()),
            ..row
        })
    };
    let mut rows: Vec<Row> = groups.into_iter().filter_map(row).collect();
    rows.extend(no_project(app, place, disabled_reason));
    rows
}

/// The way back to a thread without a project: on this machine where it can, else the usual one.
fn no_project(
    app: &App,
    place: &Place,
    disabled_reason: impl FnOnce(&EnvironmentId, bool) -> Option<&'static str>,
) -> Option<Row> {
    let own = place.environment();
    let primary = server::primary_environment(app);
    let others = app.environments.keys().filter(|id| server::has_scratch(app, id));
    let environment = [Some(own), primary.as_ref()]
        .into_iter()
        .flatten()
        .find(|id| server::has_scratch(app, id))
        .or_else(|| others.min())?;
    let folder = app.get::<Store>().projects().find(|(at, project)| {
        *at == environment && server::is_scratch(app, at, &project.workspace_root)
    });
    let act = match folder {
        Some((_, project)) => Act::Move(environment.clone(), project.id.clone()),
        None => Act::Machine(environment.clone(), None),
    };
    let lead = Lead::Icon(Icon::MessageSquareDashed);
    let selected = place.is_scratch(app);
    Some(Row {
        selected,
        disabled_reason: disabled_reason(environment, selected),
        ..Row::new("no-project", t(app, "No project", &[]), lead, act)
    })
}

pub(crate) fn run(app: &mut App, tx: &mut Tx, thread: &ThreadRef, act: Act) {
    if !matches!(act, Act::LoadMore) {
        app.get_mut::<Branches>().making_scratch.remove(thread);
    }
    match act {
        Act::Mode(mode) => {
            picker::focus_column(app, Column::Branch);
            actions::set_mode(app, tx, thread, mode);
        }
        Act::Worktree { branch, path } => actions::enter_worktree(app, tx, thread, branch, path),
        Act::Ref(item) => actions::pick_ref(app, tx, thread, item),
        Act::Create(name) => actions::create_ref(app, tx, thread, &name),
        Act::PullRequest(reference) => {
            picker::close(app, tx);
            pull_request::open_pull_request_checkout(app, tx, thread, &reference);
        }
        Act::LoadMore => {
            let Some(place) = Place::of(app, thread) else { return };
            let (environment, cwd) = (place.environment().clone(), place.cwd().to_owned());
            let query = picker::query(app).trim().to_owned();
            checkout::load_more(app, &environment, &cwd, &query);
        }
        Act::Move(environment, project) => {
            let target = go(app, tx, thread, environment, &project);
            actions::focus_composer(app, tx, &target);
        }
        Act::Machine(environment, Some(project)) => {
            pick_machine(app, tx, thread, environment, &project);
        }
        Act::Machine(environment, None) => make_scratch(app, tx, thread, environment),
        Act::AddToMachine => {
            // Left open, it would take a press on the dialog as one outside itself.
            picker::close(app, tx);
            app.emit(tx, intent::AddToMachine(thread.clone()));
        }
        Act::Balance => {
            picker::close(app, tx);
            draft::unsettle(app, tx, thread);
            actions::focus_composer(app, tx, thread);
        }
    }
}

fn pick_machine(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    environment: EnvironmentId,
    project: &Id,
) {
    let target = go(app, tx, thread, environment, project);
    draft::settle(app, &target, Machine::Picked);
    actions::focus_composer(app, tx, &target);
}

pub(crate) struct ScratchPick {
    ticket: u64,
    environment: EnvironmentId,
    project: Option<Id>,
}

/// The destination of a switch still waiting for its workspace.
pub fn pending_machine<'a>(app: &'a App, thread: &ThreadRef) -> Option<&'a EnvironmentId> {
    Some(&app.try_get::<Branches>()?.making_scratch.get(thread)?.environment)
}

fn make_scratch(app: &mut App, tx: &mut Tx, thread: &ThreadRef, environment: EnvironmentId) {
    picker::close(app, tx);
    actions::focus_composer(app, tx, thread);
    if draft::draft(app, thread).is_none() {
        return;
    }
    let state = app.get_mut::<Branches>();
    let ticket = state.ticket();
    let pick = ScratchPick { ticket, environment: environment.clone(), project: None };
    state.making_scratch.insert(thread.clone(), pick);
    let from = thread.clone();
    t3_ui::after(app, Duration::from_secs(10), move |app, tx| {
        let detail = t(app, "The workspace took too long to load. Try again.", &[]);
        scratch_failed(app, tx, &from, ticket, detail);
    });
    let from = thread.clone();
    let method = "projects.ensureScratch";
    actions::request(app, tx, &environment, method, json!({}), move |app, tx, answer| {
        let value = match answer {
            Ok(value) => value,
            Err(error) => return scratch_failed(app, tx, &from, ticket, logic::failure(&error)),
        };
        let Some(id) = value["projectId"].as_str().filter(|id| !id.is_empty()) else {
            let detail = t(app, "The machine did not return a workspace.", &[]);
            return scratch_failed(app, tx, &from, ticket, detail);
        };
        scratch_created(app, tx, &from, ticket, id.into());
    });
}

fn scratch_created(app: &mut App, tx: &mut Tx, from: &ThreadRef, ticket: u64, project: Id) {
    let Some(pick) = app.get_mut::<Branches>().making_scratch.get_mut(from) else { return };
    if pick.ticket != ticket {
        return;
    }
    pick.project = Some(project);
    let target = pick.environment.clone();
    scratch_listed(app, tx, &target);
}

fn scratch_failed(app: &mut App, tx: &mut Tx, from: &ThreadRef, ticket: u64, detail: String) {
    let pending = &mut app.get_mut::<Branches>().making_scratch;
    if pending.get(from).is_some_and(|pick| pick.ticket == ticket) {
        pending.remove(from);
        let title = t(app, "Could not start without a project", &[]);
        toast(app, tx, Toast::error(title).description(detail));
    }
}

/// The RPC and the project list can arrive in either order. Moving before both arrive
/// leaves the draft without a workspace, so its manual machine choice cannot be saved.
pub(crate) fn scratch_listed(app: &mut App, tx: &mut Tx, environment: &EnvironmentId) {
    let pending = &app.get::<Branches>().making_scratch;
    if pending.is_empty() || !app.environments.contains_key(environment) {
        return;
    }
    let ready = pending
        .iter()
        .filter_map(|(from, pick)| {
            let project = pick.project.as_ref()?;
            if pick.environment != *environment
                || app.get::<Store>().project(environment, project).is_none()
            {
                return None;
            }
            Some((from.clone(), project.clone()))
        })
        .collect::<Vec<_>>();
    for (from, project) in ready {
        app.get_mut::<Branches>().making_scratch.remove(&from);
        if Place::of(app, &from).is_some_and(|place| place.is_editable()) {
            pick_machine(app, tx, &from, environment.clone(), &project);
        }
    }
}

fn go(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    environment: EnvironmentId,
    project: &Id,
) -> ThreadRef {
    picker::close(app, tx);
    let here = |place: Place| *place.environment() == environment && place.project.id == *project;
    if Place::of(app, thread).is_some_and(here) {
        return thread.clone();
    }
    if move_draft(app, tx, thread, &environment, project) {
        ThreadRef { environment, thread: thread.thread.clone() }
    } else {
        thread.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use serde_json::Value;
    use t3_core::Environment;
    use t3_store::fixtures::fill_machine;

    use super::*;

    /// Connects to a stand-in that never answers. What the machine has comes from the fixtures.
    fn connect(app: &mut App, id: &str) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut socket = tungstenite::accept(listener.accept().unwrap().0).unwrap();
            while socket.read().is_ok() {}
        });
        let client = t3_rpc::Client::connect(&url, |_| {}).unwrap();
        let (http_base, access_token) = (String::new(), String::new());
        let machine = Environment { label: id.into(), http_base, access_token, client };
        app.environments.insert(id.into(), machine);
        app.emit(&mut Tx::default(), intent::Connected(id.into()));
    }

    #[test]
    fn a_machine_lock_still_allows_local_projects_until_the_project_is_locked() {
        let mut app = App::default();
        t3_store::register(&mut app);
        crate::register(&mut app);
        let shown = t3_store::fixtures::fill(&mut app);
        let thread = ThreadRef { thread: "draft".into(), ..shown.long };
        draft::begin_draft(&mut app, &mut Tx::default(), &thread, shown.project);
        fill_machine(
            &mut app,
            "remote",
            json!([{"id":"away", "title":"Away", "workspaceRoot":"/away"}]),
        );
        let reason = |app: &App, label: &str| {
            let place = Place::of(app, &thread).unwrap();
            projects(app, &place)
                .into_iter()
                .find(|row| row.label == label)
                .unwrap()
                .disabled_reason
        };
        crate::keep_machine_while(&mut app, |_, _| Some("Machine lock"));
        assert_eq!(reason(&app, "Away"), Some("Machine lock"));
        assert_eq!(reason(&app, "harbor"), None);
        crate::keep_project_while(&mut app, |_, _| Some("Project lock"));
        assert_eq!(reason(&app, "harbor"), Some("Project lock"));
        assert_eq!(reason(&app, "atlas"), None);
    }

    #[test]
    fn server_threads_explain_machine_and_checkout_locks() {
        let mut app = App::default();
        t3_store::register(&mut app);
        crate::register(&mut app);
        let running = t3_store::fixtures::fill(&mut app).long;
        let empty = ThreadRef { thread: "new".into(), ..running.clone() };
        let tx = &mut Tx::default();
        t3_store::fixtures::patch(&mut app, tx, "new", json!({"projectId":"atlas"}));
        fill_machine(
            &mut app,
            "remote",
            json!([{
                "id":"clone", "title":"Atlas", "workspaceRoot":"/atlas",
                "repositoryIdentity":{"canonicalKey":"github.com/acme/atlas"}
            }]),
        );
        let place = Place::of(&app, &empty).unwrap();
        let hosts = machines(&app, &place);
        assert_eq!(hosts.iter().find(|row| row.selected).unwrap().disabled_reason, None);
        assert_eq!(
            hosts.iter().find(|row| row.key == "remote").unwrap().disabled_reason,
            Some("This thread already exists on the current machine.")
        );
        assert!(modes(&app, &place).iter().all(|row| row.disabled_reason.is_none()));

        t3_store::fixtures::patch(&mut app, tx, "new", json!({"worktreePath":"/tree"}));
        let place = Place::of(&app, &empty).unwrap();
        assert_eq!(
            modes(&app, &place)[0].disabled_reason,
            Some("This thread already has a worktree.")
        );

        let place = Place::of(&app, &running).unwrap();
        assert!(
            machines(&app, &place)
                .iter()
                .all(|row| row.disabled_reason == Some("This thread has already started."))
        );
        assert_eq!(
            modes(&app, &place)[0].disabled_reason,
            Some("You can’t change checkout mode after the thread starts.")
        );
        let base = Ref { is_default: true, ..Ref::default() };
        assert_eq!(
            actions::ref_lock(&app, &place, &base),
            Some("Stop the current turn to switch worktrees.")
        );
        assert_eq!(actions::ref_lock(&app, &place, &Ref::default()), None);
    }

    #[test]
    fn only_a_local_checkout_that_differs_from_the_thread_warns_on_input() {
        use t3_store::fixtures;
        let mut app = App::default();
        t3_store::register(&mut app);
        t3_prefs::register_in(&mut app, &std::env::temp_dir().join(t3_store::new_id().as_ref()));
        crate::register(&mut app);
        let thread = fixtures::fill(&mut app).long;
        connect(&mut app, &thread.environment);
        let mut tx = Tx::default();
        let key = (thread.environment.clone(), "/home/dev/atlas".to_owned());
        let checkout = |app: &mut App, branch: &str| {
            let checkout = app.get_mut::<Branches>().checkouts.entry(key.clone()).or_default();
            let status = checkout.status.get_or_insert_default();
            status.is_repo = true;
            status.branch = Some(branch.to_owned());
        };
        checkout(&mut app, "main");
        let notice = |app: &App, typed| crate::branch_notice(app, &thread, typed).is_some();
        assert!(!notice(&app, true)); // Own worktree.
        fixtures::patch(
            &mut app,
            &mut tx,
            &thread.thread,
            json!({"worktreePath":null,"branch":"topic"}),
        );
        assert!(!notice(&app, false));
        assert!(notice(&app, true));
        checkout(&mut app, "topic");
        assert!(!notice(&app, true));
        checkout(&mut app, "other");
        assert!(notice(&app, true));
    }

    #[test]
    fn a_machine_pick_waits_for_its_scratch_project_and_respects_a_newer_pick() {
        let mut app = App::default();
        let tx = &mut Tx::default();
        t3_store::register(&mut app);
        t3_ui::register(&mut app);
        crate::register(&mut app);
        connect(&mut app, "remote");
        let folder =
            |id: &str| json!([{ "id": id, "title": "No project", "workspaceRoot": "/scratch" }]);
        fill_machine(&mut app, "studio", folder("local"));
        let from = ThreadRef { environment: "studio".into(), thread: "draft".into() };
        let to = ThreadRef { environment: "remote".into(), ..from.clone() };
        draft::begin_draft(&mut app, tx, &from, "local".into());
        let choose = |app: &mut App, tx: &mut Tx| {
            run(app, tx, &from, Act::Machine(to.environment.clone(), None));
            app.get::<Branches>().making_scratch[&from].ticket
        };
        let first = choose(&mut app, tx);
        let second = choose(&mut app, tx);
        scratch_created(&mut app, tx, &from, first, "old".into());
        fill_machine(&mut app, "remote", folder("old"));
        app.emit(tx, t3_store::ShellChanged(to.environment.clone()));
        scratch_created(&mut app, tx, &from, second, "new".into());
        assert_eq!(pending_machine(&app, &from), Some(&to.environment));
        assert!(draft::draft(&app, &to).is_none());

        fill_machine(&mut app, "remote", folder("new"));
        app.emit(tx, t3_store::ShellChanged(to.environment.clone()));
        assert!(pending_machine(&app, &from).is_none());
        let moved = draft::draft(&app, &to).unwrap();
        assert_eq!(moved.machine, Machine::Picked);
        assert_eq!(&*moved.project, "new");
    }

    #[test]
    fn a_project_can_be_added_to_another_machine_then_cycled_between_them() {
        let mut app = App::default();
        t3_store::register(&mut app);
        t3_ui::register(&mut app);
        crate::register(&mut app);
        let project = |id: &str, identity: Value| {
            json!({ "id": id, "title": id, "workspaceRoot": format!("/code/{id}"),
                "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z",
                "repositoryIdentity": identity })
        };
        let url = "https://github.com/acme/atlas.git";
        let atlas =
            json!({ "canonicalKey": "github.com/acme/atlas", "locator": { "remoteUrl": url } });
        let here = json!([project("atlas", atlas.clone()), project("notes", Value::Null)]);
        connect(&mut app, "home");
        fill_machine(&mut app, "home", here);
        let thread = |id: &str| ThreadRef { environment: "home".into(), thread: id.into() };
        let (on_atlas, on_notes) = (thread("one"), thread("two"));
        draft::begin_draft(&mut app, &mut Tx::default(), &on_atlas, "atlas".into());
        draft::begin_draft(&mut app, &mut Tx::default(), &on_notes, "notes".into());
        let labels = |app: &App, thread: &ThreadRef| -> Vec<String> {
            let place = Place::of(app, thread).unwrap();
            machines(app, &place).into_iter().map(|row| row.label).collect()
        };
        assert_eq!(labels(&app, &on_atlas), ["home"]);

        connect(&mut app, "new");
        assert_eq!(labels(&app, &on_atlas), ["home"]);
        fill_machine(&mut app, "new", json!([]));
        assert_eq!(labels(&app, &on_atlas), ["home", "Add to another machine"]);
        assert_eq!(place::machines_to_add(&app, &on_atlas), [&EnvironmentId::from("new")]);
        // There is nothing to clone it from.
        assert_eq!(labels(&app, &on_notes), ["home"]);

        crate::keep_machine_while(&mut app, |_, _| Some("Machine lock"));
        let place = Place::of(&app, &on_atlas).unwrap();
        assert_eq!(machines(&app, &place)[1].disabled_reason, Some("Machine lock"));
        crate::keep_machine_while(&mut app, |_, _| None);

        fill_machine(&mut app, "new", json!([project("atlas-2", atlas)]));
        assert_eq!(labels(&app, &on_atlas), ["home", "new"]);

        app.route = t3_core::Route::Thread(on_atlas.clone());
        let mut tx = Tx::default();
        assert!(app.run_command("composer.cycleHost", &mut tx));
        let moved = ThreadRef { environment: "new".into(), ..on_atlas.clone() };
        assert_eq!(draft::draft(&app, &moved).unwrap().project, Id::from("atlas-2"));
        app.route = t3_core::Route::Thread(moved);
        app.run_command("composer.cycleHost", &mut tx);
        assert_eq!(draft::draft(&app, &on_atlas).unwrap().project, Id::from("atlas"));

        // The project is still cached after the other machine disconnects.
        app.route = t3_core::Route::Thread(on_atlas.clone());
        app.environments.remove("new");
        app.run_command("composer.cycleHost", &mut tx);
        assert!(draft::draft(&app, &on_atlas).is_some());
    }
}

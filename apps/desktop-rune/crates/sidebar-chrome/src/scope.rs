//! Which projects and environments the sidebar shows.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use rune::Tx;
use t3_core::{App, EnvironmentId, ThreadRef};
use t3_prefs::client::{self, ProjectGrouping, ProjectSort};
use t3_prefs::{server, ui_state};
use t3_store::{Id, Store};

use crate::groups::{self, ProjectGroup, Rules};

const SELECTED: &str = "sidebar.scope";
const HIDDEN: &str = "sidebar.hiddenEnvironments";
const ORDER: &str = "sidebar.projectOrder";

pub(crate) struct Filter {
    selected: Vec<String>,
    hidden: Vec<EnvironmentId>,
    order: Vec<String>,
    /// What the filter menu offers, by [`crate::Member::key`]. None for every project.
    pub(crate) offered: Option<HashSet<String>>,
    cache: RefCell<Option<(Stamp, Rc<Scope>)>>,
}

/// Everything a [`Scope`] is made from.
struct Stamp {
    shells: Vec<(EnvironmentId, u64)>,
    mode: ProjectGrouping,
    overrides: BTreeMap<String, ProjectGrouping>,
    sort: ProjectSort,
    primary: Option<EnvironmentId>,
}

pub struct Scope {
    /// Every project in the person's order, archived ones too.
    pub groups: Vec<ProjectGroup>,
    /// Keys of the projects the sidebar is narrowed to. Empty means all of them.
    pub selected: Vec<String>,
    pub hidden_environments: Vec<EnvironmentId>,
    /// The selected projects one by one, or `None` for all.
    projects: Option<HashSet<(EnvironmentId, Id)>>,
}

pub struct ScopeChanged;

impl Scope {
    /// A thread that disappeared cannot be placed in a selected project.
    pub fn contains_thread(&self, app: &App, thread: &ThreadRef) -> bool {
        match app.get::<Store>().thread(thread) {
            Some(row) => self.contains(&thread.environment, &row.project_id),
            None => {
                self.selected.is_empty() && !self.hidden_environments.contains(&thread.environment)
            }
        }
    }

    pub fn contains(&self, environment: &EnvironmentId, project: &Id) -> bool {
        !self.hidden_environments.contains(environment)
            && self
                .projects
                .as_ref()
                .is_none_or(|all| all.contains(&(environment.clone(), project.clone())))
    }

    /// The groups the sidebar is narrowed to, none when it shows all.
    pub fn selected_groups(&self) -> impl Iterator<Item = &ProjectGroup> {
        self.pickable().filter(|group| self.selected.contains(&group.key)).take(self.selected.len())
    }

    /// Projects to offer: pinned first, without archived ones.
    pub fn pickable(&self) -> impl Iterator<Item = &ProjectGroup> {
        let open = |pinned: bool| {
            self.groups.iter().filter(move |group| !group.archived && group.pinned == pinned)
        };
        open(true).chain(open(false))
    }

    pub fn group_of(&self, environment: &str, project: &str) -> Option<&ProjectGroup> {
        self.groups.iter().find(|group| group.contains(environment, project))
    }

    /// The same with only the projects that have one of these checkouts, by [`crate::Member::key`].
    pub fn within(&self, checkouts: &HashSet<String>) -> Self {
        let inside = |group: &&ProjectGroup| group.has_any(checkouts);
        let groups: Vec<ProjectGroup> = self.groups.iter().filter(inside).cloned().collect();
        let projects = groups.iter().flat_map(|group| &group.members);
        let projects = projects.map(|it| (it.environment.clone(), it.project.id.clone()));
        let chosen = |at: &(EnvironmentId, Id)| {
            self.projects.as_ref().is_none_or(|chosen| chosen.contains(at))
        };
        Self {
            projects: Some(projects.filter(chosen).collect()),
            selected: self.selected.clone(),
            hidden_environments: self.hidden_environments.clone(),
            groups,
        }
    }

    fn new(groups: Vec<ProjectGroup>, stored: &[String], hidden: &[EnvironmentId]) -> Self {
        // A project that is gone or archived stays stored and stops counting.
        let exists = |key: &&String| groups.iter().any(|g| g.key == **key && !g.archived);
        let selected: Vec<String> = stored.iter().filter(exists).cloned().collect();
        let members = groups
            .iter()
            .filter(|group| selected.contains(&group.key))
            .flat_map(|group| &group.members)
            .map(|member| (member.environment.clone(), member.project.id.clone()));
        let projects = (!selected.is_empty()).then(|| members.collect());
        Self { projects, groups, selected, hidden_environments: hidden.to_vec() }
    }
}

pub fn register(app: &mut App) {
    let filter = Filter {
        selected: ui_state::get(app, SELECTED).unwrap_or_default(),
        hidden: ui_state::get::<Vec<String>>(app, HIDDEN)
            .unwrap_or_default()
            .into_iter()
            .map(Into::into)
            .collect(),
        order: ui_state::get(app, ORDER).unwrap_or_default(),
        offered: None,
        cache: RefCell::default(),
    };
    app.insert(filter);
}

/// What the sidebar shows now. Rebuilt only when projects, threads or a setting change, so it is
/// cheap to call from a view.
pub fn scope(app: &App) -> Rc<Scope> {
    let (filter, store) = (app.get::<Filter>(), app.get::<Store>());
    let settings = client::settings(app);
    let primary = server::primary_environment(app);
    if let Some((from, scope)) = &*filter.cache.borrow()
        && from.mode == settings.sidebar_project_grouping_mode
        && from.overrides == settings.sidebar_project_grouping_overrides
        && from.sort == settings.sidebar_project_sort_order
        && from.primary == primary
        && from
            .shells
            .iter()
            .map(|(id, rev)| (id, *rev))
            .eq(store.shells().map(|(id, shell)| (id, shell.revision())))
    {
        return scope.clone();
    }
    let stamp = Stamp {
        shells: store.shells().map(|(id, shell)| (id.clone(), shell.revision())).collect(),
        mode: settings.sidebar_project_grouping_mode,
        overrides: settings.sidebar_project_grouping_overrides.clone(),
        sort: settings.sidebar_project_sort_order,
        primary,
    };
    let rules =
        Rules { mode: stamp.mode, overrides: &stamp.overrides, primary: stamp.primary.as_deref() };
    let projects = store
        .shells()
        .flat_map(|(env, shell)| shell.projects().map(|project| (env.clone(), project.clone())));
    let mut groups = groups::group(projects, &rules);
    match stamp.sort {
        ProjectSort::Manual => groups::sort_by_hand(&mut groups, &filter.order),
        sort => sort_by_time(store, &mut groups, sort == ProjectSort::CreatedAt),
    }
    let scope = Rc::new(Scope::new(groups, &filter.selected, &filter.hidden));
    filter.cache.replace(Some((stamp, scope.clone())));
    scope
}

/// By the newest thread in each project. One without threads goes by its own date.
fn sort_by_time(store: &Store, groups: &mut [ProjectGroup], created: bool) {
    let mut newest: HashMap<(&str, &str), i64> = HashMap::new();
    for (environment, thread) in store.threads() {
        if thread.is_archived() || !thread.is_listed() {
            continue;
        }
        let at = if created {
            thread.created_at
        } else {
            thread.latest_user_message_at.unwrap_or(thread.updated_at)
        };
        let entry = newest.entry((environment, &thread.project_id)).or_insert(i64::MIN);
        *entry = at.0.max(*entry);
    }
    groups::sort_by_rank(groups, |group| {
        let threads = group.members.iter();
        let threads = threads.filter_map(|m| newest.get(&(&*m.environment, &*m.project.id)));
        threads.max().copied().unwrap_or_else(|| {
            let project = &group.representative().project;
            if created { project.created_at.0 } else { project.updated_at.0 }
        })
    });
}

pub struct EnvironmentName {
    pub id: EnvironmentId,
    pub label: String,
}

/// Every environment the app knows, this machine's own first, then by name.
pub fn environments(app: &App) -> Vec<EnvironmentName> {
    let primary = server::primary_environment(app);
    let from_store = app.get::<Store>().shells().map(|(id, _)| id);
    let ids: HashSet<&EnvironmentId> = app.environments.keys().chain(from_store).collect();
    let label = |id| t3_store::machine_label(app, id).unwrap_or(id).to_owned();
    let mut all: Vec<EnvironmentName> =
        ids.into_iter().map(|id| EnvironmentName { id: id.clone(), label: label(id) }).collect();
    all.sort_by_cached_key(|e| {
        (Some(&e.id) != primary.as_ref(), e.label.to_lowercase(), e.id.clone())
    });
    all
}

/// Narrows the sidebar to these projects, by [`ProjectGroup::key`]. Empty shows all.
pub fn set_scope(app: &mut App, tx: &mut Tx, keys: Vec<String>) {
    let filter = app.get_mut::<Filter>();
    filter.cache.take();
    filter.selected.clone_from(&keys);
    ui_state::set(app, SELECTED, &keys);
    app.emit(tx, ScopeChanged);
    tx.animated();
}

/// Limits what the filter menu offers, by [`crate::Member::key`].
pub fn offer_only(app: &mut App, checkouts: Option<HashSet<String>>) {
    app.get_mut::<Filter>().offered = checkouts;
}

pub fn clear_scope(app: &mut App, tx: &mut Tx) {
    set_scope(app, tx, Vec::new());
}

/// Adds a project to the ones shown, or takes it out.
pub fn toggle_scope(app: &mut App, tx: &mut Tx, key: &str) {
    let mut keys = scope(app).selected.clone();
    let before = keys.len();
    keys.retain(|selected| selected != key);
    if keys.len() == before {
        keys.push(key.to_owned());
    }
    set_scope(app, tx, keys);
}

/// Hides these environments and shows every other one.
pub fn set_environments_hidden(app: &mut App, tx: &mut Tx, hidden: Vec<EnvironmentId>) {
    let known = environments(app);
    let scope = scope(app);
    let kept = keys_after_hiding(&scope.groups, &app.get::<Filter>().selected, &known, &hidden);
    let filter = app.get_mut::<Filter>();
    filter.hidden.clone_from(&hidden);
    let hidden: Vec<&str> = hidden.iter().map(|id| &**id).collect();
    ui_state::set(app, HIDDEN, &hidden);
    set_scope(app, tx, kept);
}

/// Drops projects that live only on hidden environments, which would leave an empty list. With
/// everything hidden the list is empty anyway, so the choice is kept for when they come back.
fn keys_after_hiding(
    groups: &[ProjectGroup],
    selected: &[String],
    known: &[EnvironmentName],
    hidden: &[EnvironmentId],
) -> Vec<String> {
    if known.iter().all(|environment| hidden.contains(&environment.id)) {
        return selected.to_vec();
    }
    let gone = |key: &String| {
        groups
            .iter()
            .any(|g| g.key == *key && g.members.iter().all(|m| hidden.contains(&m.environment)))
    };
    selected.iter().filter(|key| !gone(key)).cloned().collect()
}

/// Opens settings on a project, by [`ProjectGroup::key`]. The settings window is built on this
/// crate, so it listens for this.
pub struct OpenProjectSettings(pub Option<String>);

pub fn open_project_settings(app: &mut App, tx: &mut Tx, environment: &str, project: &str) {
    let key = scope(app).group_of(environment, project).map(|group| group.key.clone());
    app.emit(tx, OpenProjectSettings(key));
}

/// Saves the order used when projects are sorted by hand, by [`crate::Member::key`].
pub fn set_project_order(app: &mut App, tx: &mut Tx, order: Vec<String>) {
    let filter = app.get_mut::<Filter>();
    filter.cache.take();
    filter.order.clone_from(&order);
    ui_state::set(app, ORDER, &order);
    tx.animated();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;
    use t3_store::Project;

    use super::*;

    fn groups() -> Vec<ProjectGroup> {
        let project = |id: &str, root: &str, archived: Option<&str>| -> Arc<Project> {
            let project = json!({
                "id": id, "title": id, "workspaceRoot": root, "archivedAt": archived,
                "repositoryIdentity": { "canonicalKey": id },
                "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
            });
            Arc::new(serde_json::from_value(project).unwrap())
        };
        let all = [
            ("a", project("both", "/both", None)),
            ("b", project("both", "/both", None)),
            ("b", project("far", "/far", None)),
            ("a", project("old", "/old", Some("2026-01-02T00:00:00Z"))),
        ];
        let rules =
            Rules { mode: ProjectGrouping::Repository, overrides: &BTreeMap::new(), primary: None };
        groups::group(all.map(|(env, project)| (env.into(), project)), &rules)
    }

    fn keys(keys: &[&str]) -> Vec<String> {
        keys.iter().map(|key| (*key).to_owned()).collect()
    }

    #[test]
    fn projects_that_are_gone_or_archived_do_not_empty_the_list() {
        let scope = Scope::new(groups(), &keys(&["old", "deleted"]), &["b".into()]);
        assert!(scope.selected.is_empty());
        assert!(scope.contains(&"a".into(), &"both".into()));
        assert!(!scope.contains(&"b".into(), &"both".into()));

        let scope = Scope::new(groups(), &keys(&["far", "deleted"]), &[]);
        assert_eq!(scope.selected, ["far"]);
        assert!(scope.contains(&"b".into(), &"far".into()));
        assert!(!scope.contains(&"a".into(), &"both".into()));
    }

    #[test]
    fn some_checkouts_bring_their_whole_projects_and_the_filter_still_counts() {
        let all = Scope::new(groups(), &[], &[]);
        let one: HashSet<String> = ["b:/both".to_owned(), "b:/gone".to_owned()].into();
        let scope = all.within(&one);
        assert_eq!(scope.groups.len(), 1);
        assert!(scope.contains(&"a".into(), &"both".into()));
        assert!(!scope.contains(&"b".into(), &"far".into()));
        let filtered = Scope::new(groups(), &keys(&["far"]), &[]).within(&one);
        assert!(!filtered.contains(&"a".into(), &"both".into()));
        assert!(all.within(&HashSet::new()).groups.is_empty());
    }

    #[test]
    fn hiding_an_environment_drops_projects_found_only_there() {
        let known = ["a", "b"].map(|id| EnvironmentName { id: id.into(), label: id.into() });
        let selected = keys(&["both", "far", "deleted"]);
        let after = |hidden: &[&str]| {
            let hidden: Vec<EnvironmentId> = hidden.iter().map(|id| (*id).into()).collect();
            keys_after_hiding(&groups(), &selected, &known, &hidden)
        };
        assert_eq!(after(&["b"]), ["both", "deleted"]);
        assert_eq!(after(&["a", "b"]), selected);
    }

    #[test]
    fn project_menu_wraps_to_the_last_project() {
        use rune::{Env, Key, KeyEvent, Mods, Runtime, el};
        use std::time::Instant;
        let mut app = App::default();
        t3_ui::register(&mut app);
        t3_store::register(&mut app);
        register(&mut app);
        crate::scope_menu::register(&mut app);
        scope(&app);
        let mut group = groups().remove(0);
        group.pinned = false;
        let projects = (0..2000).map(|i| {
            let key = format!("project-{i}");
            ProjectGroup { key: key.clone(), title: key, ..group.clone() }
        });
        let mut filter = app.get_mut::<Filter>().cache.borrow_mut();
        filter.as_mut().unwrap().1 = Rc::new(Scope::new(projects.collect(), &[], &[]));
        drop(filter);
        let mut runtime = Runtime::new(
            app,
            |app, cx| {
                let trigger = crate::scope_menu::button(app).unwrap_or_else(el);
                app.compose(el().w_full().h_full().child(trigger), cx)
            },
            (900.0, 640.0),
            Env::new(true, 1.0),
        );
        runtime.frame(0.0);
        let start = Instant::now();
        runtime.click("sidebar-scope-button");
        println!("open {:?}, {} layout nodes", start.elapsed(), runtime.stats.layout_nodes);
        runtime.settle_all();
        runtime.frame(1.0 / 60.0);
        assert!(runtime.find("scope-project-0").is_some());
        assert!(runtime.find("scope-project-1999").is_none());
        for _ in 0..2 {
            let start = Instant::now();
            let event = KeyEvent { key: Key::Up, mods: Mods::NONE };
            runtime.key(event.clone());
            runtime.key_up(event);
            runtime.frame(1.0 / 60.0);
            println!("move {:?}, {} layout nodes", start.elapsed(), runtime.stats.layout_nodes);
            runtime.settle_all();
            runtime.frame(1.0 / 60.0);
        }
        runtime.click("scope-project-1999");
        assert_eq!(runtime.state.get::<Filter>().selected, ["project-1999"]);
    }
}

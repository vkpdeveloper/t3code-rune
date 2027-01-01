//! Where a thread works: its project, machine, checkout and branch.
//!
//! A new thread has no record on the server, so its choice lives here until the first message:
//!
//! ```ignore
//! begin_draft(app, tx, &thread, project);          // whoever makes the thread's id
//! toolbar(app, cx, &thread);                       // under the composer
//! match workspace(app, &thread) {                  // on send
//!     Ok(workspace) => launch_thread(app, tx, &env, NewThread { workspace, .. }, done),
//!     Err(why) => show(why),
//! };
//! ```
//!
//! The draft ends by itself once the thread has started. Call [`end_draft`] when it is thrown away.

mod actions;
mod checkout;
mod draft;
mod logic;
mod mismatch;
mod picker;
mod place;
mod pull_request;
mod repositories;
mod rows;
mod toolbar;

use std::collections::{HashMap, HashSet};

use t3_core::{App, EnvironmentId, ThreadRef, intent};
use t3_store::{Id, ShellChanged};

pub use draft::{
    Balancing, Draft, DraftMoved, Machine, Mode, PullRequestCheckout, balance_draft,
    balanced_machines, begin_draft, draft, end_draft, is_finding_base, is_same_repository,
    keep_machine_while, keep_project_while, launches, move_draft, move_draft_to_clone,
    show_balancing, start_beside, start_in_project, start_like, workspace,
};
pub use mismatch::branch_notice;
pub use place::{machine_label, machines_to_add, project_folder};
pub use pull_request::open_pull_request_checkout;
pub use rows::pending_machine;
pub use toolbar::toolbar;

/// Hold a subscription while the hover card is mounted, sharing it with the toolbar.
pub fn watch_checkout<'a>(
    app: &'a App,
    environment: &EnvironmentId,
    cwd: &str,
) -> Option<(rune::El, Option<&'a str>)> {
    app.try_get::<Branches>()?;
    if !app.environments.contains_key(environment) {
        return None;
    }
    let branch = checkout::status(app, environment, cwd)
        .filter(|status| status.is_repo)
        .and_then(|status| status.branch.as_deref())
        .filter(|name| !name.is_empty());
    Some((toolbar::watch(environment, cwd), branch))
}

/// The picker translates the reason only for rows it draws.
type LockReason = fn(&App, &ThreadRef) -> Option<&'static str>;

#[derive(Default)]
pub(crate) struct Branches {
    pub drafts: HashMap<ThreadRef, Draft>,
    pub checkouts: HashMap<(EnvironmentId, String), checkout::Checkout>,
    pub repositories: HashMap<(EnvironmentId, Id), Vec<repositories::Repository>>,
    pub notices: mismatch::Notices,
    /// Branches shown before the checkout reports them.
    pub holds: HashMap<ThreadRef, actions::Hold>,
    /// The latest pick of each thread. An older one still being confirmed gives way.
    pub picks: HashMap<ThreadRef, u64>,
    /// Drafts waiting for the target machine to list its "No project" folder.
    pub making_scratch: HashMap<ThreadRef, rows::ScratchPick>,
    pub tickets: u64,
    /// Drafts whose base branch is being looked for on the machine they moved to.
    pub carrying: HashSet<ThreadRef>,
    pub balancing: HashMap<ThreadRef, Balancing>,
    pub keeps_project: Option<LockReason>,
    pub keeps_machine: Option<LockReason>,
    pub picker: picker::Picker,
    /// The thread whose toolbar is drawn. The home page has no thread in its route.
    pub shown: Option<ThreadRef>,
    pub repository_filter: rune::TextEdit,
    pub base_branch: rune::TextEdit,
    pub dialog: Option<pull_request::Checkout>,
}

impl Branches {
    pub fn ticket(&mut self) -> u64 {
        self.tickets += 1;
        self.tickets
    }
}

/// What the branch toolbar has learned about this checkout. Unknown until status arrives.
pub fn is_git_repo(app: &App, thread: &ThreadRef) -> Option<bool> {
    let (_, cwd) = project_folder(app, thread)?;
    checkout::is_repo(app, &thread.environment, cwd)
}

/// A project's folder has its repository now, so what was known of it is out of date.
pub fn cloned(app: &mut App, environment: &EnvironmentId, project: &t3_store::Id) {
    let project = app.get::<t3_store::Store>().project(environment, project);
    if let Some(folder) = project.map(|it| it.workspace_root.clone()) {
        checkout::reload(app, environment, &folder);
    }
}

pub fn register(app: &mut App) {
    let drafts = draft::saved(app);
    app.insert(Branches { drafts, ..Branches::default() });
    app.on::<intent::Connected>(|app, _, intent::Connected(environment)| {
        checkout::reconnected(app, environment);
    });
    app.on::<ShellChanged>(|app, tx, ShellChanged(environment)| {
        draft::retire(app, tx, environment);
        actions::prune_holds(app);
        rows::scratch_listed(app, tx, environment);
    });
    app.command("composer.workspace", |app, tx| picker::open(app, tx, picker::Column::Project));
    app.command("composer.branch", |app, tx| picker::open(app, tx, picker::Column::Branch));
    app.command("composer.host", |app, tx| picker::open(app, tx, picker::Column::Machine));
    app.command("composer.cycleHost", rows::cycle_host);
    app.command("composer.toggleWorktree", actions::toggle_worktree);
    app.command("composer.previousWorktree", actions::use_previous_worktree);
}

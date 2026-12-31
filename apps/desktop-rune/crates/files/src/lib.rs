//! File tree, breadcrumbs, file actions.

mod actions;
mod breadcrumbs;
mod changes;
pub mod clipboard;
mod disk;
mod keys;
mod load;
mod menu;
pub mod open_in;
mod path;
mod row;
mod selection;
mod shift;
mod state;
mod tree;
mod view;

pub use actions::{copy_file, download, download_file, drag_file, reveal_in_file_manager};
pub use breadcrumbs::breadcrumbs;
use rune::{Cx, El, Tx};
pub use state::Root;
use t3_core::intent::{Connected, OpenPanel, Panel};
use t3_core::{App, ThreadRef};
use t3_store::DetailChanged;

/// A file selected in the tree can replace the last preview in the same panel.
pub struct PreviewFile {
    pub thread: ThreadRef,
    pub path: String,
}

/// The person asked for the files of this thread's folder to be read again.
pub struct Refreshed(pub ThreadRef);

/// Files being dragged out of a tree, for others to accept.
#[derive(Clone, Debug, PartialEq)]
pub struct FileDrag {
    pub thread: ThreadRef,
    /// Folder at drag start, before a branch or worktree change.
    pub cwd: std::sync::Arc<str>,
    /// Relative to the thread's folder.
    pub paths: Vec<std::sync::Arc<str>>,
}

impl FileDrag {
    /// The files as the composer writes them.
    pub fn mentions(&self) -> String {
        actions::mentions(&self.paths)
    }
}

pub fn register(app: &mut App) {
    app.insert(state::Files::default());
    load::background(
        app,
        || {
            clipboard::clean(&t3_prefs::state_dir().join("file-copies"));
            open_in::on_path()
        },
        |app, _, found| app.insert(found),
    );
    app.on::<Connected>(|app, tx, connected| load::connected(app, tx, &connected.0));
    app.on::<DetailChanged>(|app, tx, changed| load::work_done(app, tx, &changed.0));
    app.on::<OpenPanel>(|app, tx, open| {
        if let Panel::File { path, .. } = &open.panel {
            follow(app, tx, &open.thread, path);
        }
    });
}

pub fn panel(app: &App, _cx: &mut Cx<App>, thread: &ThreadRef) -> El {
    view::panel(app, thread, None)
}

/// The tree beside the open file at `path`, which has the way to it in its own header.
pub fn beside(app: &App, thread: &ThreadRef, path: &str) -> El {
    view::panel(app, thread, Some(path))
}

/// Shows the linked folder in the project tree when its panel comes into view.
pub fn folder(app: &App, thread: &ThreadRef, path: &str) -> El {
    let path = path.trim_end_matches(['/', '\\']).replace('\\', "/");
    let tree = view::panel(app, thread, None);
    let of = thread.clone();
    rune::el().key(format!("folder:{path}")).w_full().h_full().child(tree).on_mount(
        move |app: &mut App, tx: &mut Tx| {
            let Some((root, _)) = state::root_of(app, &of) else { return };
            load::ensure(app, &of, &root);
            if !path.is_empty() && path != "." {
                state::reveal(app, tx, &root, &path);
                state::set_open(app, tx, &root, &path, true);
            }
        },
    )
}

/// Selects `path` in the thread's tree, opening the folders above it.
pub fn reveal(app: &mut App, tx: &mut Tx, thread: &ThreadRef, path: &str) {
    if let Some((root, _)) = state::root_of(app, thread) {
        load::ensure(app, thread, &root);
        state::reveal(app, tx, &root, path::entry(path));
    }
}

/// Keeps a tree on the file that was opened, wherever it was opened from.
pub fn follow(app: &mut App, tx: &mut Tx, thread: &ThreadRef, path: &str) {
    let Some((root, _)) = state::root_of(app, thread) else { return };
    let entry = path::entry(path);
    if state::browser(app, &root).is_some_and(|browser| !browser.selection.contains(entry)) {
        state::reveal(app, tx, &root, entry);
    }
}

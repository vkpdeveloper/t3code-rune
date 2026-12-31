//! Actions on a file mentioned in chat, before a preview has ever been opened.

use rune::Tx;
use t3_core::{
    App, ThreadRef,
    intent::{OpenPanel, Panel},
};
use t3_files::open_in;
use t3_prefs::{t, t_in};
use t3_store::{Store, ThreadDetail};
use t3_ui::{Icon, Menu, MenuItem, Toast};

use crate::{
    actions,
    kind::Kind,
    state::{FileKey, locate},
};

#[derive(Clone, Copy)]
enum Action {
    Preview,
    Editor(&'static open_in::Editor, Option<u32>),
    Browser,
    Reveal,
    Download,
    Copy,
}

pub fn items(app: &App, thread: &ThreadRef, path: &str, line: Option<u32>, mut menu: Menu) -> Menu {
    let Some(key) = locate(app, thread, path) else {
        return menu.label(t(app, "This thread is no longer available.", &[])).separator();
    };
    let folder = path == "." || path.ends_with(['/', '\\']);
    let kind = Kind::of(path);
    let item = |label, icon, action: Option<Action>| {
        let (thread, key) = (thread.clone(), key.clone());
        let item = MenuItem::new(label).icon(icon);
        let Some(action) = action else {
            return item.disabled_because(t(app, "No installed editors found", &[]));
        };
        item.on_select(move |app, tx| {
            run(app, tx, &thread, &key, folder, action);
        })
    };
    if matches!(kind, Kind::Image | Kind::Video | Kind::Audio) {
        menu = menu.item(item(t(app, "Preview media", &[]), Icon::Eye, Some(Action::Preview)));
    }
    if !folder
        && matches!(&app.route, t3_core::Route::Thread(current) if current == thread)
        && let Some(detail) = app.get::<Store>().detail(thread)
        && let Some(diff) = latest_diff(detail, &key.path)
    {
        let thread = thread.clone();
        menu = menu.item(MenuItem::new(t(app, "Open diff", &[])).icon(Icon::FileDiff).on_select(
            move |app, tx| app.emit(tx, OpenPanel { thread: thread.clone(), panel: diff.clone() }),
        ));
    }
    let editor = open_in::preferred_editor(app, &thread.environment);
    let label = match editor {
        Some(editor) => t3_prefs::t!(app, "Open in {editor}", editor = editor.name(app)),
        None => t(app, "Open in editor", &[]),
    };
    menu = menu.item(item(label, Icon::ExternalLink, editor.map(|it| Action::Editor(it, line))));
    if kind == Kind::Html || path.to_ascii_lowercase().ends_with(".pdf") {
        menu = menu.item(item(
            t(app, "Open in integrated browser", &[]),
            Icon::Globe,
            Some(Action::Browser),
        ));
    }
    menu = menu.item(item(
        t(app, "Reveal in file manager", &[]),
        Icon::FolderOpen,
        Some(Action::Reveal),
    ));
    if !folder {
        menu = menu.item(item(
            t_in(app, "verb, saves a file", "Download", &[]),
            Icon::Download,
            Some(Action::Download),
        ));
        menu = menu.item(item(t(app, "Copy file", &[]), Icon::Copy, Some(Action::Copy)));
    }
    menu.separator()
}

fn run(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    key: &FileKey,
    folder: bool,
    action: Action,
) {
    let (owner, file) = (thread.clone(), key.clone());
    t3_markdown::with_linked_file(app, tx, thread, &key.path, move |app, tx| {
        let (thread, key) = (owner, file);
        if locate(app, &thread, &key.path).as_ref() != Some(&key) {
            return t3_ui::toast(
                app,
                tx,
                Toast::error(t(app, "This thread is no longer available.", &[])),
            );
        }
        let root = t3_files::Root { environment: key.environment.clone(), cwd: key.cwd.clone() };
        let path = key.path.replace('\\', "/");
        match action {
            Action::Preview => {
                let panel = Panel::File { path: key.path.to_string(), line: None };
                app.emit(tx, OpenPanel { thread, panel });
            }
            Action::Editor(editor, line) => {
                let target = if folder {
                    open_in::Target::folder(&key.environment, key.absolute())
                } else {
                    open_in::Target::file(&key.environment, key.absolute(), line)
                };
                open_in::open(app, tx, &target, editor);
            }
            Action::Browser => actions::open_in_browser(app, &thread, &key),
            Action::Download => t3_files::download_file(app, tx, &root, &path),
            Action::Reveal if key.is_host() => {
                t3_markdown::reveal_file(app, &thread, &key.absolute());
            }
            Action::Reveal => t3_files::reveal_in_file_manager(app, &root, &path),
            Action::Copy => t3_files::copy_file(app, tx, &thread, &path),
        }
    });
}

fn latest_diff(detail: &ThreadDetail, path: &str) -> Option<Panel> {
    let path = path.replace('\\', "/");
    let path = path.trim_start_matches("./");
    let repositories: std::collections::HashSet<_> = detail
        .checkpoint_scopes
        .iter()
        .filter(|scope| scope.repository_path.is_some())
        .map(|scope| &scope.id)
        .collect();
    let mut turns: Vec<_> = detail
        .checkpoints
        .iter()
        .filter(|turn| {
            &*turn.status == "ready"
                && turn.app_run_ordinal.is_some()
                && turn.run_id.is_some()
                && !repositories.contains(&turn.scope_id)
        })
        .collect();
    turns.sort_by_key(|turn| std::cmp::Reverse(turn.app_run_ordinal));
    for turn in turns {
        let show = |file: &t3_store::CheckpointFile| {
            Some(Panel::Diff { turn: turn.run_id.clone(), path: Some(file.path.clone()) })
        };
        if let Some(file) = turn.files.iter().find(|file| file.path == path) {
            return show(file);
        }
        // A missing or ambiguous match here could hide a later edit than the next turn.
        if turn.files_total.as_ref().is_some_and(|total| total.count > turn.files.len() as u64) {
            return None;
        }
        if !path.contains('/') {
            let mut matches =
                turn.files.iter().filter(|file| crate::kind::file_name(&file.path) == path);
            if let Some(file) = matches.next() {
                return if matches.next().is_none() { show(file) } else { None };
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use t3_store::{Checkpoint, CheckpointFile, FileTotals};

    #[test]
    fn diff_uses_the_latest_change_and_does_not_guess_past_an_incomplete_or_ambiguous_turn() {
        let file = |path: &str| CheckpointFile { path: path.into(), ..Default::default() };
        let turn = |n: i64, path: &str| Checkpoint {
            app_run_ordinal: Some(n),
            run_id: Some(n.to_string().into()),
            status: "ready".into(),
            files: vec![file(path)],
            ..Default::default()
        };
        let mut detail = ThreadDetail::default();
        detail.checkpoints = vec![turn(2, "src/app.rs"), turn(1, "app.rs")];
        let expected =
            Some(Panel::Diff { turn: Some("2".into()), path: Some("src/app.rs".into()) });
        assert_eq!(latest_diff(&detail, "app.rs"), expected);
        detail.checkpoints[0].files.push(file("tests/app.rs"));
        assert_eq!(latest_diff(&detail, "app.rs"), None);
        assert_eq!(latest_diff(&detail, "./src/app.rs"), expected);
        detail.checkpoints[0].files.clear();
        detail.checkpoints[0].files_total = Some(FileTotals { count: 3, ..Default::default() });
        assert_eq!(latest_diff(&detail, "app.rs"), None);
    }
}

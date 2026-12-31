//! A thread's right-click menu.

use rune::Tx;
use t3_core::{App, ThreadRef};
use t3_prefs::{client, server, t, t_in};
use t3_store::{Shell, Store, Thread, Timestamp};
use t3_ui::{Icon, Menu, MenuItem, copy};

use crate::{actions, group_dialog, snooze};

fn item(
    label: String,
    thread: &ThreadRef,
    run: impl Fn(&mut App, &mut Tx, &ThreadRef) + 'static,
) -> MenuItem {
    let target = thread.clone();
    MenuItem::new(label).on_select(move |app, tx| run(app, tx, &target))
}

pub fn fill(app: &App, menu: Menu, target: &ThreadRef) -> Menu {
    let store = app.get::<Store>();
    let (Some(shell), Some(thread)) = (store.shell(&target.environment), store.thread(target))
    else {
        return menu;
    };
    let menu = place(app, menu, target, shell, thread).separator();
    let menu = organise(app, menu, target, thread).separator();
    let menu = menu.maybe(t3_popout::menu_item(app, target)).maybe(elsewhere(app, target, thread));
    let menu = copies(app, menu, target, thread).separator();
    remove(app, menu, target, thread)
}

pub fn can_mark_unread(thread: &Thread) -> bool {
    // Like the web menu, only offer the action for a result from the latest run itself.
    thread.latest_run_quiet != Some(true) && thread.result_at().is_some() && thread.can_archive()
}

fn place(app: &App, menu: Menu, target: &ThreadRef, shell: &Shell, thread: &Thread) -> Menu {
    let now = Timestamp::now();
    let menu = if thread.is_pinned() {
        menu.item(item(t(app, "Unpin", &[]), target, |app, tx, thread| {
            actions::unpin(app, tx, std::slice::from_ref(thread));
        }))
    } else {
        menu.item(item(t(app, "Pin", &[]), target, |app, tx, thread| {
            actions::pin(app, tx, std::slice::from_ref(thread));
        }))
    };
    let menu = if shell.is_snoozed(thread, now) {
        menu.item(item(t(app, "Wake", &[]), target, move |app, tx, thread| {
            actions::wake(app, tx, std::slice::from_ref(thread));
        }))
    } else {
        let choices = |menu| snooze::choices(app, menu, vec![target.clone()]);
        let label = t_in(app, "verb", "Snooze", &[]);
        menu.item(if let Some(why) = shell.snooze_blocker(thread, now) {
            MenuItem::new(label).disabled_because(t(app, why, &[]))
        } else {
            MenuItem::new(label).submenu(choices)
        })
    };
    let menu = if thread.is_settled() {
        menu.item(item(t(app, "Un-settle", &[]), target, move |app, tx, thread| {
            actions::unsettle(app, tx, std::slice::from_ref(thread));
        }))
    } else {
        menu.item(item(t(app, "Settle", &[]), target, move |app, tx, thread| {
            actions::settle(app, tx, std::slice::from_ref(thread));
        }))
    };
    menu.maybe(can_mark_unread(thread).then(|| {
        item(t(app, "Mark unread", &[]), target, |app, tx, thread| {
            let failed = actions::or_toast("Could not mark thread unread");
            t3_store::mark_unread(app, tx, thread, failed);
        })
    }))
    .maybe(t3_prefs::server::can_share_with_guests(app, &target.environment).then(|| {
        item(t(app, "Share with guest", &[]), target, |app, tx, thread| {
            app.emit(tx, t3_core::intent::ShareWithGuest(thread.clone()));
        })
    }))
}

pub fn wait_for_turn(app: &App, item: MenuItem, blocked: bool) -> MenuItem {
    if blocked {
        item.disabled_because(t(app, "Stop the current turn or wait for it to finish.", &[]))
    } else {
        item
    }
}

fn organise(app: &App, menu: Menu, target: &ThreadRef, thread: &Thread) -> Menu {
    let regenerating = thread.title_regeneration.is_some();
    let title = if regenerating { "Regenerating…" } else { "Regenerate title" };
    let regenerate = item(t(app, title, &[]), target, |app, tx, thread| {
        let failed = actions::or_toast("Failed to regenerate title");
        t3_store::regenerate_title(app, tx, thread, failed);
    });
    menu.item(item(t(app, "Rename…", &[]), target, actions::rename))
        .item(regenerate.disabled(regenerating))
        .maybe(app.try_get::<crate::WatchWithBot>().and_then(|watch| (watch.0)(app, target)))
        .maybe(groups(app, target, thread))
        .maybe(t3_machines::can_change_project(app, &target.environment, thread).then(|| {
            let label = t(app, "Move to project…", &[]);
            wait_for_turn(
                app,
                item(label, target, t3_machines::open_change_project),
                thread.is_working(),
            )
        }))
        .maybe(can_turn_into_project(app, target, thread).then(|| {
            let label = t(app, "Turn into project", &[]);
            wait_for_turn(app, item(label, target, actions::turn_into_project), thread.is_working())
        }))
}

fn can_turn_into_project(app: &App, target: &ThreadRef, thread: &Thread) -> bool {
    let environment = &target.environment;
    !thread.lineage.side_chat
        && thread.worktree_path.as_deref().is_some_and(|path| !path.trim().is_empty())
        && app.environments.contains_key(environment)
        && server::capability(app, environment, "threadProjectFromScratch")
        && app
            .get::<Store>()
            .project(environment, &thread.project_id)
            .is_some_and(|project| server::is_scratch(app, environment, &project.workspace_root))
}

/// The server refuses to move a thread whose turn still runs.
fn elsewhere(app: &App, target: &ThreadRef, thread: &Thread) -> Option<MenuItem> {
    let label = t(app, "Continue on another machine…", &[]);
    t3_machines::can_move(app, target, thread).then(|| {
        wait_for_turn(app, item(label, target, t3_machines::open_move), thread.is_working())
    })
}

/// Shown only where the server has thread groups turned on.
fn groups(app: &App, target: &ThreadRef, thread: &Thread) -> Option<MenuItem> {
    if !server::settings(app, &target.environment).thread_groups_enabled {
        return None;
    }
    let add = |label: &str| {
        item(t(app, label, &[]), target, |app, tx, thread| {
            group_dialog::add(app, tx, vec![thread.clone()]);
        })
    };
    if thread.group.is_none() {
        return Some(add("Add to group…"));
    }
    let label = t_in(app, "submenu, organize the thread", "Organize", &[]);
    Some(MenuItem::new(label).submenu(|menu| {
        let leave = item(t(app, "Remove from group", &[]), target, |app, tx, thread| {
            group_dialog::set(app, tx, std::slice::from_ref(thread), None);
        });
        menu.item(add("Move to group…")).item(leave)
    }))
}

fn copies(app: &App, menu: Menu, target: &ThreadRef, thread: &Thread) -> Menu {
    let branch = thread.branch.clone().map(|branch| {
        let label = t_in(app, "copy the git branch name", "Branch", &[]);
        MenuItem::new(label).icon(Icon::GitBranch).on_select(move |_, tx| copy(tx, branch.clone()))
    });
    let id = item(t(app, "Thread ID", &[]), target, |_, tx, thread| {
        copy(tx, &*thread.thread);
    });
    let path = t_in(app, "copy the file path", "Path", &[]);
    let path = item(path, target, actions::copy_path);
    let link = item(t(app, "Copy link", &[]), target, |_, tx, thread| {
        copy(tx, actions::link(thread));
    });
    let other = t_in(app, "submenu of other things to copy", "Copy other", &[]);
    menu.item(link).item(
        MenuItem::new(other).submenu(|menu| {
            menu.item(id.icon(Icon::Hash)).maybe(branch).item(path.icon(Icon::Folder))
        }),
    )
}

fn remove(app: &App, menu: Menu, target: &ThreadRef, thread: &Thread) -> Menu {
    let asks = client::settings(app).confirm_thread_delete;
    let archive = t_in(app, "verb, archive the thread", "Archive", &[]);
    let delete = if asks { "Delete…" } else { "Delete" };
    let delete = t_in(app, "verb, delete the thread", delete, &[]);
    menu.item(wait_for_turn(app, item(archive, target, actions::archive), !thread.can_archive()))
        .item(item(delete, target, actions::delete).danger())
}

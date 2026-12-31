//! Everything that can be done to the open thread, and the shortcuts for it.

use rune::{TextEdit, Tx};
use t3_core::intent::Navigate;
use t3_core::{App, ChatPane, Route, RpcError, ThreadRef};
use t3_prefs::{client, server, t, t_in};
use t3_sidebar_row::{toggle_pinned, toggle_settled};
use t3_store::{Project, Store, Thread, ThreadGroup, Timestamp, new_id};
use t3_ui::{
    Button, Confirm, Dialog, FieldSize, Icon, Menu, MenuItem, Toast, confirm, copy, input, toast,
};

use crate::{Header, current, folder, report, shortcut, snooze, thread_and_project, title};

pub const MENU: &str = "thread-menu";
const GROUP: &str = "thread-group";
const GROUP_NAME: usize = 80;

pub fn register(app: &mut App) {
    fn on_current(app: &mut App, tx: &mut Tx, run: fn(&mut App, &mut Tx, &ThreadRef)) {
        if let Some(thread) = current(app).cloned() {
            run(app, tx, &thread);
        }
    }
    app.command("thread.toggleRead", |app, tx| {
        if tx.key_repeat() || t3_ui::any_open(app) {
            return;
        }
        // A page can embed a bot chat that reads incoming updates automatically.
        let open = match ChatPane::focused(tx) {
            ChatPane::Main => current(app),
            ChatPane::Side => ChatPane::Side.thread(app),
        };
        let Some(reference) = open.cloned() else { return };
        let Some(thread) = app.get::<Store>().thread(&reference) else { return };
        if !t3_sidebar_row::can_mark_unread(thread) {
            return;
        }
        if thread.is_unread() {
            t3_store::visit(app, tx, &reference, false, None, report("Failed to mark thread read"));
        } else {
            t3_store::mark_unread(app, tx, &reference, report("Failed to mark thread unread"));
        }
    });
    app.command("thread.settle", |app, tx| on_current(app, tx, toggle_settled));
    app.command("thread.pin", |app, tx| on_current(app, tx, toggle_pinned));
    app.command("thread.regenerateTitle", |app, tx| on_current(app, tx, regenerate_title));
    app.command("thread.copyReference", copy_reference);
}

/// What the tab's own menu holds about its thread.
pub fn tab_actions(app: &App, menu: Menu, reference: &ThreadRef) -> Menu {
    let Some((thread, project)) = thread_and_project(app, reference) else { return menu };
    let menu = menu.label(t(app, "Thread", &[]));
    fill(app, menu, reference, thread, Some(project))
}

fn project_settings(reference: &ThreadRef, thread: &Thread, item: MenuItem) -> MenuItem {
    let (environment, project) = (reference.environment.clone(), thread.project_id.clone());
    item.on_select(move |app, tx| {
        t3_sidebar_chrome::open_project_settings(app, tx, &environment, &project);
    })
}

pub fn fill(
    app: &App,
    menu: Menu,
    reference: &ThreadRef,
    thread: &Thread,
    tab_project: Option<&Project>,
) -> Menu {
    let say = |text: &str| t(app, text, &[]);
    let act = |run: fn(&mut App, &mut Tx, &ThreadRef)| {
        let reference = reference.clone();
        move |app: &mut App, tx: &mut Tx| run(app, tx, &reference)
    };
    // A tab can be pinned too, so its menu says where this one goes.
    let pin = match (thread.is_pinned(), tab_project.is_some()) {
        (true, false) => MenuItem::new(say("Unpin thread")).icon(Icon::PinOff),
        (false, false) => MenuItem::new(say("Pin thread")).icon(Icon::Pin),
        (true, true) => MenuItem::new(say("Unpin from sidebar")).icon(Icon::PanelLeft),
        (false, true) => MenuItem::new(say("Pin in sidebar")).icon(Icon::PanelLeft),
    };
    let settle = if thread.is_settled() {
        MenuItem::new(say("Un-settle thread")).icon(Icon::Undo2)
    } else {
        MenuItem::new(say("Settle thread")).icon(Icon::CircleCheck)
    };
    let titling = thread.title_regeneration.is_some();
    let regenerate = if titling { "Regenerating…" } else { "Regenerate title" };

    // The way back leads the menu of a thread that has its own window.
    let window = t3_popout::menu_item(app, reference);
    let (back, pop_out) =
        if t3_popout::is_open(app, reference) { (window, None) } else { (None, window) };

    let menu = menu.min_width(220.0).maybe(back).item(
        MenuItem::new(say("Find in thread"))
            .icon(Icon::TextSearch)
            .shortcut(shortcut(app, "chat.find"))
            .on_select(|app, tx| {
                app.run_command("chat.find", tx);
            }),
    );
    let pin = pin.shortcut(shortcut(app, "thread.pin")).on_select(act(toggle_pinned));
    let settle = settle.shortcut(shortcut(app, "thread.settle")).on_select(act(toggle_settled));
    let rename =
        MenuItem::new(say("Rename thread")).icon(Icon::Pencil).on_select(act(title::start_rename));
    let copy = MenuItem::new(say("Copy link")).icon(Icon::Link).on_select(act(copy_link));
    let branch = thread.branch.as_deref().map(|branch| {
        MenuItem::new(t(app, "New thread on {branch}", &[("branch", branch.into())]))
            .icon(Icon::MessageSquarePlus)
            .on_select(act(t3_composer::new_thread_on_branch))
    });
    let organize = |menu: Menu| {
        menu.item(snooze_item(app, reference, thread)).items(group_items(app, reference, thread))
    };
    let other = |menu: Menu| {
        menu.item(
            MenuItem::new(say(regenerate))
                .icon(Icon::RefreshCw)
                .shortcut(shortcut(app, "thread.regenerateTitle"))
                .disabled(titling)
                .on_select(act(regenerate_title)),
        )
        .item(
            {
                let item = MenuItem::new(say("Mark unread")).icon(Icon::MailOpen);
                if thread.latest_run_completed_at.is_none() {
                    item.disabled_because(say("Wait for a turn to finish first."))
                } else {
                    item
                }
            }
            .on_select(act(|app, tx, thread| {
                t3_store::mark_unread(app, tx, thread, report("Failed to mark thread unread"));
            })),
        )
        .maybe(t3_guest_share::can_share(app, &reference.environment).then(|| {
            MenuItem::new(say("Share with guest"))
                .icon(Icon::UserPlus)
                .on_select(act(t3_guest_share::open))
        }))
        .maybe(t3_bots::watch_item(app, reference))
        .item(auto_settle_item(app, reference, thread))
        .separator()
        .maybe(t3_machines::can_change_project(app, &reference.environment, thread).then(|| {
            t3_sidebar_row::wait_for_turn(
                app,
                MenuItem::new(say("Move to project…")).icon(Icon::Folder),
                thread.is_working(),
            )
            .on_select(act(t3_machines::open_change_project))
        }))
        .maybe(t3_machines::can_move(app, reference, thread).then(|| {
            // The server refuses to move a thread whose turn still runs.
            t3_sidebar_row::wait_for_turn(
                app,
                MenuItem::new(say("Continue on another machine…")).icon(Icon::MonitorUp),
                thread.is_working(),
            )
            .on_select(act(t3_machines::open_move))
        }))
        .item(copy_item(app, reference, thread))
    };
    let remove = |menu: Menu| {
        menu.separator()
            .item(
                t3_sidebar_row::wait_for_turn(
                    app,
                    MenuItem::new(say("Archive thread")).icon(Icon::Archive),
                    !thread.can_archive(),
                )
                .on_select(act(archive)),
            )
            .item(MenuItem::new(say("Delete")).icon(Icon::Trash2).danger().on_select(act(delete)))
    };
    let settings = MenuItem::new(say("Project settings")).icon(Icon::Settings);
    let settings = project_settings(reference, thread, settings);
    if let Some(project) = tab_project {
        let menu = menu.item(rename).item(settle).item(pin).item(copy);
        let menu = other(organize(menu.maybe(pop_out).maybe(branch)));
        let scripts = crate::project_scripts(app, &reference.environment, project);
        let scripts = MenuItem::new(say("Script actions"))
            .icon(Icon::Play)
            .submenu(|menu| crate::scripts::fill(app, menu, reference, project, &scripts));
        let editor = crate::target(app, reference).map(|folder| {
            MenuItem::new(say("Open in editor"))
                .icon(Icon::ExternalLink)
                .submenu(|menu| t3_files::open_in::fill(app, menu, &folder, true))
        });
        return remove(menu.item(scripts).maybe(editor).item(settings));
    }
    let menu = organize(menu.maybe(pop_out).maybe(branch).item(pin).item(settle));
    remove(other(menu.separator().item(rename)).item(copy).item(settings))
}

fn snooze_item(app: &App, reference: &ThreadRef, thread: &Thread) -> MenuItem {
    let say = |text: &str| t(app, text, &[]);
    let now = Timestamp::now();
    let shell = app.get::<Store>().shell(&reference.environment);
    if shell.is_some_and(|shell| shell.is_snoozed(thread, now)) {
        let reference = reference.clone();
        let wake = MenuItem::new(say("Wake thread")).icon(Icon::Clock);
        return wake.on_select(move |app, tx| {
            t3_sidebar_row::wake(app, tx, std::slice::from_ref(&reference));
        });
    }
    let item = MenuItem::new(say("Snooze")).icon(Icon::Clock);
    let Some(shell) = shell else {
        return item.disabled_because(say("Waiting for thread details."));
    };
    if let Some(why) = shell.snooze_blocker(thread, now) {
        return item.disabled_because(say(why));
    }
    let choices = snooze::choices(app, &reference.environment);
    item.submenu(|menu| {
        let choices = choices.into_iter().map(|choice| {
            let (label, when) = (choice.label.clone(), choice.when.clone());
            let item = MenuItem::new(label);
            let item = if when.is_empty() { item } else { item.detail(when) };
            let reference = reference.clone();
            item.on_select(move |app, tx| {
                t3_sidebar_row::snooze(app, tx, std::slice::from_ref(&reference), choice.until());
            })
        });
        let reference = reference.clone();
        menu.min_width(200.0).items(choices).separator().item(
            MenuItem::new(say("Custom…"))
                .on_select(move |app, tx| snooze::open_custom(app, tx, &reference)),
        )
    })
}

fn auto_settle_item(app: &App, reference: &ThreadRef, thread: &Thread) -> MenuItem {
    let never = thread.auto_settle_disabled_at.is_some();
    let choice = |label: &str, enabled: bool| {
        let reference = reference.clone();
        MenuItem::new(t(app, label, &[])).radio(never != enabled).on_select(move |app, tx| {
            t3_sidebar_row::set_auto_settle(app, tx, &reference, enabled);
        })
    };
    let item = MenuItem::new(t(app, "Auto-settle behavior", &[])).icon(Icon::Timer);
    item.submenu(|menu| menu.item(choice("Follow settings", true)).item(choice("Never", false)))
}

fn copy_item(app: &App, reference: &ThreadRef, thread: &Thread) -> MenuItem {
    let value = |label: String, icon: Icon, value: Option<String>| {
        let item = MenuItem::new(label).icon(icon).disabled(value.is_none());
        item.on_select(move |_, tx| copy(tx, value.clone().unwrap_or_default()))
    };
    let path = thread_and_project(app, reference).map(|(thread, project)| folder(thread, project));
    let path = path.filter(|path| !path.is_empty());
    let id = reference.thread.to_string();
    let branch = t_in(app, "copy the git branch name", "Branch", &[]);
    let folder = t_in(app, "copy the file path", "Path", &[]);
    MenuItem::new(t(app, "Copy other", &[])).icon(Icon::Copy).submenu(|menu| {
        menu.item(value(t(app, "Thread ID", &[]), Icon::Hash, Some(id)))
            .separator()
            .item(value(branch, Icon::GitBranch, thread.branch.clone()))
            .item(value(folder, Icon::Folder, path))
    })
}

fn copy_reference(app: &mut App, tx: &mut Tx) {
    use t3_right_panel::Reference;

    let target = t3_right_panel::active_reference(app).or_else(|| {
        let thread = current(app)?;
        let url = app
            .get::<Store>()
            .thread(thread)
            .and_then(|row| t3_sidebar_row::current_pull_request(row));
        Some(match url {
            Some(url) if !url.trim().is_empty() => Reference::PullRequest(url.trim().to_owned()),
            _ => Reference::Thread(thread.clone()),
        })
    });
    let (value, message) = match target {
        Some(Reference::PullRequest(url)) => (url, "PR link copied"),
        Some(Reference::Issue(url)) => (url, "Issue link copied"),
        Some(Reference::Browser(url)) => (url, "Browser URL copied"),
        Some(Reference::File(path)) => (path, "File path copied"),
        Some(Reference::Folder(path)) => (path, "Folder path copied"),
        Some(Reference::Commit(sha)) => (sha, "Commit SHA copied"),
        Some(Reference::Thread(thread)) => return copy_link(app, tx, &thread),
        None => return,
    };
    // A link that is still loading must not copy a different reference.
    if !value.is_empty() {
        copy(tx, value);
        toast(app, tx, Toast::success(t(app, message, &[])).key("thread-copied"));
    }
}

fn copy_link(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let (environment, id) = (encoded(&thread.environment), encoded(&thread.thread));
    copy(tx, format!("https://app.t3.codes/threads/{environment}/{id}"));
    let copied = t(app, "Thread copied", &[]);
    toast(app, tx, Toast::success(copied).key("thread-copied"));
}

/// Percent-encodes one part of a URL path.
pub fn encoded(part: &str) -> String {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    let encode = |byte: u8| {
        if plain(byte) { char::from(byte).to_string() } else { format!("%{byte:02X}") }
    };
    part.bytes().map(encode).collect()
}

fn regenerate_title(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    t3_store::regenerate_title(app, tx, thread, report("Failed to regenerate title"));
}

/// Leaves a thread that is gone, unless the person has moved on already.
fn leave(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    if current(app) == Some(thread) {
        app.emit(tx, Navigate(Route::Home));
    }
}

fn archive(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    fn run(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
        let archived = thread.clone();
        t3_store::archive(app, tx, thread, move |app, tx, result| {
            if result.is_ok() {
                leave(app, tx, &archived);
            }
            report("Failed to archive thread")(app, tx, result);
        });
    }
    let Some(found) = app.get::<Store>().thread(thread) else { return };
    if !client::settings(app).confirm_thread_archive {
        return run(app, tx, thread);
    }
    let title = t3_prefs::t!(app, "Archive thread \"{title}\"?", title = found.title.clone());
    let question = Confirm::new(title).action(t(app, "Archive", &[]));
    let thread = thread.clone();
    confirm(app, tx, question.on_confirm(move |app, tx| run(app, tx, &thread)));
}

fn delete(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    fn run(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
        let deleted = thread.clone();
        let done = move |app: &mut App, tx: &mut Tx, result: Result<(), RpcError>| {
            if result.is_ok() {
                leave(app, tx, &deleted);
            }
            report("Failed to delete thread")(app, tx, result);
        };
        t3_sidebar_row::delete_thread(app, tx, thread, |_, _| {}, done);
    }
    let Some(found) = app.get::<Store>().thread(thread) else { return };
    if !client::settings(app).confirm_thread_delete {
        return run(app, tx, thread);
    }
    let title = t3_prefs::t!(app, "Delete thread \"{title}\"?", title = found.title.clone());
    let question = Confirm::new(title)
        .body(t(app, "This permanently clears conversation history for this thread.", &[]))
        .action(t(app, "Delete", &[]))
        .danger();
    let thread = thread.clone();
    confirm(app, tx, question.on_confirm(move |app, tx| run(app, tx, &thread)));
}

/// Every group in use on the thread's server, by name.
fn groups(app: &App, environment: &str) -> Vec<ThreadGroup> {
    let shell = app.get::<Store>().shell(environment);
    let threads = shell.into_iter().flat_map(|shell| shell.threads());
    let open = threads.filter(|thread| !thread.is_archived());
    let mut groups: Vec<ThreadGroup> = open.filter_map(|thread| thread.group.clone()).collect();
    groups.sort_by_cached_key(|group| (group.name.to_lowercase(), group.id.clone()));
    groups.dedup_by(|a, b| a.id == b.id);
    groups
}

fn group_items(app: &App, reference: &ThreadRef, thread: &Thread) -> Vec<MenuItem> {
    if !server::settings(app, &reference.environment).thread_groups_enabled {
        return Vec::new();
    }
    let say = |text: &str| t(app, text, &[]);
    let name = |label: String| {
        let reference = reference.clone();
        MenuItem::new(label).on_select(move |app, tx| {
            app.get_mut::<Header>().group = Some((reference.clone(), TextEdit::default()));
            t3_ui::open(app, tx, GROUP);
        })
    };
    let own = thread.group.as_ref();
    let groups = groups(app, &reference.environment);
    let choose = if groups.is_empty() {
        name(say(if own.is_some() { "Move to group…" } else { "Add to group…" }))
    } else {
        let label = say(if own.is_some() { "Move to group" } else { "Add to group" });
        MenuItem::new(label).submenu(|menu| {
            let groups = groups.into_iter().map(|group| {
                let mine = own.is_some_and(|own| own.id == group.id);
                let reference = reference.clone();
                MenuItem::new(group.name.clone())
                    .key(format!("group-{}", group.id))
                    .checked(mine)
                    .on_select(move |app, tx| set_group(app, tx, &reference, Some(group.clone())))
            });
            menu.items(groups).separator().item(name(say("New group…")))
        })
    };
    let leave = own.map(|_| {
        let reference = reference.clone();
        MenuItem::new(say("Remove from group"))
            .icon(Icon::Ungroup)
            .on_select(move |app, tx| set_group(app, tx, &reference, None))
    });
    std::iter::once(choose.icon(Icon::ListTree)).chain(leave).collect()
}

fn set_group(app: &mut App, tx: &mut Tx, thread: &ThreadRef, group: Option<ThreadGroup>) {
    t3_store::set_group(app, tx, thread, group, report("Failed to update group"));
}

fn save_group(app: &mut App, tx: &mut Tx) {
    let Some((thread, name)) = &app.get::<Header>().group else { return };
    let name: String = name.text.trim().chars().take(GROUP_NAME).collect();
    if name.is_empty() {
        return;
    }
    let thread = thread.clone();
    let named = groups(app, &thread.environment)
        .into_iter()
        .find(|group| group.name.to_lowercase() == name.to_lowercase());
    let group = named.unwrap_or_else(|| ThreadGroup { id: new_id(), name, icon: None });
    t3_ui::close(app, tx, GROUP);
    set_group(app, tx, &thread, Some(group));
}

pub fn group_dialog(app: &App) {
    let Some((_, name)) = &app.get::<Header>().group else { return };
    let say = |text: &str| t(app, text, &[]);
    Dialog::new(GROUP, say("Add to group")).width(448.0).build(app, |dialog| {
        let field = input(name, say("Group name"), FieldSize::Md)
            .placeholder(say("Group name"))
            .on_edit_opt(|app: &mut App| {
                app.get_mut::<Header>().group.as_mut().map(|(_, name)| name)
            })
            .on_submit(save_group)
            .autofocus()
            .build(&app.kit);
        let create = Button::new(say("Create group")).key("group-save").primary();
        dialog
            .child(field)
            .cancel(say("Cancel"))
            .action(create.disabled(name.text.trim().is_empty()).on_press(save_group))
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_thread_without_a_panel_still_copies_its_link() {
        let mut app = t3_core::App::default();
        t3_ui::register(&mut app);
        t3_store::register(&mut app);
        super::register(&mut app);
        let mut tx = rune::Tx::default();
        app.route = t3_core::Route::Thread(t3_core::ThreadRef {
            environment: "remote".into(),
            thread: "a/b".into(),
        });
        assert!(app.run_command("thread.copyReference", &mut tx));
        assert!(tx.has_pending_copy());
        app.route = t3_core::Route::Page("issues");
        let mut tx = rune::Tx::default();
        assert!(app.run_command("thread.copyReference", &mut tx));
        assert!(!tx.has_pending_copy());
    }

    #[test]
    fn link_parts_are_safe_in_a_path() {
        assert_eq!(super::encoded("local:a/b (1)"), "local%3Aa%2Fb%20%281%29");
        assert_eq!(super::encoded("a-b_c.é"), "a-b_c%2E%C3%A9");
    }
}

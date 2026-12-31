//! Dialogs for creating, editing and dissolving thread groups.

use std::sync::Arc;

use rune::{El, TextEdit, Tx, col, row, text};
use t3_core::{App, ThreadRef};
use t3_images::icon_picker::{self, Draft};
use t3_prefs::t;
use t3_store::{ProjectIcon, Store, Thread, ThreadGroup};
use t3_ui::{
    Button, ButtonKind, ButtonSize, Confirm, Dialog, FieldSize, close, confirm, font, input,
    labelled, open, project_icon,
};

use crate::actions::or_toast;
use crate::group::{mark, shown_group};
use crate::state::{Rows, rows};

const DIALOG: &str = "sidebar-thread-group";
const NAME_LIMIT: usize = 80;
const FAILED: &str = "Some threads could not be updated";

/// What the dialog holds. It outlives the dialog so that can fade out as it was.
pub struct GroupDialog {
    task: Task,
    name: TextEdit,
}

enum Task {
    Add(Vec<ThreadRef>),
    Edit { group: ThreadGroup, draft: Box<Draft>, count: usize },
}

/// The name as a server stores it, `None` when nothing is left of it.
fn clean_name(name: &str) -> Option<String> {
    let name: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let name: String = name.trim().chars().take(NAME_LIMIT).collect();
    let name = name.trim_end();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Every group with a thread still in play, by name.
fn listed(app: &App) -> Vec<ThreadGroup> {
    let mut groups: Vec<ThreadGroup> = Vec::new();
    for (environment, thread) in app.get::<Store>().threads() {
        let Some(group) = shown_group(app, environment, thread) else { continue };
        if thread.is_settled() {
            continue;
        }
        match groups.iter_mut().find(|known| known.id == group.id) {
            Some(known) if known.icon.is_none() => known.icon.clone_from(&group.icon),
            Some(_) => {}
            None => groups.push(group.clone()),
        }
    }
    groups.sort_by_cached_key(|group| group.name.to_lowercase());
    groups
}

/// Opens the dialog that puts threads in a new group or one that exists.
pub fn add(app: &mut App, tx: &mut Tx, threads: Vec<ThreadRef>) {
    show(app, tx, GroupDialog { task: Task::Add(threads), name: TextEdit::default() });
}

/// Opens the name and icon editor for a group.
pub fn edit(app: &mut App, tx: &mut Tx, group: ThreadGroup) {
    let name = TextEdit::new(&group.name);
    // Snapshot the preview on open. Saving still reads current membership.
    let mut icon = group.icon.clone();
    let mut count = 0;
    for (environment, thread) in app.get::<Store>().threads() {
        let member = shown_group(app, environment, thread).filter(|it| it.id == group.id);
        let Some(member) = member else { continue };
        count += 1;
        if icon.is_none() {
            icon.clone_from(&member.icon);
        }
    }
    let draft = Box::new(icon_picker::draft(&group.name, icon));
    show(app, tx, GroupDialog { task: Task::Edit { group, draft, count }, name });
}

fn edit_icon(app: &mut App) -> Option<&mut Draft> {
    let state = app.get_mut::<Rows>().group_dialog.as_mut()?;
    match &mut state.task {
        Task::Edit { draft, .. } => Some(draft),
        Task::Add(_) => None,
    }
}

fn show(app: &mut App, tx: &mut Tx, dialog: GroupDialog) {
    app.get_mut::<Rows>().group_dialog = Some(dialog);
    open(app, tx, DIALOG);
}

/// Asks, then takes every member out of the group.
pub fn dissolve(app: &mut App, tx: &mut Tx, group: &str) {
    let group = group.to_owned();
    let ask = Confirm::new(t(app, "Ungroup threads", &[]))
        .body(t(app, "Threads stay in their current lists.", &[]))
        .action(t(app, "Ungroup threads", &[]))
        .cancel_label(t(app, "Cancel", &[]));
    confirm(
        app,
        tx,
        ask.on_confirm(move |app, tx| {
            let members = members(app, &group);
            set(app, tx, &members, None);
        }),
    );
}

/// Every thread of the group on every machine that has groups on, including those no list shows.
fn members(app: &App, group: &str) -> Vec<ThreadRef> {
    let mut members = Vec::new();
    for (environment, shell) in app.get::<Store>().shells() {
        let inside = |it: &&Arc<Thread>| {
            shown_group(app, environment, it).is_some_and(|it| &*it.id == group)
        };
        members.extend(shell.threads().filter(inside).map(|thread| ThreadRef {
            environment: environment.clone(),
            thread: thread.id.clone(),
        }));
    }
    members
}

pub fn set(app: &mut App, tx: &mut Tx, threads: &[ThreadRef], group: Option<ThreadGroup>) {
    for thread in threads {
        t3_store::set_group(app, tx, thread, group.clone(), or_toast(FAILED));
    }
}

fn submit(app: &mut App, tx: &mut Tx) {
    let Some(dialog) = &rows(app).group_dialog else { return };
    let Some(name) = clean_name(&dialog.name.text) else { return };
    match &dialog.task {
        Task::Add(threads) => {
            let threads = threads.clone();
            let known = named(&listed(app), &name).cloned();
            let new = || ThreadGroup { id: t3_store::new_id(), name, icon: None };
            set(app, tx, &threads, Some(known.unwrap_or_else(new)));
        }
        Task::Edit { group, draft, .. } => {
            let members = members(app, &group.id);
            let icon = if draft.selected {
                let Some(icon) = draft.result() else { return };
                Some(icon)
            } else {
                None
            };
            let group = ThreadGroup { id: group.id.clone(), name, icon };
            set(app, tx, &members, Some(group));
        }
    }
    close(app, tx, DIALOG);
}

fn named<'a>(groups: &'a [ThreadGroup], name: &str) -> Option<&'a ThreadGroup> {
    let name = name.to_lowercase();
    groups.iter().find(|group| group.name.to_lowercase() == name)
}

pub fn dialog(app: &App) {
    let Some(state) = &rows(app).group_dialog else { return };
    let title = match state.task {
        Task::Add(_) => "Add to group",
        Task::Edit { .. } => "Edit group",
    };
    Dialog::new(DIALOG, t(app, title, &[])).width(448.0).build(app, |dialog| {
        let name = clean_name(&state.name.text);
        let label = t(
            app,
            if matches!(state.task, Task::Edit { .. }) { "Name" } else { "Group name" },
            &[],
        );
        let field = input(&state.name, label.clone(), FieldSize::Md)
            .on_edit_opt(|app: &mut App| {
                app.get_mut::<Rows>().group_dialog.as_mut().map(|dialog| &mut dialog.name)
            })
            .on_submit(submit)
            .autofocus()
            .build(&app.kit)
            .key("group-name");
        let mut dialog = dialog.child(labelled(app, label, field, None));
        let mut valid = name.is_some();
        let action = match &state.task {
            Task::Edit { group, draft, count } => {
                let icon = draft.result();
                valid &= !draft.selected || icon.is_some();
                let title = name.as_deref().unwrap_or(&group.name);
                dialog = dialog.child(preview(app, title, *count, draft.selected, icon.as_ref()));
                dialog = icon_picker::fields(app, dialog, draft, edit_icon, submit);
                "Save"
            }
            Task::Add(threads) => {
                let groups = listed(app);
                let matching = matching(app, &groups, &state.name.text, threads);
                if !matching.is_empty() {
                    dialog = dialog.child(col().w_full().gap(2.0).children(matching));
                }
                let exists = name.as_deref().is_some_and(|name| named(&groups, name).is_some());
                if exists { "Add to group" } else { "Create group" }
            }
        };
        dialog.cancel(t(app, "Cancel", &[])).action(
            Button::new(t(app, action, &[]))
                .key("group-submit")
                .primary()
                .disabled(!valid)
                .on_press(submit),
        )
    });
}

fn preview(app: &App, title: &str, count: usize, selected: bool, icon: Option<&ProjectIcon>) -> El {
    let c = &app.colors;
    let remove = selected.then(|| {
        Button::new(t(app, "Remove icon", &[]))
            .key("group-remove-icon")
            .size(ButtonSize::Xs)
            .kind(ButtonKind::GhostDanger)
            .on_press(|app, _| {
                if let Some(draft) = edit_icon(app) {
                    draft.selected = false;
                }
            })
            .build(app)
    });
    let preview =
        row()
            .w_full()
            .h(36.0)
            .gap(8.0)
            .px(8.0)
            .radius(8.0)
            .border(1.0, c.hairline)
            .items_center()
            .children(icon.filter(|_| selected).map(|icon| {
                project_icon(app, title, mark(icon).as_ref(), 16.0).key("preview-icon")
            }))
            .child(
                text(title.to_owned())
                    .font(font::ROW_MEDIUM)
                    .color(c.text)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(text(count.to_string()).font(font::SMALL).color(c.text_muted));
    let header = row()
        .h(24.0)
        .w_full()
        .items_center()
        .child(text(t(app, "Preview", &[])).font(font::SMALL_MEDIUM).color(c.text).grow(1.0))
        .children(remove);
    col().w_full().gap(4.0).child(header).child(preview)
}

/// The groups the typed name could mean. Picking one puts the threads in it.
fn matching(app: &App, groups: &[ThreadGroup], typed: &str, threads: &[ThreadRef]) -> Vec<El> {
    let c = &app.colors;
    let typed = typed.trim().to_lowercase();
    let store = app.get::<Store>();
    let holds_all = |group: &ThreadGroup| {
        let inside = |thread| {
            store
                .thread(thread)
                .and_then(|it| it.group.as_ref())
                .is_some_and(|it| it.id == group.id)
        };
        threads.iter().all(inside)
    };
    let shown = groups
        .iter()
        .filter(|group| group.name.to_lowercase().contains(&typed) && !holds_all(group));
    shown
        .map(|group| {
            let (group, threads) = (group.clone(), threads.to_vec());
            row()
                .key(format!("group-{}", group.id))
                .w_full()
                .h(32.0)
                .px(8.0)
                .gap(8.0)
                .items_center()
                .radius(8.0)
                .hover_fill(c.hover())
                .focusable(true)
                .press_on_return()
                .role("button")
                .label(group.name.clone())
                .children(
                    group
                        .icon
                        .as_ref()
                        .map(|icon| project_icon(app, &group.name, mark(icon).as_ref(), 16.0)),
                )
                .child(text(group.name.clone()).font(font::BODY).color(c.text).truncate().shrink())
                .on_press(move |app: &mut App, tx: &mut Tx| {
                    set(app, tx, &threads, Some(group.clone()));
                    close(app, tx, DIALOG);
                })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use t3_store::fixtures;

    #[test]
    fn an_older_group_uses_only_its_own_members_for_the_preview() {
        let mut app = App::default();
        let mut tx = Tx::default();
        t3_ui::register(&mut app);
        t3_store::register(&mut app);
        crate::register(&mut app);
        fixtures::fill(&mut app);
        let group = json!({"id":"release", "name":"Release 4.2"});
        let icon = json!({"kind":"lucide", "name":"flag", "color":"blue"});
        fixtures::patch(
            &mut app,
            &mut tx,
            "long",
            json!({
                "group": {"id":"other", "name":"Release 4.2", "icon":icon}
            }),
        );
        edit(&mut app, &mut tx, serde_json::from_value(group.clone()).unwrap());
        assert!(!edit_icon(&mut app).unwrap().selected);

        fixtures::patch(
            &mut app,
            &mut tx,
            "settled",
            json!({
                "group": {"id":"release", "name":"Release 4.2", "icon":icon}
            }),
        );
        edit(&mut app, &mut tx, serde_json::from_value(group).unwrap());
        let Task::Edit { draft, count, .. } = &rows(&app).group_dialog.as_ref().unwrap().task
        else {
            panic!("expected the group editor");
        };
        assert_eq!(*count, 3);
        assert!(draft.selected);
        assert_eq!(draft.result().unwrap().name.as_deref(), Some("flag"));
    }

    #[test]
    fn names_are_stored_as_one_short_line() {
        assert_eq!(clean_name("  Release\n4.2 ").as_deref(), Some("Release 4.2"));
        assert_eq!(clean_name(" \t"), None);
        assert_eq!(clean_name(&"é".repeat(90)).map(|name| name.chars().count()), Some(80));
    }
}

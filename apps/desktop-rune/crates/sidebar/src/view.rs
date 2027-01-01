//! The list as it is drawn: virtual rows, search results, empty states and the row being dragged.

use std::rc::Rc;

use rune::{
    Cx, Drag, DragAutoScroll, El, GrowthSpec, Key, KeyEvent, ScrollSpec, Tx, col, el, text,
};
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_profiles::At;
use t3_sidebar_chrome::{
    Scope, clear_scope, footer, header, highlighted_result, recent_searches, scope, search_query,
    set_environments_hidden,
};
use t3_sidebar_row::{GroupHeading, Place, RowLook, group_row, lazy_row, project_icon, row_key};
use t3_store::{Store, ThreadGroup, Timestamp};
use t3_thread_find::search::{self, Results};
use t3_ui::{Button, ButtonSize, Icon, font};

use crate::drag::{self, RowTag};
use crate::list::{Group, Kind, List, Row, Section};
use crate::navigate::open_thread_of;
use crate::state::{self, Sidebar};
use crate::{drafts, frame, headings, menus, pager, select};

/// The common row, on two lines or in folders on one. Rows are measured once they are near.
const ROW_ESTIMATE: f32 = 52.0;
const FOLDER_ROW_ESTIMATE: f32 = 28.0;

pub fn sidebar(app: &App, cx: &mut Cx<App>) -> El {
    if !frame::is_shown(app) {
        return el();
    }
    menus::draw(app);
    let width = frame::width(app, cx.window_width());
    let side = if t3_sidebar_chrome::is_open(app) { width } else { 0.0 };
    // A narrow header would otherwise show past the edge of a hidden pane.
    let content = col()
        .role("navigation")
        .label(t(app, "Threads", &[]))
        .w_full()
        .h_full()
        .clip_x()
        .child(header(app, cx).key("sidebar-header"))
        .child(body(app, width))
        .children(t3_profiles::marks(app, width, side, &state::waiting(app)))
        .child(footer(app, cx).key("sidebar-footer"));
    let content = crate::drop_files::sidebar(app, content).on_wheel(pager::wheel);
    frame::view(app, cx, content, ghost(app))
}

fn body(app: &App, width: f32) -> El {
    if let Some(recent) = recent_searches(app) {
        return viewport(el().w_full().child(recent)).key("sidebar-recent");
    }
    if !search_query(app).is_empty() {
        return results(app);
    }
    pager::view(app, width, |at, beside| {
        let list = if beside { state::list_beside(app, at) } else { state::list(app) };
        let page = pager::remembers(app, at, page(app, at, &list));
        match t3_profiles::title(app, at) {
            Some(title) => col().w_full().grow(1.0).min_h(0.0).child(title).child(page),
            None => page,
        }
    })
}

/// The rows of one profile, in a list that scrolls.
fn page(app: &App, at: &At, list: &Rc<List>) -> El {
    let list = list.clone();
    let scope = t3_profiles::scope_of(app, at);
    let key = pager::list_key(at);
    let drafts = drafts::listed_in(app, &scope);
    let guest = guest(app, at);
    let bots = t3_bots::sidebar_section(app).into_iter();
    let mut above: Vec<El> =
        guest.into_iter().chain(bots).chain(drafts::section(app, &drafts, !list.beside)).collect();
    // Who waits for the person comes first, whatever else the sidebar holds. The threads under
    // them can lack a heading of their own, so a line ends the section.
    if list.first > 0 {
        let row = |index: usize| list_row(app, &list, index).key(list.rows[index].key.clone());
        let more = !above.is_empty() || list.rows.len() > list.first;
        let end = more.then(|| {
            let line = el().w_full().h(1.0).fill(app.colors.border).role("separator");
            el().key("needs-you-end").w_full().px(8.0).py(8.0).child(line)
        });
        above = (0..list.first).map(row).chain(end).chain(above).collect();
    }
    if list.is_empty() {
        let empty = empty(app, at, &scope);
        if above.is_empty() {
            return empty;
        }
        return viewport(col().w_full().children(above).child(empty)).key(key);
    }
    let first = list.first;
    let version = list.version;
    let settled_only = list.is_all_settled();
    let estimate = if list.in_folders { FOLDER_ROW_ESTIMATE } else { ROW_ESTIMATE };
    let keys = list.clone();
    let rows = col()
        .key("sidebar-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows_key_with(
            list.rows.len() - first,
            estimate,
            move |_: &App, index, emit| emit(&keys.rows[first + index].key),
            move |app: &App, index| list_row(app, &list, first + index),
        )
        .virtual_rows_version(version);
    let rows = viewport(col().w_full().children(above).child(rows))
        .key(key)
        .focusable(true)
        .landmark_entry()
        .focus_ring(1.5, -1.5, app.colors.focus)
        .on_key(on_key)
        .label(t(app, "Threads", &[]));
    if settled_only
        && drag::active(app).is_none()
        && let Some(note) = nothing_in_projects(app, &scope, true)
    {
        return col().w_full().grow(1.0).min_h(0.0).child(note.grow(0.0)).child(rows);
    }
    rows
}

fn viewport(content: El) -> El {
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(8.0)
        .pb(8.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_anchor_off_top()
        .scroll_drag_auto_scroll(DragAutoScroll::default().on_pointer_drag(true))
        .child(content)
}

fn list_row(app: &App, list: &Rc<List>, index: usize) -> El {
    let row = &list.rows[index];
    let dragging = drag::active(app);
    let target = dragging.and_then(|drag| drag.place.as_ref()).map(|place| place.section);
    let content = match &row.kind {
        Kind::Thread { thread, group, section } => {
            let next = list.rows.get(index + 1);
            let last = !next.is_some_and(
                |next| matches!(&next.kind, Kind::Thread { group: other, .. } if other == group),
            );
            let place = match group {
                Some(group) => Place::Group { last, active: holds_open_thread(app, group) },
                None if list.in_folders => Place::Folder { foreign: *section != Section::Active },
                None if *section == Section::Working => Place::Working,
                None if *section == Section::Active => app
                    .get::<Sidebar>()
                    .returns
                    .done_until(thread, Timestamp::now())
                    .map_or(Place::List, |until| Place::Returned { until }),
                None => Place::List,
            };
            thread_row(app, thread, place, !list.beside)
        }
        Kind::Group(group) => group_row(app, &group_heading(app, group)),
        Kind::NeedsYou(threads) => headings::needs_you(app, &row.key, *threads),
        Kind::Shelf { section, count, open } => {
            headings::shelf(app, *section, *count, *open, target == Some(*section))
        }
        Kind::Folder(folder) => headings::folder(app, folder),
        Kind::MoreSettled(hidden) => headings::more_settled(app, &row.key, *hidden),
        Kind::MoreInFolder { folder, hidden } => {
            headings::more_in_folder(app, &row.key, folder, *hidden)
        }
        Kind::Marker(section) => headings::marker(app, *section, target == Some(*section)),
    };
    let lifted = dragging.is_some_and(|drag| is_lifted(drag, row));
    let content = if lifted { content.opacity(0.35) } else { content };
    let wrapper = el().w_full().data(RowTag(row.key.clone())).child(content);
    let wrapper = match &row.kind {
        Kind::Thread { thread, .. } => crate::drop_files::row(app, wrapper, thread, false),
        Kind::Group(_) | Kind::Folder(_) => wrapper,
        _ => return wrapper,
    };
    let wrapper = drags(wrapper, &row.key, false);
    // An element takes a press from the row in it along one axis only. Threads also go sideways,
    // to the page.
    if let Kind::Thread { thread, .. } = &row.kind {
        let (wrapper, key) = (drags(el().w_full().child(wrapper), &row.key, true), row.key.clone());
        return t3_sidebar_row::holdable(app, wrapper, thread, move |app, tx, pointer| {
            drag::on_drag(app, tx, &key, pointer);
        });
    }
    wrapper
}

fn drags(row: El, key: &str, sideways: bool) -> El {
    let key = key.to_owned();
    row.claims_drag_axis(sideways).on_drag(move |app: &mut App, drag: &mut Drag, tx: &mut Tx| {
        drag::on_drag(app, tx, &key, drag);
    })
}

fn is_lifted(drag: &drag::Dragging, row: &Row) -> bool {
    match (&drag.lift, &row.kind) {
        (Some(lift), Kind::Thread { thread, .. }) => lift.threads.contains(thread),
        _ => drag.key == row.key,
    }
}

fn thread_row(app: &App, thread: &ThreadRef, place: Place, can_be_open: bool) -> El {
    let sidebar = app.get::<Sidebar>();
    let look = RowLook {
        selected: can_be_open && open_thread_of(app) == Some(thread),
        marked: sidebar.sweep.as_ref().filter(|sweep| !sweep.threads.is_empty()).map_or_else(
            || sidebar.selection.contains(thread),
            |sweep| sweep.threads.contains(thread),
        ),
        place,
    };
    lazy_row(app, thread, look)
}

fn holds_open_thread(app: &App, group: &str) -> bool {
    let open = open_thread_of(app).and_then(|thread| drag::group_of(app, thread));
    open.is_some_and(|id| &*id == group)
}

fn group_heading(app: &App, group: &Group) -> GroupHeading {
    let section = match group.section {
        Section::Pinned => t3_sidebar_row::Section::Pinned,
        // Threads that need the person stand there without their group.
        Section::NeedsYou | Section::Active | Section::Working => t3_sidebar_row::Section::Active,
        Section::Snoozed => t3_sidebar_row::Section::Snoozed,
        Section::Settled => t3_sidebar_row::Section::Settled,
    };
    let key = crate::list::group_key(group.section, &group.id);
    let (id, name, icon) = (group.id.clone(), group.name.clone(), group.icon.clone());
    GroupHeading {
        section,
        group: ThreadGroup { id, name, icon },
        threads: group.members.clone(),
        partial: group.partial,
        open: group.open,
        active: holds_open_thread(app, &group.id),
        on_toggle: Rc::new(move |app, tx| state::toggle(app, tx, &key)),
        new_thread: Some(crate::menus::new_thread_in_group),
    }
}

/// A copy of the dragged row that follows the pointer.
fn ghost(app: &App) -> Option<El> {
    let drag = drag::active(app)?;
    let list = state::list(app);
    let content = match &list.row(&drag.key)?.kind {
        // Not drawn as selected, since the sliding selection belongs to one row.
        Kind::Thread { thread, .. } => lazy_row(app, thread, RowLook::default()),
        Kind::Group(group) => group_row(app, &group_heading(app, group)),
        Kind::Folder(folder) => headings::folder(app, folder),
        _ => return None,
    };
    let c = &app.colors;
    let copy = el()
        .key("sidebar-ghost")
        .absolute(drag.at[0], drag.at[1])
        .w(drag.size[0])
        .radius(8.0)
        .fill(c.overlay)
        .border(1.0, c.overlay_border)
        .shadow(8.0, 24.0, c.shade())
        .raise()
        .inert()
        .a11y_hidden()
        .child(content);
    Some(copy)
}

/// What the search field finds, in the projects the filter lets through.
pub fn found(app: &App) -> Rc<Results> {
    let scope = scope(app);
    search::results(app, search_query(app), |environment, project| {
        scope.contains(environment, project)
    })
}

fn results(app: &App) -> El {
    let rows = search::list(app, &found(app), highlighted_result(app), project_icon);
    viewport(rows).key("sidebar-results")
}

/// Quiet words where the list would be, and a way out.
fn note(app: &App, words: String, action: Option<Button>) -> El {
    let c = &app.colors;
    let words = text(words).font(font::SMALL).color(c.text_muted).wrap().align(rune::Align::Center);
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(16.0)
        .py(24.0)
        .gap(8.0)
        .center_y()
        .child(words)
        .children(action.map(|action| action.size(ButtonSize::Xs).build(app)))
}

/// The open thread of a project that is not in this profile, and a way to put it in.
fn guest(app: &App, at: &At) -> Option<El> {
    let thread =
        open_thread_of(app).filter(|_| at.is_some() && *at == t3_profiles::current(app))?;
    let store = app.get::<Store>();
    let project = store.thread(thread)?.project_id.clone();
    if t3_profiles::is_making(app) || t3_profiles::holds(app, at, &thread.environment, &project) {
        return None;
    }
    let c = &app.colors;
    let found = store.project(&thread.environment, &project)?;
    let environment = thread.environment.clone();
    let add = Button::new(t(app, "Add", &[]))
        .key("profile-guest-add")
        .lead(Icon::Plus)
        .size(ButtonSize::Xs)
        .tooltip(t(app, "Add this project to the profile", &[]))
        .on_press(move |app, tx| t3_profiles::join(app, tx, &environment, &project))
        .build(app);
    let name = text(found.title.clone()).font(font::ROW_STRONG).color(c.text_muted);
    let heading = rune::row()
        .w_full()
        .h(28.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .child(t3_images::project(app, &thread.environment, found, 16.0))
        .child(name.truncate().grow(1.0).w(0.0))
        .child(add);
    let row = thread_row(app, thread, Place::List, true);
    Some(col().key("profile-guest").w_full().pb(8.0).child(heading).child(row))
}

/// Says that the chosen projects have nothing to show. None when no project is chosen.
fn nothing_in_projects(app: &App, scope: &Scope, has_settled: bool) -> Option<El> {
    let selected: Vec<_> = scope.selected_groups().collect();
    let words = match (selected.as_slice(), has_settled) {
        ([], _) => return None,
        ([project], settled) => {
            let name = [("project", project.title.as_str().into())];
            let words = match settled {
                true => "No active threads in {project}",
                false => "No threads in {project} yet",
            };
            t(app, words, &name)
        }
        (_, true) => t(app, "No active threads in these projects", &[]),
        (_, false) => t(app, "No threads in these projects yet", &[]),
    };
    let all = Button::new(t(app, "Show all projects", &[])).key("sidebar-empty-action");
    Some(note(app, words, Some(all.on_press(clear_scope))))
}

fn empty(app: &App, at: &At, scope: &Scope) -> El {
    let store = app.get::<Store>();
    const ACTION: &str = "sidebar-empty-action";
    let action = |label: &str| Button::new(t(app, label, &[])).key(ACTION);
    if store.projects().next().is_none() {
        // Until a machine has sent its projects, there may well be some.
        if !store.shells().any(|(_, shell)| shell.is_loaded()) {
            return el().w_full().grow(1.0);
        }
        let add = action("Add project").lead(Icon::Plus);
        let add = add.on_press(|app, tx| {
            app.run_command("project.add", tx);
        });
        return note(app, t(app, "No projects yet", &[]), Some(add));
    }
    if let Some(id) = at.clone().filter(|_| scope.groups.is_empty()) {
        let choose = action("Choose projects");
        let choose = choose.on_press(move |app, tx| t3_profiles::edit(app, tx, &id, false, ACTION));
        let choose = (!t3_profiles::is_making(app)).then_some(choose);
        return note(app, t(app, "No projects yet", &[]), choose);
    }
    if let Some(note) = nothing_in_projects(app, scope, false) {
        return note;
    }
    if !scope.hidden_environments.is_empty() {
        let show = action("Show all environments");
        let show = show.on_press(|app, tx| set_environments_hidden(app, tx, Vec::new()));
        return note(app, t(app, "No threads in the selected environments", &[]), Some(show));
    }
    note(app, t(app, "No threads yet", &[]), None)
}

/// The key that takes focus when the arrows reach a row. Group headings are left to Tab.
fn focus_key(row: &Row) -> Option<String> {
    match &row.kind {
        Kind::Thread { thread, .. } => Some(row_key(thread)),
        Kind::Shelf { .. } | Kind::Folder(_) => Some(headings::focus_key(&row.key)),
        _ => None,
    }
}

fn on_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    match event.key {
        Key::Escape => select::clear(app),
        Key::Up | Key::Down | Key::Home | Key::End => {
            step(app, tx, &event.key, event.mods.shift);
            true
        }
        _ => false,
    }
}

/// Moves the keyboard's place in the list. With Shift, threads on the way are selected.
fn step(app: &mut App, tx: &mut Tx, key: &Key, selecting: bool) {
    let list = state::list(app);
    let at = match &app.get::<Sidebar>().cursor {
        Some(key) => list.position(key),
        None => open_thread_of(app).and_then(|thread| list.thread_position(thread)),
    };
    let Some((row, focus)) = next_focus(&list.rows, at, key) else { return };
    if selecting && let Kind::Thread { thread, .. } = &row.kind {
        select::extend(app, tx, thread);
    }
    app.get_mut::<Sidebar>().cursor = Some(row.key.clone());
    tx.scroll_into_view_in(pager::here(app), row.key.clone());
    tx.focus_when_shown(focus, true);
}

fn next_focus<'a>(rows: &'a [Row], at: Option<usize>, key: &Key) -> Option<(&'a Row, String)> {
    let stop = |row: &'a Row| Some((row, focus_key(row)?));
    match (key, at) {
        (Key::Home, _) | (Key::Down, None) => rows.iter().find_map(stop),
        (Key::End, _) | (Key::Up, None) => rows.iter().rev().find_map(stop),
        (Key::Down, Some(i)) => rows[i + 1..].iter().find_map(stop).or_else(|| stop(&rows[i])),
        (Key::Up, Some(i)) => rows[..i].iter().rev().find_map(stop).or_else(|| stop(&rows[i])),
        _ => None,
    }
}

//! The two popovers that change a thread's place. An unstarted thread gets one with a column each
//! for project, branch and machine; a started one can only switch branch, in a searchable list.

use std::rc::Rc;
use std::time::Duration;

use rune::{
    Cx, El, GrowthSpec, Key, KeyEvent, PointerPress, ScrollSpec, TextEdit, Tx, col, el, icon, row,
    text,
};
use rune_kit::Placement;
use t3_core::{App, ThreadRef};
use t3_prefs::{t, t_in};
use t3_ui::{FieldSize, Icon, MenuItem, Popover, Toggle, font, keycaps, search_input};

use crate::place::Place;
use crate::rows::{self, Lead, Row};
use crate::{Branches, actions, checkout, place, repositories};

const PLACE: &str = "branch-place";
const SEARCH: &str = "branch-search";
const REF_MENU: &str = "branch-ref-menu";
const SEARCH_ROWS: &str = "branch-search-rows";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Column {
    Project,
    #[default]
    Branch,
    Machine,
}

impl Column {
    fn label(self, app: &App) -> String {
        let (context, label) = match self {
            Column::Project => ("column header, the project a new thread works in", "Project"),
            Column::Branch => ("column header, the git branch a new thread works on", "Branch"),
            Column::Machine => ("column header, the computer a new thread runs on", "Machine"),
        };
        t_in(app, context, label, &[])
    }

    fn key(self) -> &'static str {
        match self {
            Column::Project => "branch-column-project",
            Column::Branch => "branch-column-branch",
            Column::Machine => "branch-column-machine",
        }
    }

    /// What opens the picker at this column, or moves an open one to it.
    fn command(self) -> &'static str {
        match self {
            Column::Project => "composer.workspace",
            Column::Branch => "composer.branch",
            Column::Machine => "composer.host",
        }
    }
}

#[derive(Default)]
pub(crate) struct Picker {
    thread: Option<ThreadRef>,
    column: Column,
    /// None until a key moves it: the row in use is the active one.
    index: Option<usize>,
    /// Typed into the focused column.
    typed: String,
    search: TextEdit,
    /// The ref that was right-clicked.
    menu_ref: String,
}

fn columns(app: &App, place: &Place) -> Vec<Column> {
    let mut columns = Vec::with_capacity(3);
    if place.server.is_none() {
        columns.push(Column::Project);
    }
    if place.offers_modes(app) {
        columns.push(Column::Branch);
    }
    if place::machines(app, place).len() > 1 || place::can_add_to_machine(app, place) {
        columns.push(Column::Machine);
    }
    columns
}

/// Opens the picker of the thread on screen.
pub(crate) fn open(app: &mut App, tx: &mut Tx, column: Column) {
    if let Some(thread) = crate::actions::on_screen(app) {
        open_for(app, tx, &thread, Some(column));
    }
}

/// Without a column it opens at the first.
pub(crate) fn open_for(app: &mut App, tx: &mut Tx, thread: &ThreadRef, column: Option<Column>) {
    let Some(place) = Place::of(app, thread) else { return };
    let editable = place.is_editable();
    let columns = columns(app, &place);
    let column = match column {
        Some(column) if editable && !columns.contains(&column) => return,
        Some(column) => column,
        None => columns.first().copied().unwrap_or_default(),
    };
    if !editable && (column != Column::Branch || !place.is_repo(app) || place.is_scratch(app)) {
        return;
    }
    let (environment, cwd) = (place.environment().clone(), place.cwd().to_owned());
    let project = place.project.id.clone();
    let (is_repo, tracks) = (place.is_repo(app), !place.project.tracked_folders.is_empty());
    let picker = Picker { thread: Some(thread.clone()), column, ..Picker::default() };
    app.get_mut::<Branches>().picker = picker;
    if is_repo {
        checkout::refresh(app, &environment, &cwd);
    }
    if tracks {
        repositories::load(app, &environment, &project);
    }
    t3_ui::open(app, tx, if editable { PLACE } else { SEARCH });
}

pub(crate) fn close(app: &mut App, tx: &mut Tx) {
    for key in [PLACE, SEARCH] {
        if t3_ui::is_open(app, key) {
            t3_ui::close(app, tx, key);
        }
    }
}

/// What the open picker is searching refs for.
pub(crate) fn query(app: &App) -> &str {
    let picker = &app.get::<Branches>().picker;
    if t3_ui::is_open(app, SEARCH) { &picker.search.text } else { typed_in(app, Column::Branch) }
}

fn typed_in(app: &App, column: Column) -> &str {
    let picker = &app.get::<Branches>().picker;
    if picker.column == column { &picker.typed } else { "" }
}

pub(crate) fn is_open_for(app: &App, thread: &ThreadRef) -> bool {
    let is_mine = app.get::<Branches>().picker.thread.as_ref() == Some(thread);
    is_mine && (t3_ui::is_open(app, PLACE) || t3_ui::is_open(app, SEARCH))
}

/// Draws whichever picker is open for the thread, beside the element keyed `anchor`.
pub(crate) fn show(app: &App, cx: &mut Cx<App>, place: &Place, anchor: &str) {
    if !is_open_for(app, place.thread) {
        return;
    }
    if place.is_editable() {
        let stacked = cx.window_size().0 < 640.0;
        Popover::new(PLACE)
            .label(t(app, "Where the thread runs", &[]))
            .placement(Placement::TopStart)
            .padding(0.0)
            .build_beside(app, anchor, || place_columns(app, place, stacked));
    } else {
        Popover::new(SEARCH)
            .label(t(app, "Switch branch", &[]))
            .placement(Placement::TopStart)
            .padding(0.0)
            .width(320.0)
            .build_beside(app, anchor, || search(app, place));
    }
}

fn place_columns(app: &App, place: &Place, stacked: bool) -> El {
    let columns = columns(app, place);
    let focused = app.get::<Branches>().picker.column;
    let focused = if columns.contains(&focused) { Some(focused) } else { columns.first().copied() };
    let thread = place.thread.clone();
    let hairline = app.colors.hairline;
    let edge = if stacked { [1.0, 0.0, 0.0, 0.0] } else { [0.0, 0.0, 0.0, 1.0] };
    let parts = columns.iter().enumerate().map(|(index, &column)| {
        let part = column_view(app, place, column, focused == Some(column), stacked);
        if index > 0 { part.border_sides(edge, hairline) } else { part }
    });
    let root = if stacked { col() } else { row().items_stretch() };
    root.key("branch-columns")
        .focusable(true)
        .no_focus_ring()
        .autofocus()
        .on_key(move |app: &mut App, event: &KeyEvent, tx: &mut Tx| {
            columns_key(app, &thread, event, tx)
        })
        .children(parts)
}

fn column_view(app: &App, place: &Place, column: Column, focused: bool, stacked: bool) -> El {
    let c = &app.colors;
    let picker = &app.get::<Branches>().picker;
    let query = if focused { picker.typed.as_str() } else { "" };
    let rows: Rc<[Row]> = rows::column(app, place, column, query).into();
    let active = if focused { active_row(&rows, picker.index) } else { None };

    let title = if query.is_empty() {
        let ink = if focused { c.text } else { c.text_faint };
        text(column.label(app)).font(font::LABEL).color(ink)
    } else {
        text(query).font(font::SMALL).color(c.text)
    };
    let header = row()
        .h(28.0)
        .w_full()
        .px(8.0)
        .gap(8.0)
        .items_center()
        .child(title.truncate().shrink().grow(1.0))
        .children(shortcut(app, column.command(), focused));

    let notes = match column {
        Column::Branch => branch_notes(app, place, query),
        Column::Project if rows.is_empty() => {
            vec![note(app, t(app, "No matching projects.", &[]))]
        }
        _ => Vec::new(),
    };
    let list = col()
        .key(format!("{}-rows", column.key()))
        .w_full()
        .min_h(0.0)
        .shrink()
        .scroll(ScrollSpec::default())
        .child(listing(place.thread, rows, active, 32.0));
    let origin = (column == Column::Branch && place.starts_worktree() && place.is_repo(app))
        .then(|| start_from_remote(app, place));
    let part = col()
        .key(column.key())
        .role("listbox")
        .label(column.label(app))
        .padding(6.0)
        .max_h(if stacked { 176.0 } else { 288.0 })
        .child(header)
        .child(ref_menu(app, column, list))
        .children(notes)
        .children(origin);
    // "New worktree" shares its row with its keys and a check.
    let wide = stacked || column == Column::Branch;
    part.w(if wide { 280.0 } else { 240.0 })
}

/// The keys that run a command now, or nothing when it has none.
fn shortcut(app: &App, command: &str, active: bool) -> Option<El> {
    let caps = t3_prefs::keys::keycaps(app, command);
    let rest = if active { 1.0 } else { 0.7 };
    (!caps.is_empty()).then(|| keycaps(app, &caps.join("+")).opacity(rest))
}

/// The highlighted row: where the keys are, else the one in use.
fn active_row(rows: &[Row], index: Option<usize>) -> Option<usize> {
    index.or_else(|| rows.iter().position(|row| row.selected)).filter(|&at| at < rows.len())
}

fn note(app: &App, words: String) -> El {
    let c = &app.colors;
    text(words).key("note").font(font::SMALL).color(c.text_faint).wrap().px(8.0).py(6.0).w_full()
}

fn branch_notes(app: &App, place: &Place, query: &str) -> Vec<El> {
    if !place.is_repo(app) {
        if !place.starts_worktree() {
            return Vec::new();
        }
        let base = repositories::base_branch(app, place.environment(), &place.project.id);
        let words = match base {
            None => t(app, "Each repository starts from its own default branch", &[]),
            Some(branch) => {
                t!(app, "Repositories start from {branch} where they have it", branch = branch)
            }
        };
        return vec![note(app, words)];
    }
    ref_notes(app, place, query).into_iter().chain([loader(place, query)]).collect()
}

/// Says why there are no refs to pick.
fn ref_notes(app: &App, place: &Place, query: &str) -> Option<El> {
    let checkout = checkout::get(app, place.environment(), place.cwd());
    let listing = checkout.map(|checkout| checkout.listing(query.trim())).unwrap_or_default();
    if listing.is_loading && listing.refs.is_empty() {
        return Some(note(app, t(app, "Loading refs...", &[])));
    }
    rows::refs(app, place, query).is_empty().then(|| note(app, t(app, "No refs found.", &[])))
}

/// Loads a search once it is on screen, and a typed one when the typing pauses.
fn loader(place: &Place, query: &str) -> El {
    let (environment, cwd) = (place.environment().clone(), place.cwd().to_owned());
    let query = query.trim().to_owned();
    el().absolute(0.0, 0.0).key(format!("load:{environment}:{cwd}:{query}")).on_mount(
        move |app: &mut App, _: &mut Tx| {
            if query.is_empty() {
                return checkout::ensure(app, &environment, &cwd, "");
            }
            let (environment, cwd, asked) = (environment.clone(), cwd.clone(), query.clone());
            t3_ui::after(app, Duration::from_millis(120), move |app, _| {
                if self::query(app).trim() == asked {
                    checkout::ensure(app, &environment, &cwd, &asked);
                }
            });
        },
    )
}

fn listing(thread: &ThreadRef, rows: Rc<[Row]>, active: Option<usize>, height: f32) -> El {
    let (keyed, thread, count) = (rows.clone(), thread.clone(), rows.len());
    // A list taller than the popup is only built where it shows.
    col().w_full().growth(GrowthSpec::default()).virtual_rows(
        count,
        height,
        move |_: &App, at| keyed[at].key.clone().into(),
        move |app: &App, at| row_view(app, &thread, &rows[at], active == Some(at), height),
    )
}

fn row_view(app: &App, thread: &ThreadRef, item: &Row, active: bool, height: f32) -> El {
    let c = &app.colors;
    let size = if height > 30.0 { 16.0 } else { 14.0 };
    let lead = item.lead.as_ref().map(|lead| match lead {
        Lead::Icon(which) => t3_ui::icon(*which, size).color(c.text_muted),
        Lead::Host(kind) => t3_ui::host_icon(app, kind, size),
        Lead::Machine(kind) => t3_ui::machine_icon(app, kind, size).opacity(0.7),
        Lead::Project(environment, project) => t3_images::project(app, environment, project, size),
    });
    let ink = if active { c.text } else { c.text.alpha(0.85) };
    let words = item.note.as_ref().map(|words| {
        text(words.clone()).font(font::TINY).color(c.text_faint).truncate().max_w(110.0)
    });
    let keys = item.command.and_then(|command| shortcut(app, command, active));
    let check = item.selected.then(|| t3_ui::icon(Icon::Check, 14.0).color(c.text_muted));
    let view = row()
        .h(height)
        .w_full()
        .px(8.0)
        .gap(8.0)
        .radius(8.0)
        .items_center()
        .role("option")
        .label(item.label.clone())
        .a11y_selected(item.selected)
        .children(lead)
        .child(text(item.label.clone()).font(font::ROW).color(ink).truncate().shrink().grow(1.0))
        .children(words)
        .children(keys)
        .children(check);
    if let Some(reason) = item.disabled_reason {
        return view.opacity(0.45).aria_disabled(true).help(t(app, reason, &[]));
    }
    let (thread, act) = (thread.clone(), item.act.clone());
    let view = view
        .fill(if active { c.accent_soft() } else { rune::Color::TRANSPARENT })
        .hover_fill(if active { c.accent_soft() } else { c.hover() })
        .on_press(move |app: &mut App, tx: &mut Tx| rows::run(app, tx, &thread, act.clone()));
    let rows::Act::Ref(item) = &item.act else { return view };
    let name = item.name.clone();
    view.on_secondary_press(move |app: &mut App, press: PointerPress, tx: &mut Tx| {
        app.get_mut::<Branches>().picker.menu_ref = name.clone();
        t3_ui::open_menu_at(app, tx, REF_MENU, [press.x, press.y]);
    })
}

/// The menu of whichever ref was right-clicked. Rows are built too late to draw their own.
fn ref_menu(app: &App, column: Column, list: El) -> El {
    if column == Column::Branch && t3_ui::is_open(app, REF_MENU) {
        t3_ui::context_menu(app, REF_MENU, el(), |menu| {
            menu.item(copy_name(app, app.get::<Branches>().picker.menu_ref.clone()))
        });
    }
    list
}

pub(crate) fn copy_name(app: &App, name: String) -> MenuItem {
    MenuItem::new(t(app, "Copy branch name", &[]))
        .icon(Icon::Copy)
        .on_select(move |_, tx| t3_ui::copy(tx, name.clone()))
}

fn start_from_remote(app: &App, place: &Place) -> El {
    let c = &app.colors;
    let thread = place.thread.clone();
    let on = place.start_from_origin();
    let label = t(app, "Start worktree from remote", &[]);
    let toggle = Toggle::new("branch-from-remote", label, on)
        .on_change(move |app, on, tx| actions::set_start_from_origin(app, tx, &thread, on))
        .switch(app);
    let words = text(t(app, "Start from remote", &[])).font(font::SMALL).color(c.text_muted);
    row()
        .w_full()
        .px(8.0)
        .pt(6.0)
        .pb(2.0)
        .gap(6.0)
        .items_center()
        .border_sides([1.0, 0.0, 0.0, 0.0], c.hairline)
        .child(icon(Icon::RefreshCw.glyph(), 12.0).color(c.text_muted))
        .child(words.truncate().shrink().grow(1.0))
        .child(toggle)
}

/// Moves the highlight, and keeps it in sight.
fn highlight(app: &mut App, tx: &mut Tx, index: Option<usize>, row: Option<(&str, String)>) {
    app.get_mut::<Branches>().picker.index = index;
    if let Some((scope, key)) = row {
        tx.scroll_into_view_in(scope, key);
    }
}

fn columns_key(app: &mut App, thread: &ThreadRef, event: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(place) = Place::of(app, thread) else { return false };
    let columns = columns(app, &place);
    let picker = &app.get::<Branches>().picker;
    let at = columns.iter().position(|column| *column == picker.column).unwrap_or(0);
    let Some(&column) = columns.get(at) else { return false };
    let typed = picker.typed.clone();
    let index = picker.index;
    let plain = !(event.mods.cmd || event.mods.ctrl || event.mods.alt || event.mods.logo);
    let sideways = match event.key {
        Key::Right => 1,
        Key::Left => -1,
        Key::Tab if event.mods.shift => -1,
        Key::Tab => 1,
        _ => 0,
    };
    if sideways != 0 {
        if let Some(&next) = at.checked_add_signed(sideways).and_then(|at| columns.get(at)) {
            focus_column(app, next);
        }
        return true;
    }
    match &event.key {
        Key::Escape if !typed.is_empty() => return retype(app, tx, column, String::new(), None),
        Key::Backspace => {
            let mut typed = typed;
            typed.pop();
            let index = (!typed.is_empty()).then_some(0);
            return retype(app, tx, column, typed, index);
        }
        Key::Text(letters) if plain && !(typed.is_empty() && letters.trim().is_empty()) => {
            return retype(app, tx, column, typed + letters, Some(0));
        }
        _ => {}
    }
    let rows = rows::column(app, &place, column, &typed);
    let scope = format!("{}-rows", column.key());
    walk(app, tx, thread, &rows, index, &scope, event)
}

fn retype(app: &mut App, tx: &mut Tx, column: Column, typed: String, index: Option<usize>) -> bool {
    let picker = &mut app.get_mut::<Branches>().picker;
    (picker.column, picker.typed, picker.index) = (column, typed, index);
    tx.scroll_to(format!("{}-rows", column.key()), 0.0, 0.0);
    true
}

/// Up, down and Return over a list of rows.
fn walk(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    rows: &[Row],
    index: Option<usize>,
    scope: &str,
    event: &KeyEvent,
) -> bool {
    let current = active_row(rows, index);
    let last = rows.len().saturating_sub(1);
    let next = match event.key {
        Key::Down => current.map_or(0, |at| (at + 1).min(last)),
        Key::Up => current.map_or(0, |at| at.saturating_sub(1)),
        Key::Enter => {
            let picked = current.and_then(|at| rows.get(at)).or(rows.first());
            if let Some(picked) = picked.filter(|row| row.disabled_reason.is_none()) {
                rows::run(app, tx, thread, picked.act.clone());
            }
            return true;
        }
        _ => return false,
    };
    if let Some(row) = rows.get(next) {
        highlight(app, tx, Some(next), Some((scope, row.key.clone())));
    }
    true
}

/// Moves the keys to another column, which starts afresh.
pub(crate) fn focus_column(app: &mut App, column: Column) {
    let picker = &mut app.get_mut::<Branches>().picker;
    picker.column = column;
    picker.index = None;
    picker.typed.clear();
}

fn search(app: &App, place: &Place) -> El {
    let c = &app.colors;
    let picker = &app.get::<Branches>().picker;
    let query = picker.search.text.as_str();
    let rows: Rc<[Row]> = rows::refs(app, place, query).into();
    // Typing leads to the first match.
    let index = picker.index.or_else(|| (!query.trim().is_empty()).then_some(0));
    let active = active_row(&rows, index);
    let thread = place.thread.clone();
    let field = search_input(&picker.search, t(app, "Search refs...", &[]), FieldSize::Sm)
        .on_edit(|app: &mut App| &mut app.get_mut::<Branches>().picker.search)
        .on_change(|app: &mut App, _: &mut Tx| {
            app.get_mut::<Branches>().picker.index = None;
        })
        .autofocus()
        .on_key_preview(move |app: &mut App, event: &KeyEvent, tx: &mut Tx| {
            search_key(app, &thread, event, tx)
        })
        .build(&app.kit);

    let checkout = checkout::get(app, place.environment(), place.cwd());
    let listed = checkout.map(|checkout| checkout.listing(query.trim())).unwrap_or_default();
    let blocked = listed.refs.iter().find_map(|item| actions::ref_lock(app, place, item));
    let line = |words: String, ink| {
        text(words).font(font::SMALL).color(ink).wrap().w_full().px(12.0).py(6.0)
    };
    let notice = blocked.map(|reason| line(t(app, reason, &[]), c.attention));
    let status = listed.has_more.then(|| {
        let words = t!(
            app,
            "{total, plural, one {Showing {shown} of {total} refs} other {Showing {shown} of {total} refs}}",
            shown = listed.refs.len(),
            total = listed.total
        );
        line(words, c.text_faint)
    });

    let (environment, cwd) = (place.environment().clone(), place.cwd().to_owned());
    let count = rows.len();
    let list = listing(place.thread, rows, active, 28.0).on_visible_rows(
        move |app: &mut App, range: std::ops::Range<usize>| {
            if range.end + 8 >= count {
                let query = query_of_search(app);
                checkout::load_more(app, &environment, &cwd, &query);
            }
            false
        },
    );
    let list = col()
        .key(SEARCH_ROWS)
        .role("listbox")
        .w_full()
        .max_h(224.0)
        .min_h(0.0)
        .padding(4.0)
        .scroll(ScrollSpec::default())
        .child(list);
    col()
        .w_full()
        .child(row().w_full().padding(8.0).child(field))
        .children(notice)
        .child(ref_menu(app, Column::Branch, list))
        .children(ref_notes(app, place, query).map(|note| note.px(12.0)))
        .child(loader(place, query))
        .children(status)
}

fn query_of_search(app: &App) -> String {
    app.get::<Branches>().picker.search.text.trim().to_owned()
}

fn search_key(app: &mut App, thread: &ThreadRef, event: &KeyEvent, tx: &mut Tx) -> bool {
    if !matches!(event.key, Key::Up | Key::Down | Key::Enter) {
        return false;
    }
    let Some(place) = Place::of(app, thread) else { return false };
    let picker = &app.get::<Branches>().picker;
    let query = picker.search.text.clone();
    let index = picker.index.or_else(|| (!query.trim().is_empty()).then_some(0));
    let rows = rows::refs(app, &place, &query);
    walk(app, tx, thread, &rows, index, SEARCH_ROWS, event)
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::time::Instant;

    use super::*;
    use crate::Mode;
    use rune::{AppSpec, Chord, Env, Mods, Runtime};
    use serde_json::{Value, json};
    use t3_core::Environment;
    use t3_store::fixtures::fill_machine;

    fn frames(rt: &mut Runtime<App>) {
        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
    }

    /// The picker of a new thread in Atlas, a project on the machines "home" and "remote".
    fn stage(column: Column) -> (Runtime<App>, ThreadRef) {
        let size = (900.0, 600.0);
        let scene = rune::App::new(AppSpec::new("Picker", size, App::default, |app, cx| {
            let thread = app.get::<ThreadRef>();
            let body = col().w_full().h_full().justify_end().child(crate::toolbar(app, cx, thread));
            app.compose(body, cx)
        }))
        .on_key_capture(t3_prefs::keys::on_key);
        let handle = scene.handle();
        let mut rt = scene.headless_runtime(size, Env::default());
        let app = &mut rt.state;
        app.handle = Some(handle);
        t3_ui::register(app);
        t3_store::register(app);
        t3_prefs::register_in(app, &std::env::temp_dir().join(t3_store::new_id().as_ref()));
        crate::register(app);
        let project = json!([{
            "id": "atlas", "title": "Atlas", "workspaceRoot": "/atlas",
            "repositoryIdentity": { "canonicalKey": "github.com/acme/atlas" }
        }]);
        fill_machine(app, "home", project.clone());
        fill_machine(app, "remote", project);
        let thread = ThreadRef { environment: "home".into(), thread: "draft".into() };
        app.insert(thread.clone());
        app.route = t3_core::Route::Thread(thread.clone());
        let mut tx = Tx::default();
        crate::begin_draft(app, &mut tx, &thread, "atlas".into());
        open_for(app, &mut tx, &thread, Some(column));
        frames(&mut rt);
        (rt, thread)
    }

    /// Connects "home" to a stand-in server with these shortcuts and no others.
    fn connect(rt: &mut Runtime<App>, keybindings: Value) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let mut socket = tungstenite::accept(listener.accept().unwrap().0).unwrap();
            while let Ok(message) = socket.read() {
                let Ok(request) = serde_json::from_slice::<Value>(&message.into_data()) else {
                    continue;
                };
                if request["tag"] == "subscribeServerConfig" {
                    let config = json!({
                        "settings": { "botsEnabled": true }, "keybindings": keybindings,
                    });
                    let event = json!({ "version": 1, "type": "snapshot", "config": config });
                    let chunk =
                        json!({ "_tag": "Chunk", "requestId": request["id"], "values": [event] });
                    let _ = socket.send(tungstenite::Message::text(chunk.to_string()));
                }
            }
        });
        let client = t3_rpc::Client::connect(&url, |_| {}).unwrap();
        let (http_base, access_token) = (String::new(), String::new());
        let machine = Environment { label: "home".into(), http_base, access_token, client };
        rt.state.environments.insert("home".into(), machine);
        rt.update(|app, tx| app.emit(tx, t3_core::intent::Connected("home".into())));
        let started = Instant::now();
        while !t3_prefs::server::is_loaded(&rt.state, "home") {
            assert!(started.elapsed() < Duration::from_secs(10), "no config arrived");
            rt.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(2));
        }
        frames(rt);
    }

    /// The words drawn on the same line as `label` in a column, left to right.
    fn line(rt: &Runtime<App>, column: Column, label: &str) -> Vec<String> {
        let all = rt.elements();
        let inside = |outer: [f32; 4], [x, y, w, h]: [f32; 4]| {
            let (x, y) = (x + w / 2.0, y + h / 2.0);
            x >= outer[0] && x <= outer[0] + outer[2] && y >= outer[1] && y <= outer[1] + outer[3]
        };
        let place = all.iter().find(|it| it.key.as_deref() == Some(column.key())).unwrap().rect;
        let texts = || all.iter().filter(|it| it.text.is_some() && inside(place, it.rect));
        let at = texts().find(|it| it.text.as_deref() == Some(label)).unwrap().rect;
        let row = [place[0], at[1], place[2], at[3]];
        let mut words: Vec<_> = texts().filter(|it| inside(row, it.rect)).collect();
        words.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
        words.into_iter().filter_map(|it| it.text.clone()).collect()
    }

    #[test]
    fn shortcuts_follow_the_users_bindings_and_removed_ones_show_nothing() {
        let (mut rt, _) = stage(Column::Project);
        let rule = |command: &str, key: &str| json!({ "command": command, "shortcut": { "key": key, "altKey": true } });
        let alt = Chord::parse("alt+j").unwrap().keycaps_on(rune::KeyPlatform::current());
        let alt = alt[0].as_str();
        connect(&mut rt, json!([rule("composer.host", "j"), rule("composer.toggleWorktree", "y")]));
        assert_eq!(line(&rt, Column::Project, "Project"), ["Project"]);
        assert_eq!(line(&rt, Column::Branch, "Branch"), ["Branch"]);
        assert_eq!(line(&rt, Column::Machine, "Machine"), ["Machine", alt, "J"]);
        assert_eq!(line(&rt, Column::Branch, "New worktree"), ["New worktree", alt, "Y"]);
        assert_eq!(line(&rt, Column::Branch, "Current checkout"), ["Current checkout"]);
    }

    #[test]
    fn shortcuts_work_while_the_picker_is_open() {
        let (mut rt, thread) = stage(Column::Project);
        let mac = cfg!(target_os = "macos");
        let primary = Mods { cmd: true, ctrl: !mac, logo: mac, ..Mods::NONE };
        let press = |rt: &mut Runtime<App>, key, mods| {
            rt.key(KeyEvent { key, mods });
            frames(rt);
            assert!(is_open_for(&rt.state, &thread));
            let picker = &rt.state.get::<Branches>().picker;
            (picker.column, picker.typed.clone())
        };
        let shift = Mods { shift: true, ..primary };
        let typed = press(&mut rt, Key::Text("a".into()), Mods::NONE);
        assert_eq!(typed, (Column::Project, "a".into()));
        for (key, column) in [('h', Column::Machine), ('g', Column::Branch), ('x', Column::Project)]
        {
            assert_eq!(press(&mut rt, Key::Command(key), shift), (column, String::new()));
        }
        for mode in [Mode::Worktree, Mode::Local] {
            press(&mut rt, Key::Command('x'), Mods { alt: true, ..primary });
            assert_eq!(crate::draft(&rt.state, &thread).unwrap().mode, mode);
            let row =
                rt.elements().into_iter().find(|it| it.text.as_deref() == Some("New worktree"));
            assert!(!row.unwrap().text_cut, "the keys and the check leave room for the label");
        }
    }

    #[test]
    fn hovering_a_disabled_machine_explains_it_without_allowing_a_pick() {
        let (mut rt, thread) = stage(Column::Machine);
        crate::keep_machine_while(&mut rt.state, |_, _| Some("Pinned to home"));
        rt.update(|_, tx| tx.animated());
        frames(&mut rt);
        let remote = rt
            .elements()
            .into_iter()
            .find(|it| it.role == "option" && it.label.as_deref() == Some("remote"))
            .unwrap();
        assert!(remote.disabled);
        let [x, y, w, h] = remote.rect;
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        rt.pointer_move(x, y);
        frames(&mut rt);
        assert_eq!(rt.help_tooltip().map(|(text, _)| text), Some("Pinned to home"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(is_open_for(&rt.state, &thread));
    }
}

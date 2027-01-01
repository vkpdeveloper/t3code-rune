//! The sheet that makes or changes a profile. The sidebar beside it shows every tick at once.

use std::cell::OnceCell;
use std::rc::Rc;

use rune::{
    Color, Cursor, Drag, DragAutoScroll, El, Key, KeyEvent, Phase, ScrollSpec, SpringPair,
    TextEdit, Transition, Tx, Vec2, col, el, row, text,
};
use t3_core::App;
use t3_prefs::t;
use t3_sidebar_chrome::{self as chrome, ProjectGroup, Scope, group_icon};
use t3_store::Id;
use t3_ui::{Button, ButtonSize, FieldSize, Icon, Toast, font, icon, input, motion, toast};

use crate::faces::{self, face};
use crate::saved::{COLORS, Profile};
use crate::{Profiles, current, edit_list, edit_one, find, go, holds_group, marks, put, state};

const NAME: &str = "profile-name";
const SEARCH: &str = "profile-search";
const ROWS: &str = "profile-rows";
const GRID: &str = "profile-icons";
const FACE: &str = "profile-face";
const NAME_LIMIT: usize = 40;
const WIDTH: f32 = 384.0;
const HEIGHT: f32 = 520.0;
/// How far it reaches below the control it came from.
const BELOW: f32 = 32.0;
const ROW: f32 = 32.0;
const CELL: f32 = 36.0;
/// How many icons stand in a line of the grid.
const ACROSS: usize = 10;

pub(crate) struct Sheet {
    pub id: Id,
    /// The control that opened it.
    from: String,
    /// The middle of that control, kept from the first frame: opening can take the control away.
    origin: OnceCell<[f32; 2]>,
    /// Not created yet. Closing the sheet drops it.
    pub draft: bool,
    /// The icon still follows the name.
    auto: bool,
    name: TextEdit,
    search: TextEdit,
    /// The search for an icon, while those show in place of the projects.
    icons: Option<TextEdit>,
    /// The row or cell the keys are on.
    hot: usize,
    /// The row a Shift-click counts from.
    anchor: Option<String>,
    paint: Option<Paint>,
}

/// Rows ticked by dragging over them.
struct Paint {
    from: String,
    on: bool,
    before: Vec<String>,
}

/// Names a row for the pointer that is dragged over it.
struct RowTag(String);

pub fn is_open(app: &App) -> bool {
    app.try_get::<Profiles>().is_some_and(|state| state.sheet.is_some())
}

/// The first color no profile has.
pub fn free_color(list: &[Profile]) -> Option<String> {
    let free = COLORS.iter().find(|color| list.iter().all(|profile| profile.color != **color));
    free.map(|color| (*color).to_owned())
}

/// Opens the sheet for a new profile. It is one once the person presses Create.
pub fn make(app: &mut App, tx: &mut Tx) {
    if is_open(app) || app.window().is_some() {
        return;
    }
    let list = &state(app).list;
    let color = free_color(list).unwrap_or_else(|| COLORS[list.len() % COLORS.len()].to_owned());
    let profile = Profile {
        id: t3_store::new_id(),
        name: String::new(),
        icon: None,
        letters: None,
        color,
        projects: Vec::new(),
        rest: Default::default(),
    };
    draft(app, tx, profile, true);
}

fn draft(app: &mut App, tx: &mut Tx, profile: Profile, auto: bool) {
    let from = if state(app).list.is_empty() { marks::FIRST } else { marks::PLUS };
    show(app, &profile, from, true, auto);
    edit_list(app, tx, |list| list.push(profile));
    tx.focus_when_shown(NAME, false);
}

fn show(app: &mut App, profile: &Profile, from: &str, draft: bool, auto: bool) {
    app.get_mut::<Profiles>().sheet = Some(Sheet {
        id: profile.id.clone(),
        from: from.to_owned(),
        origin: OnceCell::new(),
        draft,
        auto,
        name: TextEdit::new(&profile.name),
        search: TextEdit::new(""),
        icons: None,
        hot: 0,
        anchor: None,
        paint: None,
    });
}

/// Opens the sheet on a profile, on its projects or on its icon. `from` is the key of the control
/// that was pressed.
pub fn edit(app: &mut App, tx: &mut Tx, id: &str, on_icon: bool, from: &str) {
    let Some(profile) = find(app, id).cloned() else { return };
    go(app, tx, Some(profile.id.clone()));
    show(app, &profile, from, false, false);
    tx.animated();
    if on_icon {
        open_icons(app, tx);
    } else {
        tx.focus_when_shown(SEARCH, false);
    }
}

fn open_icons(app: &mut App, tx: &mut Tx) {
    if let Some(sheet) = sheet_mut(app) {
        (sheet.icons, sheet.hot) = (Some(TextEdit::new("")), 0);
        tx.focus_when_shown(GRID, false);
        tx.animated();
    }
}

fn close_icons(app: &mut App, tx: &mut Tx) {
    if let Some(sheet) = sheet_mut(app) {
        (sheet.icons, sheet.hot) = (None, 0);
        let next = if sheet.name.text.trim().is_empty() { NAME } else { SEARCH };
        tx.focus_when_shown(next, false);
        tx.animated();
    }
}

fn sheet_mut(app: &mut App) -> Option<&mut Sheet> {
    app.get_mut::<Profiles>().sheet.as_mut()
}

fn clean(name: &str) -> String {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    name.chars().take(NAME_LIMIT).collect()
}

/// Escape and a press outside. What was ticked in a new profile is not lost: it can come back.
pub fn dismiss(app: &mut App, tx: &mut Tx) {
    let Some(sheet) = app.get_mut::<Profiles>().sheet.take() else { return };
    let Some(profile) = find(app, &sheet.id).cloned() else { return };
    let name = clean(&profile.name);
    if !sheet.draft {
        let name = if name.is_empty() { t(app, "Profile", &[]) } else { name };
        return edit_one(app, tx, &sheet.id, |profile| profile.name = name);
    }
    edit_list(app, tx, |list| list.retain(|known| known.id != sheet.id));
    if name.is_empty() && profile.projects.is_empty() {
        return;
    }
    let name = if name.is_empty() { t(app, "The new profile", &[]) } else { name };
    let title = t(app, "{name} was not created", &[("name", name.into())]);
    let notice = Toast::info(title).key("profile-dropped");
    let (auto, back) = (sheet.auto, t(app, "Bring back", &[]));
    toast(
        app,
        tx,
        notice.action(back, move |app, tx| {
            if !is_open(app) && find(app, &profile.id).is_none() {
                draft(app, tx, profile.clone(), auto);
            }
        }),
    );
}

fn step_back(app: &mut App, tx: &mut Tx) {
    if state(app).sheet.as_ref().is_some_and(|sheet| sheet.icons.is_some()) {
        close_icons(app, tx);
    } else {
        dismiss(app, tx);
    }
}

fn finish(app: &mut App, tx: &mut Tx) {
    let Some(sheet) = &state(app).sheet else { return };
    let (id, name) = (sheet.id.clone(), clean(&sheet.name.text));
    if name.is_empty() {
        return tx.focus(NAME, false);
    }
    app.get_mut::<Profiles>().sheet = None;
    edit_one(app, tx, &id, |profile| profile.name = name);
    go(app, tx, Some(id));
}

/// The projects the search finds, in the order the sidebar has them.
fn found(scope: &Scope, typed: &str) -> Vec<usize> {
    let wanted = typed.trim().to_lowercase();
    let keys = scope.pickable().filter(|group| group.title.to_lowercase().contains(&wanted));
    let keys: Vec<&str> = keys.map(|group| group.key.as_str()).collect();
    let at = |key: &&str| scope.groups.iter().position(|group| group.key == **key);
    keys.iter().filter_map(at).collect()
}

fn listed(app: &App) -> Vec<ProjectGroup> {
    let Some(sheet) = &state(app).sheet else { return Vec::new() };
    let scope = chrome::scope(app);
    found(&scope, &sheet.search.text).into_iter().map(|at| scope.groups[at].clone()).collect()
}

/// Ticks or unticks every row between two, on top of what was ticked `before`.
fn pick(app: &mut App, tx: &mut Tx, ends: [&str; 2], on: bool, before: Option<Vec<String>>) {
    let rows = listed(app);
    let place = |key: &str| rows.iter().position(|group| group.key == key);
    let (Some(a), Some(b)) = (place(ends[0]), place(ends[1])) else { return };
    let Some(sheet) = sheet_mut(app) else { return };
    sheet.hot = b;
    let id = sheet.id.clone();
    edit_one(app, tx, &id, |profile| {
        if let Some(before) = before {
            profile.projects = before;
        }
        for group in &rows[a.min(b)..=a.max(b)] {
            put(profile, group, on);
        }
    });
}

fn press_row(app: &mut App, tx: &mut Tx, key: &str) {
    let Some(sheet) = &state(app).sheet else { return };
    let Some(profile) = find(app, &sheet.id) else { return };
    let rows = listed(app);
    let ticked = |key: &str| {
        rows.iter().find(|group| group.key == key).is_some_and(|group| holds_group(profile, group))
    };
    let anchor = sheet.anchor.clone().filter(|_| tx.mods().shift);
    let anchor = anchor.filter(|anchor| rows.iter().any(|group| group.key == *anchor));
    tx.focus(SEARCH, false);
    if let Some(anchor) = anchor {
        let on = ticked(&anchor);
        return pick(app, tx, [&anchor, key], on, None);
    }
    let (on, before) = (!ticked(key), profile.projects.clone());
    if let Some(sheet) = sheet_mut(app) {
        sheet.anchor = Some(key.to_owned());
        sheet.paint = Some(Paint { from: key.to_owned(), on, before });
    }
    pick(app, tx, [key, key], on, None);
}

fn drag_row(app: &mut App, tx: &mut Tx, key: &str, drag: &mut Drag) {
    match drag.phase {
        Phase::Down => press_row(app, tx, key),
        Phase::Move => {
            let [x, y] = drag.window;
            tx.elements_at_in(ROWS, x, y, |app: &mut App, hits, tx| {
                let Some(RowTag(to)) = hits.iter().find_map(|hit| hit.data::<RowTag>()) else {
                    return tx.live_only();
                };
                let Some(paint) = state(app).sheet.as_ref().and_then(|it| it.paint.as_ref()) else {
                    return tx.live_only();
                };
                let (from, on, before) = (paint.from.clone(), paint.on, paint.before.clone());
                pick(app, tx, [&from, to], on, Some(before));
            });
            tx.live_only();
        }
        Phase::Up => {
            if let Some(sheet) = sheet_mut(app) {
                sheet.paint = None;
            }
            tx.live_only();
        }
    }
}

fn done_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    let done = event.key == Key::Enter && (event.mods.ctrl || event.mods.cmd);
    if done {
        finish(app, tx);
    }
    done
}

fn name_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    if done_key(app, event, tx) {
        return true;
    }
    let Some(sheet) = &state(app).sheet else { return false };
    let next = if sheet.icons.is_some() { GRID } else { SEARCH };
    match event.key {
        Key::Enter if find(app, &sheet.id).is_some_and(|it| !it.projects.is_empty()) => {
            finish(app, tx);
        }
        Key::Enter | Key::Down => tx.focus(next, false),
        _ => return false,
    }
    true
}

fn search_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    if done_key(app, event, tx) {
        return true;
    }
    let Some(sheet) = &state(app).sheet else { return false };
    let Some(profile) = find(app, &sheet.id) else { return false };
    let (rows, typed) = (listed(app), sheet.search.text.to_lowercase());
    let at = sheet.hot.min(rows.len().saturating_sub(1));
    let on = rows.get(at).is_some_and(|group| holds_group(profile, group));
    match event.key {
        Key::Enter => finish(app, tx),
        Key::Up | Key::Down if !rows.is_empty() => {
            let to = if event.key == Key::Up { at.saturating_sub(1) } else { at + 1 };
            let to = to.min(rows.len() - 1);
            if event.mods.shift {
                // The next row becomes what this one is.
                pick(app, tx, [&rows[to].key, &rows[to].key], on, None);
            }
            if let Some(sheet) = sheet_mut(app) {
                sheet.hot = to;
            }
            tx.scroll_into_view_in(ROWS, row_key(&rows[to]));
        }
        // Space ticks the row, unless a project really has a space there.
        Key::Text(ref sign)
            if sign == " "
                && !rows.is_empty()
                && (typed.is_empty()
                    || rows.iter().all(|group| {
                        !group.title.to_lowercase().contains(&format!("{typed} "))
                    })) =>
        {
            if let Some(sheet) = sheet_mut(app) {
                sheet.anchor = Some(rows[at].key.clone());
                // The next word takes the place of this one.
                sheet.search.set_selection(0, sheet.search.text.len());
            }
            pick(app, tx, [&rows[at].key, &rows[at].key], !on, None);
        }
        _ => return false,
    }
    true
}

#[derive(Clone, PartialEq)]
enum Cell {
    Letters(String),
    Icon(&'static str),
}

fn cells(typed: &str) -> Vec<Cell> {
    let letters = faces::letters(typed).map(Cell::Letters);
    letters.into_iter().chain(faces::found(typed).into_iter().map(Cell::Icon)).collect()
}

fn wear(app: &mut App, tx: &mut Tx, cell: &Cell) {
    let Some(sheet) = sheet_mut(app) else { return };
    sheet.auto = false;
    let id = sheet.id.clone();
    edit_one(app, tx, &id, |profile| {
        (profile.icon, profile.letters) = match cell {
            Cell::Letters(letters) => (None, Some(letters.clone())),
            Cell::Icon(name) => (Some((*name).to_owned()), None),
        };
    });
    close_icons(app, tx);
}

fn grid_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    if done_key(app, event, tx) {
        return true;
    }
    let Some(sheet) = sheet_mut(app) else { return false };
    let Some(typed) = sheet.icons.as_ref().map(|edit| edit.text.clone()) else { return false };
    let cells = cells(&typed);
    let at = sheet.hot.min(cells.len().saturating_sub(1));
    let to = match event.key {
        Key::Enter => {
            if let Some(cell) = cells.get(at) {
                wear(app, tx, cell);
            }
            return true;
        }
        Key::Down => at + ACROSS,
        Key::Up => at.checked_sub(ACROSS).unwrap_or(at),
        // Within the words that are typed, the arrows belong to them.
        Key::Right if typed.is_empty() => at + 1,
        Key::Left if typed.is_empty() => at.saturating_sub(1),
        _ => return false,
    };
    if to < cells.len() {
        sheet.hot = to;
        tx.scroll_into_view_in(ROWS, format!("profile-cell-{to}"));
    }
    true
}

pub fn overlay(app: &App, cx: &mut rune::Cx<App>) -> El {
    let Some((sheet, profile)) =
        state(app).sheet.as_ref().and_then(|sheet| Some((sheet, find(app, &sheet.id)?)))
    else {
        // Out of the row as the open one is. Else opening would slide it in from the row's end.
        return el().absolute(0.0, 0.0);
    };
    let side = state(app).side.get();
    let (width, height) = (cx.window_width(), cx.window_height());
    let room = (width - side - 24.0).min(WIDTH);
    let tall = (height - 72.0).min(HEIGHT);
    let origin = *sheet.origin.get_or_init(|| {
        let middle = |[x, y, w, h]: [f32; 4]| [x + w / 2.0, y + h / 2.0];
        // A hidden sidebar has no such control.
        cx.window_layout(&sheet.from).map_or([side, height], middle)
    });
    let left = side + 12.0;
    let above = ((origin[1] + BELOW).min(height - 16.0) - tall).max(56.0);
    let fade = Transition::opacity().springs(motion::OVERLAY);
    let scrim = el()
        .key("profile-scrim")
        .absolute(side, 0.0)
        .size((width - side).max(0.0), height)
        .fill(app.kit.c.scrim)
        .transition(fade);
    let panel = t3_ui::surface(app, col(), 14.0)
        .key("profile-sheet")
        .absolute(left, above)
        .size(room, tall)
        .clip_rounded(14.0)
        .role("dialog")
        .label(t(app, if sheet.draft { "New profile" } else { "Change profile" }, &[]))
        .modal_tx(true, |app: &mut App, tx: &mut Tx| step_back(app, tx))
        .transition(grow([(origin[0] - left) / room, (origin[1] - above) / tall]))
        .child(top(app, sheet, profile, room))
        .child(middle(app, sheet, profile))
        .child(bottom(app, sheet, profile));
    el().absolute(0.0, 0.0).child(scrim).child(panel)
}

/// Comes out of the control that opened it, at `origin` in parts of the sheet's own size.
fn grow(origin: [f32; 2]) -> Transition {
    let enter = Transition::scale_anchor(0.7, Vec2::new(origin[0], origin[1])).allow_small_scale();
    let springs = SpringPair::new(motion::CONTROL, motion::OVERLAY.exit);
    Transition::asymmetric(enter, Transition::opacity()).springs(springs)
}

fn top(app: &App, sheet: &Sheet, profile: &Profile, room: f32) -> El {
    let c = &app.colors;
    let ink = faces::color(app, &profile.color);
    let pen = row()
        .absolute(38.0, 38.0)
        .size(20.0, 20.0)
        .center()
        .radius(10.0)
        .fill(c.raised)
        .outline(2.0, 0.0, c.overlay)
        .child(icon(Icon::Pencil, 10.0).color(c.text_muted));
    let big = row()
        .key(FACE)
        .size(54.0, 54.0)
        .center()
        .radius(12.0)
        .fill(ink.alpha(0.16))
        .role("button")
        .label(t(app, "Change the icon", &[]))
        .help(t(app, "Change the icon", &[]))
        .expanded(sheet.icons.is_some())
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, 1.0, c.focus)
        .cursor(Cursor::Pointer)
        .on_press(|app: &mut App, tx: &mut Tx| {
            if state(app).sheet.as_ref().is_some_and(|sheet| sheet.icons.is_some()) {
                close_icons(app, tx);
            } else {
                open_icons(app, tx);
            }
        })
        .child(face(profile, 26.0, ink))
        .child(pen);
    let name = input(&sheet.name, t(app, "Name", &[]), FieldSize::Md)
        .placeholder(t(app, "Name this profile", &[]))
        .plain()
        .autofocus()
        .on_edit_opt(|app: &mut App| sheet_mut(app).map(|sheet| &mut sheet.name))
        .on_change(named)
        .on_key_preview(name_key)
        .build(&app.kit)
        .key(NAME);
    let dots = COLORS.iter().map(|name| dot(app, profile, name));
    let who = col()
        .w((room - 54.0 - 14.0 - 32.0 - 24.0).max(0.0))
        .gap(4.0)
        // In line with the colors under it.
        .child(name.w_full().ml(-9.0))
        .child(row().gap(2.0).children(dots));
    let close = Button::icon(Icon::X, t(app, "Close", &[]))
        .key("profile-close")
        .size(ButtonSize::Md)
        .on_press(dismiss)
        .build(app)
        .pin(None, Some(8.0), Some(8.0), None);
    row()
        .w_full()
        .px(16.0)
        .pt(16.0)
        .pb(14.0)
        .gap(14.0)
        .items_center()
        .child(big)
        .child(who)
        .child(close)
}

/// The icon follows the name until somebody picks one.
fn named(app: &mut App, tx: &mut Tx) {
    let Some(sheet) = &state(app).sheet else { return };
    let (id, name, auto) = (sheet.id.clone(), sheet.name.text.clone(), sheet.auto);
    edit_one(app, tx, &id, |profile| {
        if auto {
            profile.icon = faces::guess(&name).map(str::to_owned);
        }
        profile.name = name;
    });
}

fn dot(app: &App, profile: &Profile, name: &'static str) -> El {
    let c = &app.colors;
    let chosen = profile.color == name;
    let (ink, id) = (faces::color(app, name), profile.id.clone());
    let mut label = name.to_owned();
    label[..1].make_ascii_uppercase();
    row()
        .key(format!("profile-color-{name}"))
        .size(24.0, 24.0)
        .center()
        .radius(12.0)
        .border(1.5, if chosen { ink } else { Color::TRANSPARENT })
        .role("button")
        .label(t3_prefs::t_in(app, "colour name, project icon colour", &label, &[]))
        .checked(chosen)
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, 1.0, c.focus)
        .cursor(Cursor::Pointer)
        .on_press(move |app: &mut App, tx: &mut Tx| {
            edit_one(app, tx, &id, |profile| profile.color = name.to_owned());
        })
        .child(el().size(14.0, 14.0).radius(7.0).fill(ink))
}

fn middle(app: &App, sheet: &Sheet, profile: &Profile) -> El {
    let c = &app.colors;
    let field = match &sheet.icons {
        Some(typed) => input(typed, t(app, "Search icons", &[]), FieldSize::Md)
            .placeholder(t(app, "Search icons, or type two letters", &[]))
            .plain()
            .on_edit_opt(|app: &mut App| sheet_mut(app)?.icons.as_mut())
            .on_change(searched)
            .on_key_preview(grid_key)
            .build(&app.kit)
            .key(GRID),
        None => input(&sheet.search, t(app, "Search projects", &[]), FieldSize::Md)
            .placeholder(t(app, "Search projects", &[]))
            .plain()
            .on_edit_opt(|app: &mut App| sheet_mut(app).map(|sheet| &mut sheet.search))
            .on_change(searched)
            .on_key_preview(search_key)
            .build(&app.kit)
            .key(SEARCH),
    };
    let line = row()
        .w_full()
        .h(40.0)
        .shrink_by(0.0)
        .pl(16.0)
        .pr(8.0)
        .gap(4.0)
        .center_y()
        .border_sides([1.0, 0.0, 1.0, 0.0], c.hairline)
        .child(icon(Icon::Search, 15.0).color(c.text_faint))
        .child(field.grow(1.0).w(0.0));
    let inside = match &sheet.icons {
        Some(typed) => grid(app, sheet, profile, &typed.text),
        None => projects(app, sheet, profile),
    };
    let list = col()
        .key(ROWS)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .scroll_drag_auto_scroll(DragAutoScroll::default().on_pointer_drag(true))
        .child(inside);
    col().w_full().grow(1.0).min_h(0.0).child(line).child(list)
}

fn searched(app: &mut App, tx: &mut Tx) {
    if let Some(sheet) = sheet_mut(app) {
        (sheet.hot, sheet.anchor) = (0, None);
    }
    tx.scroll_to_instant(ROWS, 0.0, 0.0);
}

fn quiet(app: &App, words: &str) -> El {
    let words = text(t(app, words, &[])).font(font::ROW).color(app.colors.text_muted);
    row().w_full().h(72.0).center().child(words)
}

fn row_key(group: &ProjectGroup) -> String {
    format!("profile-pick-{}", group.key)
}

fn projects(app: &App, sheet: &Sheet, profile: &Profile) -> El {
    let rows = listed(app);
    if rows.is_empty() {
        return quiet(app, "No projects found");
    }
    let hot = sheet.hot.min(rows.len() - 1);
    let rows = rows.iter().enumerate().map(|(at, group)| line(app, profile, group, at == hot));
    col().w_full().padding(5.0).role("listbox").label(t(app, "Projects", &[])).children(rows)
}

fn line(app: &App, profile: &Profile, group: &ProjectGroup, hot: bool) -> El {
    let c = &app.colors;
    let on = holds_group(profile, group);
    let ink = faces::color(app, &profile.color);
    let check = on.then(|| icon(Icon::Check, 11.0).color(c.overlay).transition(motion::pop()));
    let tick = row()
        .size(16.0, 16.0)
        .center()
        .radius(5.0)
        .fill(if on { ink } else { Color::TRANSPARENT })
        .border(1.5, if on { ink } else { c.text_faint })
        .children(check);
    let others = state(app).list.iter().filter(|it| it.id != profile.id && holds_group(it, group));
    let others: Vec<&str> = others.map(|it| it.name.as_str()).collect();
    let also = (!others.is_empty()).then(|| {
        let words = t(app, "in {profiles}", &[("profiles", others.join(", ").into())]);
        text(words).font(font::SMALL).color(c.text_faint).truncate().max_w(150.0)
    });
    let key = group.key.clone();
    let line = row()
        .key(row_key(group))
        .w_full()
        .h(ROW)
        .px(10.0)
        .gap(9.0)
        .center_y()
        .radius(7.0)
        .role("option")
        .label(group.title.clone())
        .a11y_selected(on)
        .cursor(Cursor::Pointer)
        .data(RowTag(group.key.clone()))
        .on_drag(move |app: &mut App, drag: &mut Drag, tx: &mut Tx| drag_row(app, tx, &key, drag))
        .child(tick)
        .child(group_icon(app, group, 16.0))
        .child(text(group.title.clone()).font(font::ROW).color(c.text).truncate().grow(1.0).w(0.0))
        .children(also);
    if hot { line.fill(c.hover()) } else { line.hover_fill(c.hover()) }
}

fn grid(app: &App, sheet: &Sheet, profile: &Profile, typed: &str) -> El {
    let c = &app.colors;
    let cells = Rc::new(cells(typed));
    if cells.is_empty() {
        return quiet(app, "No icons found");
    }
    let ink = faces::color(app, &profile.color);
    let hot = sheet.hot.min(cells.len() - 1);
    let one = |(at, cell): (usize, &Cell)| {
        let (chosen, label, glyph) = match cell {
            Cell::Letters(letters) => {
                let style = rune::TextStyle::new(13.0, 700.0).lh(18.0);
                let glyph = text(letters.clone()).font(style).color(c.text);
                (profile.letters.as_ref() == Some(letters), letters.clone(), glyph)
            }
            Cell::Icon(name) => {
                let chosen = profile.icon.as_deref() == Some(name);
                let glyph = t3_ui::lucide(name).map_or_else(el, |glyph| {
                    let ink = if chosen { ink } else { c.text_muted };
                    rune::icon(glyph, 18.0).color(ink).a11y_hidden()
                });
                (chosen, name.replace('-', " "), glyph)
            }
        };
        let pressed = cell.clone();
        let cell = row()
            .key(format!("profile-cell-{at}"))
            .size(CELL, CELL)
            .center()
            .radius(8.0)
            .role("button")
            .label(label.clone())
            .help(label)
            .checked(chosen)
            .cursor(Cursor::Pointer)
            .on_press(move |app: &mut App, tx: &mut Tx| wear(app, tx, &pressed))
            .child(glyph);
        if chosen {
            cell.fill(ink.alpha(0.18))
        } else if at == hot {
            cell.fill(c.hover())
        } else {
            cell.hover_fill(c.hover())
        }
    };
    row().w_full().padding(10.0).flex_wrap().children(cells.iter().enumerate().map(one))
}

fn bottom(app: &App, sheet: &Sheet, profile: &Profile) -> El {
    let c = &app.colors;
    let scope = chrome::scope(app);
    let count = scope.pickable().filter(|group| holds_group(profile, group)).count();
    let words = "{count, plural, =1 {1 project} other {{count} projects}}";
    let words = t(app, words, &[("count", (count as i64).into())]);
    let done = t(app, if sheet.draft { "Create" } else { "Done" }, &[]);
    let done = Button::new(done)
        .key("profile-done")
        .primary()
        .disabled(clean(&sheet.name.text).is_empty())
        .on_press(finish);
    row()
        .w_full()
        .h(52.0)
        .shrink_by(0.0)
        .pl(16.0)
        .pr(10.0)
        .center_y()
        .border_sides([1.0, 0.0, 0.0, 0.0], c.hairline)
        .child(text(words).font(font::ROW).color(c.text_muted).grow(1.0).w(0.0))
        .child(done.build(app))
}

/// Whether the profile on the sidebar is only being made.
pub(crate) fn is_draft(app: &App) -> bool {
    state(app).sheet.as_ref().is_some_and(|sheet| sheet.draft)
        && current(app) != crate::on_sidebar(app)
}

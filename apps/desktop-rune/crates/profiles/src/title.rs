//! The name above the list, renaming in place, and the menu of a profile.

use rune::{El, TextEdit, Tx, row, text};
use t3_core::App;
use t3_prefs::t;
use t3_store::Id;
use t3_ui::{
    Button, ButtonSize, FieldSize, Icon, Menu, MenuItem, context_menu, font, input, menu, motion,
    open_menu_at,
};

use crate::faces::{self, face};
use crate::{At, Profiles, delete, duplicate, edit, edit_one, find, go, has_any, sheet, state};

const MENU: &str = "profile-menu";
const LINE: &str = "profile-title";
const FACE: &str = "profile-title-face";
const DOTS: &str = "profile-title-menu";
const FIELD: &str = "profile-rename";

pub(crate) struct Rename {
    id: Id,
    name: TextEdit,
}

/// The line above the list that says where the person is. None without profiles.
pub fn title(app: &App, at: &At) -> Option<El> {
    if !has_any(app) {
        return None;
    }
    let c = &app.colors;
    let line = row().w_full().h(32.0).pl(16.0).pr(8.0).gap(4.0).center_y().shrink_by(0.0);
    let Some(profile) = at.as_ref().and_then(|id| find(app, id)) else {
        let name = text(t(app, "All projects", &[])).font(font::ROW_STRONG).color(c.text);
        let mark = faces::every(16.0, c.text_muted);
        return Some(line.gap(8.0).child(mark).child(name.truncate()));
    };
    let id = profile.id.clone();
    let ink = faces::color(app, &profile.color);
    let mark = row()
        .key(FACE)
        .size(24.0, 24.0)
        .ml(-4.0)
        .center()
        .radius(6.0)
        .hover_fill(c.hover())
        .role("button")
        .label(t(app, "Change the icon", &[]))
        .help(t(app, "Change the icon", &[]))
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, -1.5, c.focus)
        .on_press({
            let id = id.clone();
            move |app: &mut App, tx: &mut Tx| edit(app, tx, &id, true, FACE)
        })
        .child(face(profile, 16.0, ink));
    let renaming = state(app).rename.as_ref().filter(|it| it.id == id);
    if let Some(rename) = renaming {
        let field = input(&rename.name, t(app, "Name", &[]), FieldSize::Sm)
            .on_edit_opt(|app: &mut App| {
                app.get_mut::<Profiles>().rename.as_mut().map(|rename| &mut rename.name)
            })
            .select_all_on_focus(true)
            .on_submit(keep)
            .on_blur(keep)
            .on_key_preview(|app: &mut App, event: &rune::KeyEvent, tx: &mut Tx| {
                let out = event.key == rune::Key::Escape;
                if out {
                    drop_rename(app);
                    tx.animated();
                }
                out
            })
            .build(&app.kit)
            .key(FIELD);
        return Some(line.child(mark).child(field.grow(1.0).w(0.0)));
    }
    let named = !profile.name.trim().is_empty();
    let words = if named { profile.name.clone() } else { t(app, "New profile", &[]) };
    let name = row()
        .key("profile-title-name")
        .h(24.0)
        .px(4.0)
        .center_y()
        .radius(6.0)
        .shrink()
        .min_w(0.0)
        .child(
            text(words)
                .font(font::ROW_STRONG)
                .color(if named { c.text } else { c.text_faint })
                .truncate(),
        );
    if sheet::is_draft(app) {
        return Some(line.child(mark).child(name));
    }
    let renamed = id.clone();
    let name = name
        .hover_fill(c.hover())
        .role("button")
        .label(t(app, "Rename profile", &[]))
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, -1.5, c.focus)
        .on_press(move |app: &mut App, tx: &mut Tx| rename(app, tx, &renamed));
    let dots = Button::icon(Icon::Ellipsis, t(app, "Profile menu", &[])).size(ButtonSize::Xs);
    let from = format!("{DOTS}-trigger");
    let dots = menu(app, DOTS, dots.build(app), |menu| items(app, &id, &from, menu));
    let line = line.key(LINE).hover_group().child(mark).child(name);
    let line = line.child(rune::el().grow(1.0)).child(motion::reveal_on_hover(dots, LINE));
    Some(line.on_secondary_press(move |app: &mut App, press: rune::PointerPress, tx: &mut Tx| {
        open_menu(app, tx, &id, LINE, [press.x, press.y]);
    }))
}

pub(crate) fn rename(app: &mut App, tx: &mut Tx, id: &Id) {
    let Some(name) = find(app, id).map(|profile| profile.name.clone()) else { return };
    go(app, tx, Some(id.clone()));
    let name = TextEdit::new(&name);
    app.get_mut::<Profiles>().rename = Some(Rename { id: id.clone(), name });
    tx.focus_when_shown(FIELD, false);
    tx.animated();
}

fn keep(app: &mut App, tx: &mut Tx) {
    let Some(rename) = app.get_mut::<Profiles>().rename.take() else { return };
    let name = rename.name.text.split_whitespace().collect::<Vec<_>>().join(" ");
    let name: String = name.chars().take(40).collect();
    if !name.is_empty() {
        edit_one(app, tx, &rename.id, |profile| profile.name = name);
    }
    tx.animated();
}

pub fn drop_rename(app: &mut App) {
    app.get_mut::<Profiles>().rename = None;
}

pub(crate) fn open_menu(app: &mut App, tx: &mut Tx, id: &Id, from: &str, point: [f32; 2]) {
    app.get_mut::<Profiles>().menu = Some((id.clone(), from.to_owned()));
    open_menu_at(app, tx, MENU, point);
}

/// Draws the menu of the profile it was opened on, whatever moves below it.
pub(crate) fn mark_menu(app: &App) {
    let menu = state(app).menu.as_ref().filter(|(id, _)| find(app, id).is_some());
    let Some((id, from)) = menu else { return };
    context_menu(app, MENU, rune::el(), |menu| items(app, id, from, menu));
}

fn items(app: &App, id: &Id, from: &str, menu: Menu) -> Menu {
    let item = |label: &str, glyph: Icon, run: fn(&mut App, &mut Tx, &Id)| {
        let id = id.clone();
        let item = MenuItem::new(t(app, label, &[])).icon(glyph);
        item.on_select(move |app, tx| run(app, tx, &id))
    };
    let edits = |label: &str, glyph: Icon, on_icon: bool| {
        let (id, from) = (id.clone(), from.to_owned());
        let item = MenuItem::new(t(app, label, &[])).icon(glyph);
        item.on_select(move |app, tx| edit(app, tx, &id, on_icon, &from))
    };
    menu.item(edits("Choose projects", Icon::ListChecks, false))
        .item(item("Rename", Icon::Pencil, rename))
        .item(edits("Change icon and color", Icon::Palette, true))
        .item(item("Duplicate", Icon::Copy, |app, tx, id| duplicate(app, tx, id)))
        .separator()
        .item(item("Delete", Icon::Trash2, |app, tx, id| delete(app, tx, id)).danger())
}

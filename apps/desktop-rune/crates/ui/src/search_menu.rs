use std::rc::Rc;

use rune::{El, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, row, text, text_input};
use rune_kit::Placement;
use t3_core::App;

use crate::badge::split_keys;
use crate::button::Handler;
use crate::icons::{Icon, brand, icon};
use crate::menu::{Entry, Menu, MenuItem};
use crate::popover::Popover;
use crate::state::{self, Ui, close};
use crate::{Button, ButtonSize, font};

const WIDTH: f32 = 330.0;
/// About ten rows. The rest scroll.
const TALLEST: f32 = 372.0;
const ROW: f32 = 32.0;

/// What is typed in the open one, and where its keys are.
#[derive(Default)]
pub(crate) struct Search {
    edit: TextEdit,
    /// Among the options, including unavailable ones with explanations.
    at: usize,
    /// The submenus gone into, by their labels.
    path: Vec<String>,
}

/// Opens the [`search_menu`] drawn under `key`.
pub fn open_search_menu(app: &mut App, tx: &mut Tx, key: &str) {
    app.get_mut::<Ui>().search = Search::default();
    state::open(app, tx, key);
}

/// A menu as a list under a search field, which also finds what its submenus hold. It stands beside
/// the element keyed `anchor`. `fill` runs only while it is open.
pub fn search_menu(
    app: &App,
    key: &str,
    anchor: &str,
    placeholder: String,
    placement: Placement,
    fill: impl FnOnce(Menu) -> Menu,
) {
    Popover::new(key)
        .label(placeholder.clone())
        .placement(placement)
        .padding(0.0)
        .width(WIDTH)
        .build_beside(app, anchor, || content(app, key, placeholder, fill(Menu::default())));
}

struct Row {
    item: MenuItem,
    /// The submenus on the way to it.
    under: Vec<String>,
}

enum Line {
    Heading(String),
    Row(Box<Row>),
}

fn content(app: &App, key: &str, placeholder: String, menu: Menu) -> El {
    let c = &app.colors;
    let search = &app.get::<Ui>().search;
    let (entries, path) = inside(menu.entries, &search.path);
    let lines = lines(entries, search.edit.text.trim());
    let list_key = format!("{key}-list");

    let choices = lines
        .iter()
        .filter(|line| matches!(line, Line::Row(row) if row.item.disabled != Some(None)));
    let count = choices.count();
    let at = search.at.min(count.saturating_sub(1));
    let mut chosen = None;
    let mut reason = None;
    let mut index = 0;
    let rows: Vec<El> = lines
        .into_iter()
        .enumerate()
        .map(|(place, line)| match line {
            Line::Heading(label) => {
                let label = text(label).font(font::LABEL).color(c.text_faint).truncate();
                row().key(format!("heading-{place}")).w_full().px(10.0).pt(8.0).pb(4.0).child(label)
            }
            Line::Row(line) if line.item.disabled == Some(None) => {
                draw(app, *line).aria_disabled(true).opacity(0.5)
            }
            Line::Row(line) => {
                let mine = index;
                let run = line.is_choice().then(|| line.choose(key, &path));
                index += 1;
                if mine == at {
                    chosen = run.clone();
                    reason = line.item.disabled.clone().flatten();
                }
                let option = draw(app, *line)
                    .key(row_key(mine))
                    .fill(if mine == at { c.hover() } else { c.hover().alpha(0.0) })
                    .a11y_selected(mine == at)
                    // Moving, not hovering: rows that scroll under a still pointer stay as they are.
                    .on_pointer_move_local(move |app: &mut App, _, tx: &mut Tx| {
                        let search = &mut app.get_mut::<Ui>().search;
                        if search.at == mine {
                            tx.live_only();
                        }
                        search.at = mine;
                    });
                match run {
                    Some(run) => option.on_press(move |app: &mut App, tx: &mut Tx| run(app, tx)),
                    None => option.aria_disabled(true).opacity(0.5),
                }
            }
        })
        .collect();
    let none = rows.is_empty().then(|| {
        let words = text("No matching actions.").font(font::SMALL).color(c.text_muted);
        row().key("none").w_full().h(56.0).center().child(words)
    });

    let (owned, menu) = (list_key.clone(), key.to_owned());
    let keys = move |app: &mut App, event: &KeyEvent, tx: &mut Tx| {
        let plain = !event.mods.cmd && !event.mods.alt && !event.mods.ctrl;
        let to = match event.key {
            Key::Down if plain && count > 0 => (at + 1) % count,
            Key::Up if plain && count > 0 => (at + count - 1) % count,
            Key::Enter if tx.key_repeat() => return true,
            Key::Enter => {
                if let Some(run) = &chosen {
                    run(app, tx);
                }
                return true;
            }
            Key::Backspace if app.get::<Ui>().search.edit.text.is_empty() => {
                return !tx.key_repeat() && back(app, tx, &menu);
            }
            _ => return false,
        };
        app.get_mut::<Ui>().search.at = to;
        // The heading above the first row comes into view with it.
        if to == 0 {
            tx.scroll_to(owned.clone(), 0.0, 0.0);
        } else {
            tx.scroll_into_view_in(owned.clone(), row_key(to));
        }
        true
    };
    let place = search.path.last().cloned().unwrap_or(placeholder);
    let field = text_input(&search.edit, font::BODY)
        .key(field_key(key))
        .color(c.text)
        .label(place.clone())
        .placeholder(place, c.text_faint)
        .caret_color(c.text)
        .single_line()
        .on_edit(|app: &mut App| &mut app.get_mut::<Ui>().search.edit)
        .on_input_change(|app: &mut App, _: &mut Tx| app.get_mut::<Ui>().search.at = 0)
        .on_key_preview(keys)
        .autofocus()
        .min_w(0.0)
        .grow(1.0)
        .shrink();
    let lead = if search.path.is_empty() {
        icon(Icon::Search, 16.0).color(c.text_faint)
    } else {
        let menu = key.to_owned();
        Button::icon(Icon::ChevronLeft, "Back")
            .key(format!("{key}-back"))
            .size(ButtonSize::Xs)
            .on_press(move |app, tx| _ = back(app, tx, &menu))
            .build(app)
    };
    let head = row()
        .w_full()
        .h(46.0)
        .px(14.0)
        .gap(10.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], c.hairline)
        .child(row().size(18.0, 18.0).center().shrink_by(0.0).child(lead))
        .child(field);
    let list = col()
        .key(list_key)
        .w_full()
        .max_h(TALLEST)
        .min_h(0.0)
        .padding(5.0)
        .scroll(ScrollSpec::default())
        .role("listbox")
        .children(rows)
        .children(none);
    let hint =
        reason.map(|why| text(why).font(font::SMALL).color(c.text_muted).wrap().px(12.0).pb(8.0));
    col().w_full().min_h(0.0).child(head).child(list).children(hint)
}

fn field_key(key: &str) -> String {
    format!("{key}-field")
}

fn row_key(index: usize) -> String {
    format!("action-{index}")
}

/// Leaves a submenu. False at the first list.
fn back(app: &mut App, tx: &mut Tx, key: &str) -> bool {
    let search = &mut app.get_mut::<Ui>().search;
    let left = search.path.pop().is_some();
    if left {
        (search.edit, search.at) = (TextEdit::default(), 0);
        tx.focus_when_shown(field_key(key), false);
        tx.animated();
    }
    left
}

/// The entries of the submenu at `path`, and as much of the path as there still is.
fn inside(mut entries: Vec<Entry>, path: &[String]) -> (Vec<Entry>, Vec<String>) {
    let mut gone = Vec::new();
    for name in path {
        let is_it = |entry: &Entry| matches!(entry, Entry::Item(item) if item.submenu.is_some() && item.label == *name);
        let Some(at) = entries.iter().position(is_it) else { break };
        let Entry::Item(MenuItem { submenu: Some(menu), .. }) = entries.swap_remove(at) else {
            break;
        };
        entries = menu.entries;
        gone.push(name.clone());
    }
    (entries, gone)
}

/// Everything in its order, or what fits the words with the best first.
fn lines(entries: Vec<Entry>, query: &str) -> Vec<Line> {
    if query.is_empty() {
        let line = |entry| match entry {
            Entry::Item(item) => Some(Line::Row(Box::new(Row { item, under: Vec::new() }))),
            Entry::Label(label) => Some(Line::Heading(label)),
            Entry::Separator | Entry::Custom(_) => None,
        };
        return entries.into_iter().filter_map(line).collect();
    }
    let query = query.to_lowercase();
    let mut found = Vec::new();
    find(entries, &[], &query, &mut found);
    found.sort_by_key(|row| rank(&row.item.label.to_lowercase(), &query));
    found.into_iter().map(|row| Line::Row(Box::new(row))).collect()
}

fn find(entries: Vec<Entry>, under: &[String], query: &str, found: &mut Vec<Row>) {
    for entry in entries {
        let Entry::Item(mut item) = entry else { continue };
        let all = format!("{} {}", under.join(" "), item.label).to_lowercase();
        let inner = item.submenu.take();
        let below = [under, &[item.label.clone()]].concat();
        if let Some(menu) = &inner {
            // Only so that it is drawn, and chosen, as one that opens.
            item.submenu = Some(Menu::default().max_width(menu.max_width));
        }
        if query.split_whitespace().all(|word| all.contains(word)) {
            found.push(Row { item, under: under.to_vec() });
        }
        if let Some(menu) = inner {
            find(menu.entries, &below, query, found);
        }
    }
}

fn rank(label: &str, query: &str) -> u8 {
    if label.starts_with(query) {
        0
    } else if label.split_whitespace().any(|word| word.starts_with(query)) {
        1
    } else {
        2
    }
}

impl Row {
    fn is_choice(&self) -> bool {
        self.item.disabled.is_none()
    }

    fn choose(&self, key: &str, path: &[String]) -> Handler {
        if self.item.submenu.is_some() {
            let path = [path, &self.under, std::slice::from_ref(&self.item.label)].concat();
            let key = key.to_owned();
            return Rc::new(move |app: &mut App, tx: &mut Tx| {
                app.get_mut::<Ui>().search = Search { path: path.clone(), ..Search::default() };
                tx.focus_when_shown(field_key(&key), false);
                tx.animated();
            });
        }
        let (key, keep_open, select) =
            (key.to_owned(), self.item.keep_open, self.item.select.clone());
        Rc::new(move |app: &mut App, tx: &mut Tx| {
            if !keep_open {
                close(app, tx, &key);
            }
            if let Some(select) = &select {
                select(app, tx);
            }
        })
    }
}

fn draw(app: &App, line: Row) -> El {
    let c = &app.colors;
    let Row { item, under } = line;
    let ink = if item.danger { c.error } else { c.text };
    let lead = item.lead.or_else(|| item.brand.map(|mark| brand(app, mark, 16.0)));
    let lead = lead.or_else(|| {
        let ink = if item.danger { c.error } else { c.text_muted };
        item.icon.map(|which| icon(which, 16.0).color(ink))
    });
    let quiet = |words: String| text(words).font(font::SMALL).color(c.text_faint).nowrap();
    let glue = if cfg!(target_os = "macos") { "" } else { "+" };
    let keys = item.shortcut.map(|keys| split_keys(&keys).join(glue));
    let on = item.checked.or(item.radio).unwrap_or(false);
    let help = item.disabled.flatten();
    let row = row()
        .w_full()
        .h(ROW)
        .px(10.0)
        .gap(11.0)
        .items_center()
        .radius(8.0)
        .role("option")
        .label(item.label.clone())
        .child(row().size(16.0, 16.0).center().shrink_by(0.0).children(lead))
        .child(text(item.label).font(font::BODY).color(ink).truncate().shrink())
        .children((!under.is_empty()).then(|| quiet(under.join(" / ")).truncate().shrink()))
        .child(el().grow(1.0))
        .children(item.detail.map(quiet))
        .children(keys.map(quiet))
        .children(on.then(|| icon(Icon::Check, 14.0).color(c.text)))
        .children(item.submenu.map(|_| icon(Icon::ChevronRight, 14.0).color(c.text_faint)));
    match help {
        Some(reason) => row.help(reason),
        None => row,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu() -> Menu {
        Menu::default()
            .label("Tab")
            .item(MenuItem::new("Pin tab"))
            .separator()
            .label("Thread")
            .item(MenuItem::new("Unpin"))
            .item(MenuItem::new("Snooze").submenu(|menu| {
                menu.item(MenuItem::new("Tomorrow")).item(MenuItem::new("Next week"))
            }))
    }

    fn shown(lines: &[Line]) -> Vec<String> {
        let words = |line: &Line| match line {
            Line::Heading(label) => format!("# {label}"),
            Line::Row(row) => [row.under.clone(), vec![row.item.label.clone()]].concat().join("/"),
        };
        lines.iter().map(words).collect()
    }

    #[test]
    fn words_find_what_a_submenu_holds_with_the_best_first() {
        assert_eq!(
            shown(&lines(menu().entries, "")),
            ["# Tab", "Pin tab", "# Thread", "Unpin", "Snooze"]
        );
        assert_eq!(shown(&lines(menu().entries, "pin")), ["Pin tab", "Unpin"]);
        assert_eq!(shown(&lines(menu().entries, "Tomo")), ["Snooze/Tomorrow"]);
        assert_eq!(shown(&lines(menu().entries, "snooze week")), ["Snooze/Next week"]);
        assert!(lines(menu().entries, "nothing").is_empty());
    }

    #[test]
    fn a_submenu_that_went_away_shows_the_list_around_it() {
        let (entries, path) = inside(menu().entries, &["Snooze".into(), "Gone".into()]);
        assert_eq!(shown(&lines(entries, "")), ["Tomorrow", "Next week"]);
        assert_eq!(path, ["Snooze"]);
    }
}

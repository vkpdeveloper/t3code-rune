//! The popup with every model, shared by the composer and the settings pages: what it is about,
//! which part of it shows, and its keys.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

use rune::{El, Key, KeyEvent, Span, TextEdit, Tx, col, el, row};
use rune_kit::Placement;
use serde_json::json;
use t3_core::{App, Route, ThreadRef};
use t3_prefs::server;
use t3_prefs::types::{ModelOption, ModelSelection};
use t3_prefs::{keys, t};
use t3_ui::{FieldSize, Popover, search_input};

use crate::catalog::{Catalog, Keep};
use crate::choice::State;
use crate::options::{self, Ultrathink};
use crate::provider::Entry;
use crate::rows::{self, ModelRow, Row};
use crate::rules::{Lock, Shown};
use crate::{effort, rail};

pub const SEARCH: &str = "model-picker-search";
const HEIGHT: f32 = 346.0;
const LIST_WIDTH: f32 = 440.0;
const MIN_LIST_WIDTH: f32 = 360.0;
/// FloatingPlacement leaves 8 points on either side of the popup.
const MARGINS: f32 = 16.0;
const EFFORT_WIDTH: f32 = 160.0;
/// The search row and the heading of the levels beside it share one rule.
pub const HEAD: f32 = 42.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tab {
    Favorites,
    Provider(String),
}

pub enum Change {
    /// `more` adds the model to those a new prompt starts on.
    Model {
        instance: String,
        model: String,
        more: bool,
        /// Options to change in the same step. The others stay as the model last had them.
        set: Vec<ModelOption>,
        is_effort: bool,
    },
    Options {
        options: Vec<ModelOption>,
        is_effort: bool,
    },
}

pub type OnChange = Rc<dyn Fn(&mut App, &mut Tx, Change)>;

/// The options an account's model starts with when it is picked.
pub type Saved<'a> = &'a dyn Fn(&str, &str) -> Option<Vec<ModelOption>>;

/// The one open picker. Every opening starts it afresh.
#[derive(Default)]
pub struct Picker {
    pub query: TextEdit,
    pub focus_effort: bool,
    /// None until a tab is picked, which means the one that fits the selection.
    pub tab: Option<Tab>,
    /// The row the arrow keys are on.
    pub at: Option<String>,
    /// Headings turned the other way than they start.
    pub turned: HashSet<String>,
    /// What the last frame showed, for shortcuts, which carry no arguments.
    live: RefCell<Option<Rc<Live>>>,
    /// The conversation whose controls were drawn last.
    pub thread: RefCell<Option<ThreadRef>>,
}

impl Picker {
    /// Takes words out of the search.
    fn forget(&mut self, words: &[Range<usize>]) {
        if words.is_empty() {
            return;
        }
        let query = self.query.text.trim();
        let (mut rest, mut from) = (String::new(), 0);
        for word in words {
            rest.push_str(&query[from..word.start]);
            from = word.end;
        }
        rest.push_str(&query[from..]);
        let rest: Vec<&str> = rest.split_whitespace().collect();
        self.query = TextEdit::new(rest.join(" "));
    }
}

struct Live {
    key: String,
    environment: String,
    rows: Rc<[Row]>,
    tabs: Vec<Tab>,
    tab: Tab,
    levels: Vec<effort::Level>,
    change: OnChange,
}

/// The selection a picker is opened for.
#[derive(Clone)]
pub struct Subject<'a> {
    pub key: &'a str,
    pub environment: &'a str,
    pub catalog: &'a Catalog<'a>,
    pub shown: &'a Shown,
    pub lock: Option<&'a Lock>,
    pub several: &'a [ModelSelection],
    pub ultrathink: Ultrathink,
    /// The model runs already, so it is listed even when hidden in settings.
    pub keep_hidden: bool,
    pub saved: Saved<'a>,
    pub change: OnChange,
}

impl<'a> Subject<'a> {
    pub fn entry(&self) -> Option<&'a Entry<'a>> {
        self.catalog.entry(self.shown.instance.as_deref()?)
    }

    pub fn is_active(&self, entry: &Entry) -> bool {
        self.shown.instance.as_deref() == Some(entry.id())
    }

    pub fn allows(&self, entry: &Entry) -> bool {
        self.lock.is_none_or(|lock| lock.allows(entry))
    }

    /// Whether the entry has something to show: models, or a way to set it up.
    pub fn is_reachable(&self, entry: &Entry) -> bool {
        entry.is_ready() || self.needs_setup(entry) || self.has_kept_model(entry)
    }

    pub fn keep(&self) -> Keep {
        Keep { unavailable: true, hidden: self.keep_hidden }
    }

    pub fn needs_setup(&self, entry: &Entry) -> bool {
        use t3_prefs::server::{AuthStatus, ProviderStatus};
        entry.enabled
            && entry.has_setup()
            && entry.it.status != ProviderStatus::Disabled
            && (!entry.is_ready()
                || !entry.it.installed
                || entry.it.auth.status == AuthStatus::Unauthenticated
                || self.catalog.models(entry, None, Keep::default()).is_empty())
    }

    /// The chosen model is missing from the agent's list and still in use.
    fn has_kept_model(&self, entry: &Entry<'a>) -> bool {
        self.is_active(entry)
            && entry.enabled
            && entry.lists_at_runtime()
            && self.models(entry).iter().any(|it| it.is_unavailable)
    }

    pub fn models(&self, entry: &Entry<'a>) -> Vec<crate::catalog::Model<'a>> {
        let selected = self.is_active(entry).then_some(self.shown.model.as_str());
        self.catalog.models(entry, selected, self.keep())
    }

    /// The same picker as if `row` were picked. Changing one of its options picks it.
    fn ahead<'s>(&'s self, row: &ModelRow, shown: &'s Shown) -> Subject<'s> {
        let (change, row) = (self.change.clone(), row.clone());
        let replaces_prefix = row.typed.sets_effort && self.ultrathink == Ultrathink::Prefix;
        let pick = move |app: &mut App, tx: &mut Tx, picked: Change| {
            let Change::Options { options, is_effort } = picked else {
                return change(app, tx, picked);
            };
            let picker = &mut app.get_mut::<State>().picker;
            picker.at = Some(row.key().to_owned());
            // They are taken with the rest, and would overrule this change if they stayed.
            picker.forget(&row.typed.words);
            let (instance, model) = (row.instance.clone(), row.slug.clone());
            let is_effort = is_effort || row.typed.sets_effort;
            change(
                app,
                tx,
                Change::Model { instance, model, more: false, set: options, is_effort },
            );
        };
        Subject {
            shown,
            ultrathink: if replaces_prefix { Ultrathink::None } else { self.ultrathink },
            change: Rc::new(pick),
            ..self.clone()
        }
    }

    fn first_tab(&self) -> Tab {
        let active = self.entry();
        let own = active.map(|entry| Tab::Provider(entry.id().to_owned()));
        let stays = |entry: &Entry<'a>| self.needs_setup(entry) || self.has_kept_model(entry);
        if self.lock.is_some() || active.is_some_and(stays) {
            return own.unwrap_or(Tab::Favorites);
        }
        let pickable = |entry: &Entry<'a>| {
            let is_favorite =
                |it: &crate::catalog::Model| self.catalog.is_favorite(entry.id(), it.slug());
            entry.enabled && entry.is_ready() && self.models(entry).iter().any(is_favorite)
        };
        if self.catalog.entries.iter().any(pickable) {
            return Tab::Favorites;
        }
        own.unwrap_or(Tab::Favorites)
    }

    /// Enabled accounts, the ones this conversation can use first.
    pub fn rail(&self) -> Vec<&'a Entry<'a>> {
        let enabled = self.catalog.entries.iter().filter(|entry| entry.enabled);
        let (mut fits, others): (Vec<_>, Vec<_>) = enabled.partition(|entry| self.allows(entry));
        fits.extend(others);
        fits
    }
}

/// Draws the popup over `anchor` while it is open. `extra` goes at the end of its footer.
pub fn popup(app: &App, subject: &Subject, anchor: &str, extra: impl FnOnce() -> Option<El>) {
    let label = t(app, "Choose model", &[]);
    Popover::new(subject.key)
        .label(label)
        .placement(Placement::TopStart)
        .padding(0.0)
        .build_beside(app, anchor, || content(app, subject, extra()));
}

fn content(app: &App, subject: &Subject, extra: Option<El>) -> El {
    let c = &app.colors;
    let picker = &app.get::<State>().picker;
    // Keep the same geometry for every query, including empty results.
    let available = (rune::memo::window_width().unwrap_or(f32::INFINITY) - MARGINS).max(0.0);
    let stacked = available < MIN_LIST_WIDTH + EFFORT_WIDTH;
    let width = available.min(if stacked { LIST_WIDTH } else { LIST_WIDTH + EFFORT_WIDTH });
    let list_width = if stacked { width } else { width - EFFORT_WIDTH };
    let query = picker.query.text.trim();
    let tab = picker.tab.clone().unwrap_or_else(|| subject.first_tab());
    let rows: Rc<[Row]> = rows::build(app, subject, &tab, query, &picker.turned).into();
    let entries = subject.rail();
    let tabs = entries
        .iter()
        .filter(|entry| subject.allows(entry) && subject.is_reachable(entry))
        .map(|entry| Tab::Provider(entry.id().to_owned()));
    let at = highlighted(picker, &rows);
    let marked = at.filter(|_| !query.is_empty()).and_then(|at| match &rows[at] {
        Row::Model(model) => Some(model),
        Row::Heading(_) => None,
    });
    // While searching, everything beside the list is about the row Enter would take.
    let ahead = marked.and_then(|row| Some((row, preview(subject, row)?)));
    let ahead = ahead.as_ref().map(|(row, shown)| subject.ahead(row, shown));
    let chosen = ahead.as_ref().unwrap_or(subject);
    let live = Live {
        key: subject.key.to_owned(),
        environment: subject.environment.to_owned(),
        rows: rows.clone(),
        tabs: [Tab::Favorites].into_iter().chain(tabs).collect(),
        tab: tab.clone(),
        levels: effort::levels(app, chosen, stacked),
        change: subject.change.clone(),
    };
    picker.live.replace(Some(Rc::new(live)));

    // The words that set something take the color of what they light up.
    let before = picker.query.text.len() - picker.query.text.trim_start().len();
    let words = marked.map_or(&[][..], |row| &row.typed.words);
    let words = words
        .iter()
        .map(|it| Span::new(before + it.start, before + it.end).color(c.link))
        .collect::<Vec<_>>();
    let at = at.map(|at| rows[at].key().to_owned());
    let search = search_input(&picker.query, t(app, "Search models...", &[]), FieldSize::Md)
        .plain()
        .spans(words)
        .autofocus()
        .active_descendant(at.clone())
        .on_edit(|app: &mut App| &mut app.get_mut::<State>().picker.query)
        .on_change(|app: &mut App, tx: &mut Tx| {
            app.get_mut::<State>().picker.at = None;
            tx.scroll_to(rows::SEARCH_LIST, 0.0, 0.0);
        })
        .on_action(|app: &mut App, tx| {
            let picker = &mut app.get_mut::<State>().picker;
            picker.query.clear();
            picker.at = None;
            tx.focus(SEARCH, false);
        })
        .on_key_preview(search_key)
        .build(&app.kit)
        .key(SEARCH);
    let list = col()
        .grow(1.0)
        .w(0.0)
        .h_full()
        .child(
            row()
                .w_full()
                .h(HEAD)
                .px(4.0)
                .items_center()
                .border_sides([0.0, 0.0, 1.0, 0.0], c.hairline)
                .child(search),
        )
        .child(rows::list(app, subject, &tab, query, rows.clone(), at, list_width < LIST_WIDTH));
    let rail =
        (!entries.is_empty()).then(|| rail::view(app, subject, query.is_empty().then_some(&tab)));
    let models = row().children(rail).child(list);
    let mut levels = effort::column(app, chosen, stacked);
    if picker.focus_effort {
        levels = levels.on_mount(|app: &mut App, tx| {
            app.get_mut::<State>().picker.focus_effort = false;
            focus_levels(app, tx);
        });
    }
    // Its room stays while searching, or the list would jump from row to row.
    let room = || el().w_full().h(effort::FOOTER).border_sides([1.0, 0.0, 0.0, 0.0], c.hairline);
    let footer = effort::footer(app, chosen, extra).or_else(|| (!query.is_empty()).then(room));
    // In a low window the lists give way and the footer stays.
    let lists = if stacked {
        col()
            .child(models.grow(1.0).h(0.0).w_full())
            .child(levels.max_h(112.0).border_sides([1.0, 0.0, 0.0, 0.0], c.hairline))
    } else {
        row()
            .child(models.w(list_width).h_full())
            .child(levels.w(EFFORT_WIDTH).h_full().border_sides([0.0, 0.0, 0.0, 1.0], c.hairline))
    };
    let lists = lists.w_full().h(HEIGHT).min_h(0.0).shrink();
    col()
        .w(width)
        .min_h(0.0)
        .shrink()
        .clip_rounded(12.0)
        .child(lists)
        .children(footer.map(|footer| footer.shrink_by(0.0)))
}

/// What a row would run with, unless that is what runs already.
fn preview(subject: &Subject, row: &ModelRow) -> Option<Shown> {
    let entry = subject.catalog.entry(&row.instance)?;
    if subject.is_active(entry) && subject.shown.model == row.slug && row.typed.set.is_empty() {
        return None;
    }
    let saved = (subject.saved)(&row.instance, &row.slug).unwrap_or_default();
    let options = match subject.catalog.model(entry, &row.slug) {
        Some(model) => options::with(model.it.capabilities.as_ref(), &saved, &row.typed.set),
        None => saved,
    };
    let (instance, model) = (Some(row.instance.clone()), row.slug.clone());
    Some(Shown { instance, missing: None, model, options })
}

/// The row Enter would pick.
fn highlighted(picker: &Picker, rows: &[Row]) -> Option<usize> {
    let kept = picker.at.as_ref().and_then(|key| rows.iter().position(|it| it.key() == key));
    let selected = || {
        let is_selected = |it: &Row| matches!(it, Row::Model(model) if model.is_selected);
        rows.iter().position(is_selected).filter(|_| picker.query.text.trim().is_empty())
    };
    kept.or_else(selected).or_else(|| rows.iter().position(Row::can_press))
}

/// The key of the picker that is open.
pub fn open_key(app: &App) -> Option<String> {
    live(app).map(|live| live.key.clone())
}

fn live(app: &App) -> Option<Rc<Live>> {
    let live = app.get::<State>().picker.live.borrow().clone()?;
    t3_ui::is_open(app, &live.key).then_some(live)
}

pub fn is_open(app: &App) -> bool {
    live(app).is_some()
}

/// Opens the picker under `key` with an empty search, or closes it.
pub fn toggle(app: &mut App, tx: &mut Tx, key: &str, environment: &str) {
    if t3_ui::is_open(app, key) {
        t3_ui::close(app, tx, key);
        return;
    }
    let picker = &mut app.get_mut::<State>().picker;
    picker.query = TextEdit::default();
    picker.focus_effort = false;
    picker.tab = None;
    picker.at = None;
    picker.turned.clear();
    t3_ui::open(app, tx, key);
    if server::capability(app, environment, "modelCatalogRefresh") {
        // Fresh lists arrive with the provider updates. A failure leaves the ones there are.
        let input = json!({ "modelCatalogOnly": true });
        app.call(environment, "server.refreshProviders", input, |_, _, _| {});
    }
}

pub fn show_tab(app: &mut App, tx: &mut Tx, tab: Tab) {
    let picker = &mut app.get_mut::<State>().picker;
    picker.query = TextEdit::default();
    picker.tab = Some(tab);
    picker.at = None;
    tx.focus(SEARCH, false);
    tx.animated();
}

/// What pressing a row does: picks its model with the settings typed beside its name, or folds its
/// heading. `more` adds the model to the ones already picked.
pub fn press(app: &mut App, tx: &mut Tx, key: &str, more: bool) {
    let Some(live) = live(app) else { return };
    let Some(row) = live.rows.iter().find(|row| row.key() == key && row.can_press()) else {
        return;
    };
    app.get_mut::<State>().picker.at = Some(key.to_owned());
    match row {
        Row::Model(model) => {
            let typed = &model.typed;
            let change = Change::Model {
                instance: model.instance.clone(),
                model: model.slug.clone(),
                more,
                set: typed.set.clone(),
                is_effort: typed.sets_effort,
            };
            (live.change)(app, tx, change);
            tx.animated();
            if more {
                return;
            }
            if typed.words.is_empty() {
                // Levels come after a model, so the arrows go straight to them.
                focus_levels(app, tx);
            } else {
                t3_ui::close(app, tx, &live.key);
            }
        }
        Row::Heading(_) => {
            let turned = &mut app.get_mut::<State>().picker.turned;
            if !turned.remove(key) {
                turned.insert(key.to_owned());
            }
            tx.animated();
        }
    }
}

pub fn toggle_favorite(app: &mut App, tx: &mut Tx, instance: &str, model: &str, on: bool) {
    let Some(live) = live(app) else { return };
    let model = t3_prefs::types::FavoriteModel { provider: instance.into(), model: model.into() };
    server::set_favorite_model(app, tx, &live.environment, &model, on);
    tx.animated();
}

fn focus_levels(app: &App, tx: &mut Tx) {
    if let Some(level) = live(app).and_then(|live| effort::first(&live.levels).cloned()) {
        tx.focus(level.key, true);
    }
}

fn search_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(live) = live(app) else { return false };
    if event.mods.cmd || event.mods.alt {
        return false;
    }
    let picker = &app.get::<State>().picker;
    let at = highlighted(picker, &live.rows);
    let at_end = picker.query.focus == picker.query.text.len();
    let is_empty = picker.query.text.is_empty();
    match event.key {
        Key::Down | Key::Up => {
            let is_down = event.key == Key::Down;
            let can = |at: &usize| live.rows[*at].can_press();
            let next = match at {
                Some(at) if is_down => (at + 1..live.rows.len()).find(can),
                Some(at) => (0..at).rev().find(can),
                None => None,
            };
            if let Some(next) = next {
                let key = live.rows[next].key().to_owned();
                tx.scroll_into_view(key.clone());
                app.get_mut::<State>().picker.at = Some(key);
            }
            true
        }
        Key::Enter => {
            if let Some(at) = at {
                press(app, tx, live.rows[at].key(), event.mods.shift);
            }
            true
        }
        Key::Right if at_end && !event.mods.shift && !live.levels.is_empty() => {
            focus_levels(app, tx);
            true
        }
        Key::Left if is_empty => {
            tx.focus(rail::key(&live.tab), true);
            true
        }
        _ => false,
    }
}

/// Up and Down move between levels, a letter jumps to one, Left goes back to the search.
pub fn level_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(live) = live(app) else { return false };
    if event.mods.cmd || event.mods.alt {
        return false;
    }
    let levels = &live.levels;
    let Some(at) = levels.iter().position(|level| tx.focused() == Some(&level.key)) else {
        return false;
    };
    let next = match &event.key {
        Key::Down => levels.get(at + 1),
        Key::Up => at.checked_sub(1).map(|at| &levels[at]),
        Key::Left => {
            tx.focus(SEARCH, false);
            return true;
        }
        Key::Text(typed) if !typed.trim().is_empty() => {
            let starts =
                |it: &&effort::Level| it.label.to_lowercase().starts_with(&typed.to_lowercase());
            let found = levels[at + 1..].iter().chain(&levels[..=at]).find(starts);
            if found.is_none() {
                return false;
            }
            found
        }
        _ => return false,
    };
    if let Some(next) = next {
        tx.focus(next.key.clone(), true);
        tx.scroll_into_view(next.key.clone());
    }
    true
}

fn step(app: &mut App, tx: &mut Tx, forward: bool) {
    let Some(live) = live(app) else { return };
    let count = live.tabs.len();
    let next = match live.tabs.iter().position(|tab| *tab == live.tab) {
        Some(at) if forward => (at + 1) % count,
        Some(at) => (at + count - 1) % count,
        None if forward => 0,
        None => count - 1,
    };
    show_tab(app, tx, live.tabs[next].clone());
}

fn jump<const N: usize>(app: &mut App, tx: &mut Tx) {
    let Some(live) = live(app) else { return };
    let mut models = live.rows.iter().filter(|row| matches!(row, Row::Model(_)) && row.can_press());
    if let Some(row) = models.nth(N - 1) {
        press(app, tx, row.key(), false);
    }
}

/// The conversation on screen. A draft is not a route of its own, so the last one drawn counts.
fn thread_on_screen(app: &App, tx: &Tx) -> Option<ThreadRef> {
    if let Some(thread) = t3_core::ChatPane::focused(tx).thread(app) {
        let known = app.get::<t3_store::Store>().thread(thread);
        return (!known.is_some_and(|it| it.is_provider_subagent())).then(|| thread.clone());
    }
    if app.route == Route::Home { app.get::<State>().picker.thread.borrow().clone() } else { None }
}

fn step_effort(app: &mut App, tx: &mut Tx, up: bool) {
    if tx.key_repeat() {
        return;
    }
    let Some(thread) = thread_on_screen(app, tx) else { return };
    let now = crate::choice::Situation::of(app, &thread);
    let Some(instance) = now.shown.instance.as_deref() else { return };
    let Some(controls) =
        crate::choice::shown_controls(&now.catalog, instance, &now.shown.model, &now.shown.options)
    else {
        return;
    };
    if let Some(options) = crate::options::step_effort(&controls, now.ultrathink, up) {
        let strips_prefix = now.ultrathink.applies(&controls);
        crate::choice::pick_options(app, tx, &thread, options, strips_prefix);
    }
}

pub fn register(app: &mut App) {
    app.command("composer.increaseEffort", |app, tx| step_effort(app, tx, true));
    app.command("composer.decreaseEffort", |app, tx| step_effort(app, tx, false));
    keys::when(app, "modelPickerOpen", |app, _| is_open(app));
    app.command("modelPicker.toggle", |app, tx| {
        if let Some(thread) = thread_on_screen(app, tx) {
            crate::control::toggle(app, tx, &thread);
        }
    });
    app.command("composer.effort", |app, tx| {
        if is_open(app) {
            focus_levels(app, tx);
        } else if let Some(thread) = thread_on_screen(app, tx) {
            crate::control::open_levels(app, tx, &thread);
        }
    });
    app.command("composer.mode", |app, tx| {
        if let Some(thread) = thread_on_screen(app, tx) {
            crate::control::open_permissions(app, tx, &thread);
        }
    });
    app.command("modelPicker.previousProvider", |app, tx| step(app, tx, false));
    app.command("modelPicker.nextProvider", |app, tx| step(app, tx, true));
    app.command("modelPicker.jump.1", jump::<1>);
    app.command("modelPicker.jump.2", jump::<2>);
    app.command("modelPicker.jump.3", jump::<3>);
    app.command("modelPicker.jump.4", jump::<4>);
    app.command("modelPicker.jump.5", jump::<5>);
    app.command("modelPicker.jump.6", jump::<6>);
    app.command("modelPicker.jump.7", jump::<7>);
    app.command("modelPicker.jump.8", jump::<8>);
    app.command("modelPicker.jump.9", jump::<9>);
    for command in ["modelPicker.previousProvider", "modelPicker.nextProvider"] {
        keys::only_when(app, command, |app, _| is_open(app));
    }
}

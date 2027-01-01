//! The list of models: which rows a tab or a search has, and how each is drawn.

use std::collections::HashSet;
use std::rc::Rc;

use rune::{El, GrowthSpec, ScrollSpec, Tx, col, el, row, text};
use rune_kit::ProgressCircle;
use t3_core::{App, Route, intent};
use t3_prefs::{client, now_ms, t, t_in};
use t3_ui::{Button, Empty, Icon, Tone, font, icon, outline_badge};

use crate::catalog::Model;
use crate::choice::status_message;
use crate::limits::{self, Limit};
use crate::mark::{Mark, filled_star};
use crate::picker::{self, Subject, Tab};
use crate::provider::{Entry, kind_label};
use crate::search::Fields;
use crate::typed::{self, Candidate, Typed};

pub const SEARCH_LIST: &str = "model-list-search";

/// 32 for the row and 2 between two of them.
const PITCH: f32 = 34.0;
const HEADING_PITCH: f32 = 48.0;
const LIMIT_SIZE: f32 = 24.0;

#[allow(clippy::large_enum_variant, reason = "nearly every row is a model")]
pub enum Row {
    Model(ModelRow),
    Heading(Heading),
}

#[derive(Clone)]
pub struct ModelRow {
    key: String,
    pub instance: String,
    pub slug: String,
    name: String,
    provider: String,
    mark: Mark,
    service: Option<String>,
    notice: Option<String>,
    is_legacy: bool,
    is_new: bool,
    is_unavailable: bool,
    is_favorite: bool,
    pub is_selected: bool,
    /// The star waits for the pointer even when on, as in a list of only favourites.
    star_on_hover: bool,
    limit: Option<Limit>,
    /// What the search says beside the model's name.
    pub typed: Typed,
}

/// Folds the rows of one service, or the older models.
pub struct Heading {
    key: String,
    title: String,
    detail: Option<String>,
    is_open: bool,
    /// Nothing behind it can run now.
    is_unavailable: bool,
}

impl ModelRow {
    pub fn key(&self) -> &str {
        &self.key
    }
}

impl Row {
    pub fn key(&self) -> &str {
        match self {
            Row::Model(it) => it.key(),
            Row::Heading(it) => &it.key,
        }
    }

    pub fn can_press(&self) -> bool {
        match self {
            Row::Model(_) => true,
            Row::Heading(it) => !it.is_unavailable,
        }
    }
}

pub fn build(
    app: &App,
    subject: &Subject,
    tab: &Tab,
    query: &str,
    turned: &HashSet<String>,
) -> Vec<Row> {
    if !query.is_empty() {
        return search(app, subject, query).into_iter().map(Row::Model).collect();
    }
    match tab {
        Tab::Favorites => {
            let all = entries(subject).flat_map(|entry| models(subject, entry));
            let favorites = all.filter(|it| it.is_favorite);
            favorites.map(|it| Row::Model(ModelRow { star_on_hover: true, ..it })).collect()
        }
        Tab::Provider(id) => match entries(subject).find(|it| it.id() == id) {
            Some(entry) => of_provider(app, subject, entry, turned),
            None => Vec::new(),
        },
    }
}

fn entries<'a>(subject: &Subject<'a>) -> impl Iterator<Item = &'a Entry<'a>> {
    let subject = subject.clone();
    subject.catalog.entries.iter().filter(move |entry| subject.allows(entry))
}

/// The models of one account that can be picked.
fn models<'a>(subject: &Subject<'a>, entry: &'a Entry<'a>) -> Vec<ModelRow> {
    listed(subject, entry).into_iter().map(|(_, row)| row).collect()
}

fn listed<'a>(subject: &Subject<'a>, entry: &'a Entry<'a>) -> Vec<(Model<'a>, ModelRow)> {
    let is_listed = |it: &Model| {
        let is_alias = entry.driver() == "antigravity" && it.slug() == "antigravity-default";
        !is_alias && (entry.is_ready() || entry.enabled && it.is_unavailable)
    };
    let mark = Mark::of(&subject.catalog.entries, entry);
    let (windows, now) = (limits::windows(entry.it), now_ms());
    let is_selected = |slug: &str| {
        let is_it = |instance: &str, model: &str| instance == entry.id() && model == slug;
        match subject.several {
            [] => subject.is_active(entry) && subject.shown.model == slug,
            several => several.iter().any(|it| is_it(&it.instance_id, &it.model)),
        }
    };
    subject
        .models(entry)
        .into_iter()
        .filter(is_listed)
        .map(|model| {
            let row = ModelRow {
                key: format!("model:{}:{}", entry.id(), model.slug()),
                instance: entry.id().to_owned(),
                slug: model.slug().to_owned(),
                name: model.short_name(entry.driver()),
                provider: entry.name.clone(),
                mark: mark.clone(),
                service: model.it.sub_provider.clone(),
                notice: model.it.rest.get("notice").and_then(|v| v.as_str()).map(str::to_owned),
                is_legacy: model.it.is_legacy,
                is_new: model.is_new(),
                is_unavailable: model.is_unavailable,
                is_favorite: subject.catalog.is_favorite(entry.id(), model.slug()),
                is_selected: is_selected(model.slug()),
                star_on_hover: false,
                limit: limits::first(entry.it, &windows, model.slug(), now),
                typed: Typed::default(),
            };
            (model, row)
        })
        .collect()
}

fn of_provider<'a>(
    app: &App,
    subject: &Subject<'a>,
    entry: &'a Entry<'a>,
    turned: &HashSet<String>,
) -> Vec<Row> {
    let mut all = models(subject, entry);
    all.sort_by_key(|it| !it.is_favorite);
    let is_open = |key: &str, starts_open: bool| starts_open != turned.contains(key);
    let services = entry.services();
    if !services.is_empty() {
        let is_known = |it: &ModelRow| {
            it.service.as_ref().is_some_and(|own| services.iter().any(|known| known.name == own))
        };
        let (mut grouped, loose): (Vec<_>, Vec<_>) = all.into_iter().partition(is_known);
        let mut rows: Vec<Row> = loose.into_iter().map(Row::Model).collect();
        for service in services {
            let of_service = |it: &mut ModelRow| it.service.as_deref() == Some(service.name);
            let own: Vec<_> = grouped.extract_if(.., of_service).collect();
            let key = format!("service:{}:{}", entry.id(), service.name);
            let is_open =
                service.unavailable.is_none() && is_open(&key, own.iter().any(|it| it.is_selected));
            let count = own.len();
            let counted = || {
                let text = if count == 1 { "{count} model" } else { "{count} models" };
                t(app, text, &[("count", count.into())])
            };
            rows.push(Row::Heading(Heading {
                key,
                title: service.name.to_owned(),
                detail: Some(service.unavailable.map_or_else(counted, str::to_owned)),
                is_open,
                is_unavailable: service.unavailable.is_some(),
            }));
            // The heading names the service already.
            let own = own.into_iter().filter(|_| is_open);
            rows.extend(own.map(|it| Row::Model(ModelRow { service: None, ..it })));
        }
        return rows;
    }
    let (older, current): (Vec<_>, Vec<_>) =
        all.into_iter().partition(|it| it.is_legacy && !it.is_favorite);
    let mut rows: Vec<Row> = current.into_iter().map(Row::Model).collect();
    if !older.is_empty() {
        let key = format!("legacy:{}", entry.id());
        let is_open = is_open(&key, older.iter().any(|it| it.is_selected));
        if is_open {
            rows.extend(older.into_iter().map(Row::Model));
        }
        let title = t(app, if is_open { "Show less" } else { "Show more" }, &[]);
        rows.push(Row::Heading(Heading {
            key,
            title,
            detail: None,
            is_open,
            is_unavailable: false,
        }));
    }
    rows
}

fn search(app: &App, subject: &Subject, query: &str) -> Vec<ModelRow> {
    let all: Vec<(&Entry, Model, ModelRow)> = entries(subject)
        .flat_map(|entry| listed(subject, entry).into_iter().map(move |(it, row)| (entry, it, row)))
        .collect();
    // By account: what the others of the same agent are called.
    let siblings: Vec<(&str, Vec<&str>)> = entries(subject)
        .map(|entry| {
            let others = entries(subject)
                .filter(|it| it.enabled && it.driver() == entry.driver() && it.id() != entry.id());
            (entry.id(), others.map(|it| it.name.as_str()).collect())
        })
        .collect();
    let candidates: Vec<Candidate> = all
        .iter()
        .map(|(entry, model, row)| Candidate {
            fields: Fields {
                name: &model.it.name,
                short_name: &row.name,
                service: row.service.as_deref().unwrap_or_default(),
                driver: entry.driver(),
                provider: &entry.name,
                slug: &row.slug,
                is_favorite: row.is_favorite,
            },
            options: model.it.capabilities.as_ref().map_or(&[], |it| &it.option_descriptors),
            siblings: siblings.iter().find(|it| it.0 == entry.id()).map_or(&[], |it| &it.1),
            is_current: subject.is_active(entry) && subject.shown.model == row.slug,
            is_account_in_use: subject.is_active(entry),
        })
        .collect();
    let speeds = ["Fast", "Standard"].map(|it| t_in(app, "response speed", it, &[]));
    let found = typed::find(query, [&speeds[0], &speeds[1]], &candidates);
    found.into_iter().map(|(at, typed)| ModelRow { typed, ..all[at].2.clone() }).collect()
}

/// The rows, or what to do when there are none.
pub fn list(
    app: &App,
    subject: &Subject,
    tab: &Tab,
    query: &str,
    rows: Rc<[Row]>,
    at: Option<String>,
    compact: bool,
) -> El {
    let setups = if query.is_empty() { setups(subject, tab, rows.is_empty()) } else { Vec::new() };
    let notices = setups.iter().map(|entry| setup(app, entry, setups.len() > 1));
    if rows.is_empty() {
        if setups.is_empty() {
            let is_favorites = *tab == Tab::Favorites && query.is_empty();
            let title = if is_favorites { "No favorites yet" } else { "No models found" };
            return Empty::new(t(app, title, &[])).compact().build(app);
        }
        return col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .gap(20.0)
            .padding(20.0)
            .children(notices);
    }
    let show_provider = !query.is_empty() || *tab == Tab::Favorites;
    let keys = rows.clone();
    let tall = rows.iter().filter(|it| matches!(it, Row::Heading(h) if h.detail.is_some())).count();
    let estimate =
        if (compact && show_provider) || tall * 2 > rows.len() { HEADING_PITCH } else { PITCH };
    let count = rows.len();
    // Rows without a limit keep its room, so the stars stay in one column.
    let has_limits = rows.iter().any(|it| matches!(it, Row::Model(m) if m.limit.is_some()));
    let body = col().key("model-rows").w_full().growth(GrowthSpec::default()).virtual_rows(
        count,
        estimate,
        move |_: &App, at| keys[at].key().to_owned().into(),
        move |app: &App, index| {
            let is_at = at.as_deref() == Some(rows[index].key());
            match &rows[index] {
                Row::Model(it) => model_row(app, it, is_at, show_provider, compact, has_limits),
                Row::Heading(it) => heading(app, it, is_at),
            }
        },
    );
    // A tab of its own scroller, so going back finds it where it was left.
    let key = match tab {
        _ if !query.is_empty() => SEARCH_LIST.to_owned(),
        Tab::Favorites => "model-list-favorites".to_owned(),
        Tab::Provider(id) => format!("model-list-{id}"),
    };
    let scroller = col()
        .key(key)
        .role("listbox")
        .label(t(app, "Models", &[]))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(6.0)
        .py(6.0)
        .scroll(ScrollSpec::default())
        .child(body);
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(scroller)
        .children(notices.map(|it| el().w_full().padding(12.0).child(it)))
}

/// Marks the row the arrow keys are on.
fn fill(app: &App, base: El, is_at: bool) -> El {
    let c = &app.colors;
    if is_at { base.fill(c.accent_soft()) } else { base.hover_fill(c.hover()) }
}

fn model_row(
    app: &App,
    it: &ModelRow,
    is_at: bool,
    show_provider: bool,
    compact: bool,
    has_limits: bool,
) -> El {
    let c = &app.colors;
    let name = text(it.name.clone())
        .font(font::BODY)
        .color(c.text)
        .shrink()
        .help_when_truncated(it.name.clone());
    let name = if compact {
        name.wrap_anywhere().max_lines(2).elide_middle()
    } else {
        name.truncate_middle()
    };
    let new = it.is_new.then(|| {
        text(t_in(app, "badge on a newly added model", "New", &[]))
            .font(font::SMALL_MEDIUM)
            .color(c.link)
    });
    let provider = it.service.as_ref().or(show_provider.then_some(&it.provider));
    let source = provider.map(|name| {
        text(name.clone())
            .font(font::SMALL)
            .color(c.text_muted)
            .truncate_middle()
            .help_when_truncated(name.clone())
    });
    let name = row()
        .grow(1.0)
        .w(0.0)
        .gap(8.0)
        .items_center()
        .child(name)
        .children(it.is_selected.then(|| icon(Icon::Check, 14.0).color(c.link)))
        .children(new)
        .children(it.is_unavailable.then(|| {
            outline_badge(
                app,
                t_in(app, "badge on a model that cannot be selected", "Unavailable", &[]),
            )
        }));
    let label = if compact && source.is_some() {
        col().w_full().gap(2.0).child(name.w_full()).children(source)
    } else {
        row().w_full().gap(8.0).items_center().child(name).children(source.map(|s| s.max_w(96.0)))
    };
    let note = it
        .notice
        .as_ref()
        .map(|notice| text(notice.clone()).font(font::SMALL).color(c.text_muted).wrap_anywhere());
    let label = col().grow(1.0).w(0.0).py(5.0).gap(3.0).child(label).children(note);
    let key = it.key.clone();
    let mut description = format!("{}, {}", it.name, it.provider);
    if let Some(service) = &it.service {
        description.push_str(", ");
        description.push_str(service);
    }
    let limit = has_limits.then(|| {
        let slot = el().size(LIMIT_SIZE, LIMIT_SIZE);
        slot.children(it.limit.as_ref().map(|limit| {
            let (ring, words) = limit_ring(app, limit);
            description.push_str(", ");
            description.push_str(&words);
            ring
        }))
    });
    let line = row()
        .w_full()
        .min_h(32.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(8.0)
        .hover_group()
        .role("option")
        .label(description)
        .a11y_selected(it.is_selected)
        .child(it.mark.view(app, 16.0))
        .child(label)
        .child(star(app, it, is_at))
        .children(limit)
        .on_press(move |app: &mut App, tx: &mut Tx| {
            let more = tx.mods().shift;
            picker::press(app, tx, &key, more)
        });
    el().w_full().pb(2.0).child(fill(app, line, is_at))
}

/// The ring and what it says in words.
fn limit_ring(app: &App, limit: &Limit) -> (El, String) {
    let c = &app.colors;
    let left = limit.left;
    let (shown, figure) = if client::settings(app).usage_limits_show_used {
        let used = 100 - left;
        (used, t(app, "{used}% used", &[("used", used.into())]))
    } else {
        (left, t(app, "{remaining}% left", &[("remaining", left.into())]))
    };
    let words = format!("{}: {figure}", limit.label);
    let ink = match left {
        ..=10 => Tone::Error.color(app),
        11..=20 => Tone::Warning.color(app),
        _ => c.text_prose,
    };
    let ring = ProgressCircle::new(shown as f32 / 100.0)
        .label(words.clone())
        .size(LIMIT_SIZE)
        .thickness(2.0)
        .color(ink)
        .track_color(c.text.alpha(0.14))
        .build(&app.kit);
    let number = text(shown.to_string()).font(font::MICRO.features("'tnum' 1")).color(ink);
    let ring = row()
        .size(LIMIT_SIZE, LIMIT_SIZE)
        .center()
        .items_center()
        .help(words.clone())
        .child(ring.absolute(0.0, 0.0))
        .child(number);
    (ring, words)
}

fn star(app: &App, it: &ModelRow, is_at: bool) -> El {
    let c = &app.colors;
    let is_on = it.is_favorite;
    let label = t(app, if is_on { "Remove from favorites" } else { "Add to favorites" }, &[]);
    let glyph = if is_on { filled_star(13.0) } else { icon(Icon::Star, 13.0) };
    let ink = if is_on { c.attention } else { c.text_muted };
    let (instance, slug) = (it.instance.clone(), it.slug.clone());
    let key = format!("favorite:{}", it.key);
    let button = row()
        .key(key.clone())
        .size(22.0, 22.0)
        .center()
        .radius(6.0)
        .hover_fill(c.hover())
        .help(label.clone())
        .label(label)
        .child(glyph.color(ink))
        .on_press(move |app: &mut App, tx: &mut Tx| {
            picker::toggle_favorite(app, tx, &instance, &slug, !is_on);
        });
    if is_at || is_on && !it.star_on_hover {
        return button;
    }
    button.group_opacity(0.0, 1.0).group_focus_within(key)
}

fn heading(app: &App, it: &Heading, is_at: bool) -> El {
    let c = &app.colors;
    let key = it.key.clone();
    let title = row()
        .gap(8.0)
        .items_center()
        .child(text(it.title.clone()).font(font::BODY).color(c.text).truncate().shrink())
        .children(it.is_unavailable.then(|| {
            outline_badge(app, t_in(app, "backend cannot be used right now", "Unavailable", &[]))
        }));
    let detail = it.detail.as_ref().map(|detail| {
        text(detail.clone())
            .font(font::SMALL)
            .color(c.text_muted)
            .truncate()
            .help_when_truncated(detail.clone())
    });
    let is_service = it.detail.is_some();
    let words = col().grow(1.0).w(0.0).child(title).children(detail);
    let line = row()
        .w_full()
        .h(if is_service { HEADING_PITCH - 2.0 } else { 32.0 })
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(8.0)
        .child(words);
    let line = if it.is_unavailable {
        line.aria_disabled(true).opacity(0.64)
    } else {
        fill(app, line, is_at)
            .child(t3_ui::disclosure_chevron(app, it.is_open, 14.0))
            .expanded(it.is_open)
            .on_press(move |app: &mut App, tx: &mut Tx| {
                let more = tx.mods().shift;
                picker::press(app, tx, &key, more)
            })
    };
    el().w_full().h(if is_service { HEADING_PITCH } else { PITCH }).child(line)
}

/// The accounts to set up before this tab has all its models.
fn setups<'a>(subject: &Subject<'a>, tab: &Tab, is_empty: bool) -> Vec<&'a Entry<'a>> {
    let is_shown = |entry: &&Entry| match tab {
        Tab::Favorites => is_empty,
        Tab::Provider(id) => entry.id() == id,
    };
    let subject = subject.clone();
    entries(&subject).filter(is_shown).filter(|entry| subject.needs_setup(entry)).collect()
}

fn setup(app: &App, entry: &Entry, is_one_of_many: bool) -> El {
    let c = &app.colors;
    let message = status_message(app, entry.it, &entry.name);
    let label = if is_one_of_many {
        t3_prefs::t!(app, "Set up {provider}", provider = entry.name.as_str())
    } else {
        t(app, "Open provider setup", &[])
    };
    let button = Button::new(label)
        .key(format!("setup:{}", entry.id()))
        .size(t3_ui::ButtonSize::Sm)
        .on_press(open_provider_settings);
    let message = text(message).font(font::ROW).color(c.text_muted).wrap();
    let words = if is_one_of_many {
        let name = if entry.is_default() { kind_label(entry.driver()) } else { entry.name.clone() };
        col().gap(2.0).child(text(name).font(font::ROW_MEDIUM).color(c.text)).child(message)
    } else {
        col().child(message.align(rune::Align::Center))
    };
    col().max_w(280.0).gap(10.0).items_center().child(words).child(button.build(app))
}

pub fn open_provider_settings(app: &mut App, tx: &mut Tx) {
    if let Some(key) = picker::open_key(app) {
        t3_ui::close(app, tx, &key);
    }
    app.emit(tx, intent::Navigate(Route::Settings("providers")));
}

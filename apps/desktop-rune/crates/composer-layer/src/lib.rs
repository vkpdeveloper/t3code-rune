//! The layer on the message box: everything about the open thread that waits for the person, stops
//! their next message or changes what it does. The conversation keeps only what was said and done.
//!
//! A feature gives its rows with [`provide`]. This sorts them, opens one, folds the rest into a line
//! and lets number keys press the open row's buttons while the message box is empty. Return never
//! presses anything here: a row can arrive while someone types.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rune::{Cx, El, ScrollSpec, Tx, col, row, text};
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, Tone, font, icon};

/// What stands on top, and what opens first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Order {
    /// It waits for the person.
    Asks,
    /// The next message cannot work, or does something else than usual.
    Stops,
    /// It goes on by itself and can be stopped.
    Runs,
    /// Good to know.
    Notes,
    /// Put aside by the person. Always last.
    Aside,
}

type Press = Rc<dyn Fn(&mut App, &mut Tx)>;

#[derive(Clone)]
pub struct Action {
    label: String,
    press: Press,
    main: bool,
    disabled: Option<String>,
    number: bool,
    when_open: bool,
}

impl Action {
    pub fn new(label: impl Into<String>, press: impl Fn(&mut App, &mut Tx) + 'static) -> Self {
        Self {
            label: label.into(),
            press: Rc::new(press),
            main: false,
            disabled: None,
            number: true,
            when_open: false,
        }
    }

    /// The best one: filled, and the first number.
    pub fn main(mut self) -> Self {
        self.main = true;
        self
    }

    /// Pressed with the pointer only, for what must not happen by a stray key.
    pub fn no_number(mut self) -> Self {
        self.number = false;
        self
    }

    pub fn disabled_because(mut self, why: Option<String>) -> Self {
        self.disabled = why;
        self
    }

    /// Hidden while the row is folded, for an answer nobody should give before they can read what it
    /// is about.
    pub fn when_open(mut self) -> Self {
        self.when_open = true;
        self
    }
}

pub struct Item {
    /// The same for as long as it is about the same thing, and different for the next one.
    key: String,
    order: Order,
    icon: Icon,
    tone: Tone,
    title: String,
    short: String,
    detail: Option<String>,
    actions: Vec<Action>,
    body: Option<El>,
    close: Option<Press>,
}

impl Item {
    pub fn new(key: impl Into<String>, order: Order, icon: Icon, title: impl Into<String>) -> Self {
        let title = title.into();
        let tone = if order == Order::Asks { Tone::Warning } else { Tone::Neutral };
        Self {
            key: key.into(),
            order,
            icon,
            tone,
            short: title.clone(),
            title,
            detail: None,
            actions: Vec::new(),
            body: None,
            close: None,
        }
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    /// How the folded line names it, such as "a question". The title until this is set.
    pub fn short(mut self, short: impl Into<String>) -> Self {
        self.short = short.into();
        self
    }

    /// A few quiet words after the title.
    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// At most three are shown, the best one last.
    pub fn action(mut self, action: Action) -> Self {
        self.actions.push(action);
        self
    }

    /// Under the row while it is open, only where a decision needs it. It scrolls when it is tall.
    pub fn body(mut self, body: El) -> Self {
        self.body = Some(body);
        self
    }

    pub fn close(mut self, press: impl Fn(&mut App, &mut Tx) + 'static) -> Self {
        self.close = Some(Rc::new(press));
        self
    }
}

pub type Provide = fn(&App, &mut Cx<App>, &ThreadRef) -> Vec<Item>;

#[derive(Default)]
struct Place {
    /// Chosen by the person, or kept from before something more pressing came while they typed.
    open: Option<String>,
    /// The person opened it just now.
    chosen: bool,
    /// What stood first when they did. Only something newer takes their row's place.
    passed: Option<String>,
    shows_all: bool,
    folded: bool,
}

#[derive(Default)]
struct Layer {
    providers: Vec<Provide>,
    places: RefCell<HashMap<ThreadRef, Place>>,
    /// What the number keys press, as last drawn.
    numbers: RefCell<HashMap<ThreadRef, Vec<Press>>>,
}

pub fn register(app: &mut App) {
    app.insert(Layer::default());
}

/// Adds a source of rows. It runs on every frame the message box is drawn, so it must be cheap.
pub fn provide(app: &mut App, provide: Provide) {
    // Tests and scenes register only the features they look at.
    if app.try_get::<Layer>().is_none() {
        register(app);
    }
    app.get_mut::<Layer>().providers.push(provide);
}

/// Opens one row, as a click on it does.
pub fn open(app: &mut App, thread: &ThreadRef, key: &str) {
    let layer = app.get_mut::<Layer>();
    let place = layer.places.get_mut().entry(thread.clone()).or_default();
    *place = Place { open: Some(key.to_owned()), chosen: true, ..Place::default() };
}

/// Ends [`open`]: what is most pressing opens again.
pub fn let_go(app: &mut App, thread: &ThreadRef, key: &str) {
    let places = app.get_mut::<Layer>().places.get_mut();
    if let Some(place) = places.get_mut(thread).filter(|it| it.open.as_deref() == Some(key)) {
        *place = Place::default();
    }
}

/// The key of the row that is open now, for a message box that answers it.
pub fn opened(app: &App, thread: &ThreadRef) -> Option<String> {
    let places = app.try_get::<Layer>()?.places.borrow();
    places.get(thread).filter(|place| !place.folded)?.open.clone()
}

/// Presses the open row's button with this number, counted from the best one. Only for an empty
/// message box.
pub fn press(app: &mut App, tx: &mut Tx, thread: &ThreadRef, number: usize) -> bool {
    let Some(layer) = app.try_get::<Layer>() else { return false };
    let press = layer.numbers.borrow().get(thread).and_then(|it| it.get(number - 1).cloned());
    let Some(press) = press else { return false };
    press(app, tx);
    tx.animated();
    true
}

/// Escape: puts the list away first, then folds the open row. False when there is nothing to fold.
pub fn fold(app: &mut App, tx: &mut Tx, thread: &ThreadRef) -> bool {
    let Some(layer) = app.try_get::<Layer>() else { return false };
    let mut places = layer.places.borrow_mut();
    let Some(place) = places.get_mut(thread) else { return false };
    if place.shows_all {
        place.shows_all = false;
    } else if place.open.is_some() && !place.folded {
        place.folded = true;
    } else {
        return false;
    }
    tx.animated();
    true
}

/// The rows of a thread, for the top of its message box. `typing` keeps the open row where it is.
pub fn view(app: &App, cx: &mut Cx<App>, thread: &ThreadRef, typing: bool) -> Option<El> {
    let layer = app.try_get::<Layer>()?;
    let mut items: Vec<Item> = Vec::new();
    for provide in &layer.providers {
        items.extend(provide(app, cx, thread));
    }
    items.sort_by_key(|item| item.order);
    let mut places = layer.places.borrow_mut();
    if items.is_empty() {
        places.remove(thread);
        layer.numbers.borrow_mut().remove(thread);
        return None;
    }
    let place = places.entry(thread.clone()).or_default();
    let chosen = choose(&items, place, typing);
    let open = items.remove(chosen);
    place.open = Some(open.key.clone());
    let (folded, shows_all) = (place.folded, place.shows_all);
    drop(places);

    let numbered = open.actions.iter().rev().filter(|it| it.number && it.disabled.is_none());
    let presses = if folded { Vec::new() } else { numbered.map(|it| it.press.clone()).collect() };
    layer.numbers.borrow_mut().insert(thread.clone(), presses);

    let mut rows: Vec<El> = Vec::new();
    match items.len() {
        0 => {}
        1 => rows.push(line(app, thread, items.remove(0), false)),
        _ if shows_all => rows.extend(items.into_iter().map(|it| line(app, thread, it, false))),
        _ => rows.push(more(app, thread, &items)),
    }
    rows.push(line(app, thread, open, !folded));
    let mut list = col().w_full();
    for (at, row) in rows.into_iter().enumerate() {
        list = list.children((at > 0).then(|| rule(app))).child(row);
    }
    Some(list.key(format!("layer-{}-{}", thread.environment, thread.thread)))
}

/// Which row is open: the one in use while it is there, unless something that waits for the person
/// or stops their next message came and they are not in the middle of typing.
fn choose(items: &[Item], place: &mut Place, typing: bool) -> usize {
    let kept = place.open.as_ref().and_then(|open| items.iter().position(|it| it.key == *open));
    let Some(kept) = kept else {
        place.folded = false;
        return 0;
    };
    let first = &items[0];
    if std::mem::take(&mut place.chosen) {
        place.passed = Some(first.key.clone());
    }
    let pressing = first.order < items[kept].order
        && first.order <= Order::Stops
        && place.passed.as_ref() != Some(&first.key);
    if pressing && !typing && !place.shows_all {
        place.folded = false;
        return 0;
    }
    kept
}

fn rule(app: &App) -> El {
    rune::el().w_full().h(1.0).fill(app.colors.hairline)
}

fn more(app: &App, thread: &ThreadRef, items: &[Item]) -> El {
    let c = &app.colors;
    let count = t(app, "{count} more", &[("count", items.len().into())]);
    let names = items.iter().map(|it| it.short.as_str()).collect::<Vec<_>>().join(", ");
    let of = thread.clone();
    row()
        .key("layer-more")
        .w_full()
        .h(36.0)
        .px(16.0)
        .gap(8.0)
        .items_center()
        .hover_fill(c.hover())
        .focusable(true)
        .keyboard_focus_only()
        .preserve_focus_on_press(true)
        .on_press(move |app: &mut App, tx: &mut Tx| {
            let layer = app.get_mut::<Layer>();
            layer.places.get_mut().entry(of.clone()).or_default().shows_all = true;
            tx.animated();
        })
        .child(icon(Icon::Layers, 16.0).color(c.text_muted))
        .child(text(count).font(font::ROW_MEDIUM).color(c.text_muted))
        .child(text(names).font(font::ROW).color(c.text_faint).max_lines(1).grow(1.0).w(0.0))
        .child(icon(Icon::ChevronUp, 14.0).color(c.text_faint))
}

fn line(app: &App, thread: &ThreadRef, mut item: Item, is_open: bool) -> El {
    let c = &app.colors;
    item.actions.retain(|action| is_open || !action.when_open);
    let shown = if is_open { 3 } else { 1 };
    let skip = item.actions.len().saturating_sub(shown);
    let mut number = item.actions.iter().filter(|it| it.number && it.disabled.is_none()).count();
    let mut buttons = Vec::new();
    for (at, action) in item.actions.iter().enumerate() {
        let own = (action.number && action.disabled.is_none()).then(|| {
            number -= 1;
            number + 1
        });
        if at >= skip {
            buttons.push(button(app, &item.key, at, action, is_open, own));
        }
    }
    let close = item.close.map(|press| {
        Button::icon(Icon::X, t(app, "Dismiss", &[]))
            .key(format!("layer-close-{}", item.key))
            .size(ButtonSize::Sm)
            .on_press(move |app, tx| press(app, tx))
            .build(app)
    });
    let ink = if is_open { c.text } else { c.text_muted };
    let title = text(item.title).font(font::ROW_MEDIUM).color(ink).max_lines(1).shrink();
    let detail = item.detail.unwrap_or_default();
    let detail = text(detail.clone()).help_when_truncated(detail);
    let detail = detail.font(font::ROW).color(c.text_muted);
    let words = row()
        .grow(1.0)
        .w(0.0)
        .gap(8.0)
        .items_center()
        .child(icon(item.icon, 16.0).color(item.tone.color(app)))
        .child(title)
        .child(detail.max_lines(1).grow(1.0).w(0.0));
    let ends = row().gap(4.0).items_center().children(buttons).children(close);
    let head = row()
        .key(format!("layer-row-{}", item.key))
        .w_full()
        .min_h(42.0)
        .pl(16.0)
        .pr(8.0)
        .py(6.0)
        .gap(8.0)
        .items_center()
        .child(words)
        .child(ends);
    if !is_open {
        let (of, key) = (thread.clone(), item.key);
        return head
            .hover_fill(c.hover())
            .focusable(true)
            .keyboard_focus_only()
            .preserve_focus_on_press(true)
            .on_press(move |app: &mut App, tx: &mut Tx| {
                open(app, &of, &key);
                tx.animated();
            });
    }
    let body = item.body.map(|body| {
        col()
            .key(format!("layer-body-{}", item.key))
            .w_full()
            .max_h(240.0)
            .scroll(ScrollSpec::default())
            .child(col().w_full().pl(40.0).pr(16.0).pb(12.0).child(body))
    });
    col().w_full().role("alert").child(head).children(body)
}

fn button(
    app: &App,
    item: &str,
    at: usize,
    action: &Action,
    is_open: bool,
    number: Option<usize>,
) -> El {
    let press = action.press.clone();
    let kind = if action.main && is_open { ButtonKind::Primary } else { ButtonKind::Ghost };
    let button = Button::new(action.label.clone())
        .key(format!("layer-{item}-{at}"))
        .kind(kind)
        .size(ButtonSize::Sm)
        .disabled_because(action.disabled.clone())
        .on_press(move |app, tx| {
            press(app, tx);
            tx.animated();
        });
    let number = number.filter(|_| is_open);
    match number {
        Some(number) => button.trail_el(cap(app, number, action.main)).build(app),
        None => button.build(app),
    }
    // The cursor stays in the text.
    .preserve_focus_on_press(true)
}

fn cap(app: &App, number: usize, on_accent: bool) -> El {
    let c = &app.colors;
    let (ink, fill) = if on_accent {
        (rune::Color::WHITE.alpha(0.85), rune::Color::WHITE.alpha(0.16))
    } else {
        (c.text_faint, c.hover())
    };
    row()
        .h(16.0)
        .min_w(16.0)
        .px(4.0)
        .radius(4.0)
        .items_center()
        .justify_center()
        .fill(fill)
        .child(text(number.to_string()).font(font::TINY_MEDIUM).color(ink))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str, order: Order) -> Item {
        Item::new(key, order, Icon::Layers, key)
    }

    #[test]
    fn what_waits_for_the_person_opens_unless_they_type() {
        let items = [item("question", Order::Asks), item("goal", Order::Notes)];
        let mut place = Place { open: Some("goal".into()), ..Place::default() };
        assert_eq!(choose(&items, &mut place, true), 1);
        assert_eq!(choose(&items, &mut place, false), 0);
    }

    #[test]
    fn a_row_the_person_opened_gives_way_only_to_something_newer() {
        let mut place = Place { open: Some("goal".into()), chosen: true, ..Place::default() };
        let items = [item("move", Order::Stops), item("goal", Order::Runs)];
        assert_eq!(choose(&items, &mut place, false), 1);
        assert_eq!(choose(&items, &mut place, false), 1);
        let items = [item("offline", Order::Stops), item("goal", Order::Runs)];
        assert_eq!(choose(&items, &mut place, true), 1);
        assert_eq!(choose(&items, &mut place, false), 0);
    }

    #[test]
    fn a_row_in_use_stays_open_beside_its_equals() {
        let items = [item("first", Order::Asks), item("second", Order::Asks)];
        let mut place = Place { open: Some("second".into()), ..Place::default() };
        assert_eq!(choose(&items, &mut place, false), 1);
    }

    #[test]
    fn a_folded_row_that_goes_away_does_not_fold_the_next() {
        let items = [item("next", Order::Stops)];
        let mut place = Place { open: Some("gone".into()), folded: true, ..Place::default() };
        assert_eq!(choose(&items, &mut place, false), 0);
        assert!(!place.folded);
    }
}

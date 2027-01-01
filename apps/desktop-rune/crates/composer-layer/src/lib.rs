//! The layer on the message box: everything about the open thread that waits for the person, stops
//! their next message or changes what it does. The conversation keeps only what was said and done.
//!
//! A feature gives its rows with [`provide`]. This sorts them, opens one, folds the rest into a line
//! and lets number keys press the open row's buttons while the message box is empty. Return never
//! presses anything here: a row can arrive while someone types.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rune::{Cx, El, ScrollSpec, Tx, col, row, text};
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, MenuItem, Tone, font, icon, menu};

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

/// A row that just came takes no number yet: the key may belong to what was being typed.
const LOOK: Duration = Duration::from_millis(500);
/// The same key twice this fast is one press, and must not reach what took the first one's place.
const ECHO: Duration = Duration::from_millis(500);

/// What the person does with the message box, which decides what a new row may do to it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Hands {
    /// Something is written in it.
    pub has_words: bool,
    /// They typed in their message a moment ago, and may go on with it or with the next one.
    pub typing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Number {
    /// Counted from the best button.
    Next,
    Fixed(usize),
    None,
}

#[derive(Clone)]
pub struct Action {
    label: String,
    press: Press,
    main: bool,
    disabled: Option<String>,
    off: bool,
    when_open: bool,
    number: Number,
    warning: Option<String>,
    in_menu: bool,
}

impl Action {
    pub fn new(label: impl Into<String>, press: impl Fn(&mut App, &mut Tx) + 'static) -> Self {
        Self {
            label: label.into(),
            press: Rc::new(press),
            main: false,
            disabled: None,
            off: false,
            when_open: false,
            number: Number::Next,
            warning: None,
            in_menu: false,
        }
    }

    /// The best one: filled, and the first number.
    pub fn main(mut self) -> Self {
        self.main = true;
        self
    }

    /// Pressed with the pointer only, for what must not happen by a stray key.
    pub fn no_number(mut self) -> Self {
        self.number = Number::None;
        self
    }

    /// Always this number, whatever other buttons there are.
    pub fn number(mut self, number: usize) -> Self {
        self.number = Number::Fixed(number);
        self
    }

    /// What to know before pressing it.
    pub fn warning(mut self, words: Option<String>) -> Self {
        self.warning = words;
        self
    }

    /// Behind the three dots, however few buttons there are.
    pub fn in_menu(mut self) -> Self {
        self.in_menu = true;
        self.number = Number::None;
        self
    }

    pub fn disabled(mut self, off: bool) -> Self {
        self.off = off;
        self
    }

    fn is_off(&self) -> bool {
        self.off || self.disabled.is_some()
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
    /// While another row is open, instead of `detail`.
    closed: Option<String>,
    folded: Option<String>,
    folds: bool,
    writes: bool,
    steps: Option<Steps>,
    keys: Vec<(usize, Press)>,
    edge_to_edge: bool,
}

/// Several things in one row, looked at one by one.
struct Steps {
    at: usize,
    count: usize,
    back: Option<Press>,
    next: Option<Press>,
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
            closed: None,
            folded: None,
            folds: false,
            writes: false,
            steps: None,
            keys: Vec::new(),
            edge_to_edge: false,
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

    /// A few quiet words after the title while the row is closed.
    pub fn closed(mut self, words: impl Into<String>) -> Self {
        self.closed = Some(words.into());
        self
    }

    /// The row can be put away with a button or Escape, and says `words` then. Its buttons show
    /// only while it is open, for what nobody should press without having read it.
    pub fn folds(mut self, words: impl Into<String>) -> Self {
        self.folds = true;
        self.folded = Some(words.into());
        self
    }

    /// While it is open, the message box writes to this row and not to the agent. So it does not
    /// open by itself over a message someone is writing.
    pub fn writes(mut self, writes: bool) -> Self {
        self.writes = writes;
        self
    }

    /// The row shows one of several things, `at` counted from zero.
    pub fn steps(mut self, at: usize, count: usize) -> Self {
        self.steps = Some(Steps { at, count, back: None, next: None });
        self
    }

    pub fn step_back(mut self, press: impl Fn(&mut App, &mut Tx) + 'static) -> Self {
        if let Some(steps) = &mut self.steps {
            steps.back = Some(Rc::new(press));
        }
        self
    }

    pub fn step_on(mut self, press: impl Fn(&mut App, &mut Tx) + 'static) -> Self {
        if let Some(steps) = &mut self.steps {
            steps.next = Some(Rc::new(press));
        }
        self
    }

    /// What a number key does that no button shows, such as picking a row of the body.
    pub fn key(mut self, number: usize, press: impl Fn(&mut App, &mut Tx) + 'static) -> Self {
        self.keys.push((number, Rc::new(press)));
        self
    }

    /// At most three are shown, the best one last. More of them go into a menu.
    pub fn action(mut self, action: Action) -> Self {
        self.actions.push(action);
        self
    }

    /// Under the row while it is open, only where a decision needs it. It scrolls when it is tall.
    pub fn body(mut self, body: El) -> Self {
        self.body = Some(body);
        self
    }

    /// A body of rows that reach the edges of the box and scroll by themselves.
    pub fn rows(mut self, rows: El) -> Self {
        self.edge_to_edge = true;
        self.body(rows)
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
    shows_all: bool,
    folded: bool,
    /// Folded by itself, as someone was typing. It opens once their message is gone and they pause.
    held: bool,
    /// The top row as it was last let in. What is chosen over it stays open.
    top: Option<String>,
    /// When the open row came. None for what was there when the thread was opened.
    came: Option<Instant>,
    drawn: bool,
}

#[derive(Default)]
struct Layer {
    providers: Vec<Provide>,
    places: RefCell<HashMap<ThreadRef, Place>>,
    /// What the number keys press, as last drawn.
    numbers: RefCell<HashMap<ThreadRef, Vec<(usize, Press)>>>,
    pressed: Option<(ThreadRef, usize, Instant)>,
}

pub fn register(app: &mut App) {
    if app.try_get::<Layer>().is_none() {
        app.insert(Layer::default());
    }
}

/// Adds a source of rows. It runs on every frame the message box is drawn, so it must be cheap.
pub fn provide(app: &mut App, provide: Provide) {
    register(app);
    app.get_mut::<Layer>().providers.push(provide);
}

/// Opens one row, as a click on it does.
pub fn open(app: &mut App, thread: &ThreadRef, key: &str) {
    let layer = app.get_mut::<Layer>();
    let place = layer.places.get_mut().entry(thread.clone()).or_default();
    *place = Place { open: Some(key.to_owned()), chosen: true, drawn: true, ..Place::default() };
}

/// Ends [`open`]: what is most pressing opens again.
pub fn let_go(app: &mut App, thread: &ThreadRef, key: &str) {
    let places = app.get_mut::<Layer>().places.get_mut();
    if let Some(place) = places.get_mut(thread).filter(|it| it.open.as_deref() == Some(key)) {
        *place = Place { drawn: true, ..Place::default() };
    }
}

/// The key of the row that is open now, for a message box that answers it.
pub fn opened(app: &App, thread: &ThreadRef) -> Option<String> {
    let places = app.try_get::<Layer>()?.places.borrow();
    places.get(thread).filter(|place| !place.folded)?.open.clone()
}

/// Presses what the open row has for this number. Only for an empty message box. True when the key
/// is dealt with.
pub fn press(app: &mut App, tx: &mut Tx, thread: &ThreadRef, number: usize) -> bool {
    if echoes(app, thread, number) {
        return true;
    }
    let Some(layer) = app.try_get::<Layer>() else { return false };
    let numbers = layer.numbers.borrow();
    let found = numbers.get(thread).and_then(|it| it.iter().find(|(own, _)| *own == number));
    let Some(press) = found.map(|(_, press)| press.clone()) else { return false };
    drop(numbers);
    if tx.key_repeat() {
        return true;
    }
    let came = layer.places.borrow().get(thread).and_then(|place| place.came);
    if came.is_some_and(|came| came.elapsed() < LOOK) {
        // Someone who goes through several rows with the keys is not typing.
        let last = layer.pressed.as_ref();
        return last.is_some_and(|(at, _, when)| at == thread && when.elapsed() < 4 * LOOK);
    }
    app.get_mut::<Layer>().pressed = Some((thread.clone(), number, Instant::now()));
    press(app, tx);
    tx.animated();
    true
}

/// Whether this number was pressed a moment ago, so that a second one means nothing.
pub fn echoes(app: &App, thread: &ThreadRef, number: usize) -> bool {
    let last = app.try_get::<Layer>().and_then(|layer| layer.pressed.as_ref());
    last.is_some_and(|(at, own, when)| at == thread && *own == number && when.elapsed() < ECHO)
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

/// The rows of a thread, for the top of its message box.
pub fn view(app: &App, cx: &mut Cx<App>, thread: &ThreadRef, hands: Hands) -> Option<El> {
    let layer = app.try_get::<Layer>()?;
    let mut items: Vec<Item> = Vec::new();
    for provide in &layer.providers {
        items.extend(provide(app, cx, thread));
    }
    items.sort_by_key(|item| item.order);
    let mut places = layer.places.borrow_mut();
    let place = places.entry(thread.clone()).or_default();
    if items.is_empty() {
        *place = Place { drawn: true, ..Place::default() };
        layer.numbers.borrow_mut().remove(thread);
        return None;
    }
    let chosen = choose(&items, place, hands);
    let open = items.remove(chosen);
    place.open = Some(open.key.clone());
    place.drawn = true;
    let (folded, shows_all) = (place.folded, place.shows_all);
    drop(places);

    let presses = if folded { Vec::new() } else { presses(&open) };
    layer.numbers.borrow_mut().insert(thread.clone(), presses);

    let mut rows: Vec<El> = Vec::new();
    match items.len() {
        0 => {}
        1 => rows.push(line(app, thread, items.remove(0), State::Closed)),
        _ if shows_all => {
            rows.extend(items.into_iter().map(|it| line(app, thread, it, State::Closed)));
        }
        _ => rows.push(more(app, thread, &items)),
    }
    let state = if folded { State::Folded } else { State::Open { caps: !hands.has_words } };
    rows.push(line(app, thread, open, state));
    let mut list = col().w_full();
    for (at, row) in rows.into_iter().enumerate() {
        list = list.children((at > 0).then(|| rule(app))).child(row);
    }
    Some(list.key(format!("layer-{}-{}", thread.environment, thread.thread)))
}

/// Which row is open: the one in use while it is there, unless something that waits for the person
/// or stops their next message came. That stays closed while they write, or folded where it would
/// take the box from them.
fn choose(items: &[Item], place: &mut Place, hands: Hands) -> usize {
    let top = &items[0];
    let kept = place.open.as_ref().and_then(|open| items.iter().position(|it| it.key == *open));
    if std::mem::take(&mut place.chosen) {
        // Only something newer takes the place of what they opened.
        place.top = Some(top.key.clone());
    }
    let presses_in = kept.is_some_and(|kept| {
        top.order <= Order::Stops
            && top.order < items[kept].order
            && place.top.as_ref() != Some(&top.key)
            && (top.writes || !hands.has_words)
            && !place.shows_all
    });
    if let Some(kept) = kept.filter(|_| !presses_in) {
        if place.held && !hands.has_words && !hands.typing {
            (place.held, place.folded) = (false, false);
            place.came = Some(Instant::now());
        }
        return kept;
    }
    place.held = top.writes && hands.typing;
    place.folded = place.held;
    place.came = place.drawn.then(Instant::now);
    place.top = Some(top.key.clone());
    0
}

/// What each number presses in the open row.
fn presses(item: &Item) -> Vec<(usize, Press)> {
    let mut presses = item.keys.clone();
    for (action, number) in item.actions.iter().zip(numbers(&item.actions)) {
        presses.extend(number.map(|number| (number, action.press.clone())));
    }
    presses
}

/// The number of each button, where it has one now.
fn numbers(actions: &[Action]) -> Vec<Option<usize>> {
    let mut next = 0;
    let mut numbers: Vec<_> = actions
        .iter()
        .rev()
        .map(|action| match action.number {
            _ if action.is_off() => None,
            Number::None => None,
            Number::Fixed(number) => Some(number),
            Number::Next => {
                next += 1;
                Some(next)
            }
        })
        .collect();
    numbers.reverse();
    numbers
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

#[derive(Clone, Copy, PartialEq)]
enum State {
    /// `caps` shows the numbers, which work only while the message box is empty.
    Open {
        caps: bool,
    },
    Folded,
    Closed,
}

fn line(app: &App, thread: &ThreadRef, mut item: Item, state: State) -> El {
    /// Less than this for the words, and the buttons go under them.
    const WORDS: f32 = 200.0;
    let c = &app.colors;
    let is_open = matches!(state, State::Open { .. });
    let caps = state == State::Open { caps: true };
    item.actions.retain(|action| is_open || !action.when_open);
    let numbers = numbers(&item.actions);
    let shown = match is_open {
        true => 3,
        false if item.folds => 0,
        false => 1,
    };
    let plain: Vec<usize> =
        (0..item.actions.len()).filter(|at| !item.actions[*at].in_menu).collect();
    let (rest, last) = plain.split_at(plain.len().saturating_sub(shown));
    let buttons = last.iter().map(|at| {
        let number = numbers[*at].filter(|_| caps);
        button(app, &item.key, *at, &item.actions[*at], is_open, number)
    });
    let buttons: Vec<El> = buttons.collect();
    let hidden = (0..item.actions.len())
        .filter(|at| item.actions[*at].in_menu || rest.contains(at))
        .map(|at| &item.actions[at]);
    let hidden: Vec<&Action> = hidden.filter(|_| is_open).collect();
    let others = (!hidden.is_empty()).then(|| rest_menu(app, &item.key, &hidden));
    let close = item.close.map(|press| {
        Button::icon(Icon::X, t(app, "Dismiss", &[]))
            .key(format!("layer-close-{}", item.key))
            .size(ButtonSize::Sm)
            .on_press(move |app, tx| press(app, tx))
            .build(app)
    });
    let fold = (item.folds && is_open).then(|| {
        let of = thread.clone();
        Button::icon(Icon::ChevronDown, t(app, "Put away for now", &[]))
            .key(format!("layer-fold-{}", item.key))
            .kind(ButtonKind::GhostMuted)
            .size(ButtonSize::Sm)
            .on_press(move |app, tx| put_away(app, tx, &of))
            .build(app)
    });
    let unfold = (item.folds && !is_open).then(|| {
        row().w(28.0).justify_center().child(icon(Icon::ChevronUp, 14.0).color(c.text_faint))
    });
    let detail = match state {
        State::Folded => item.folded.or(item.detail),
        State::Closed => item.closed.or(item.detail),
        State::Open { .. } => item.detail,
    };
    let ink = if is_open { c.text } else { c.text_muted };
    let title = text(item.title).font(font::ROW_MEDIUM).color(ink);
    let title = if is_open { title.wrap() } else { title.max_lines(1) };
    let detail = detail.unwrap_or_default();
    let detail = text(detail.clone()).help_when_truncated(detail);
    let detail = detail.font(font::ROW).color(c.text_muted);
    let steps = item.steps.filter(|steps| steps.count > 1).map(|it| steps(app, &item.key, it));
    let words = row()
        .grow(1.0)
        .w(0.0)
        .min_w(if is_open { WORDS } else { 0.0 })
        .gap(8.0)
        .items_center()
        .child(icon(item.icon, 16.0).color(item.tone.color(app)))
        .child(title.shrink())
        .children(steps)
        .child(detail.max_lines(1).grow(1.0).w(0.0));
    let ends = row()
        .gap(4.0)
        .items_center()
        .children(others)
        .children(buttons)
        .children(fold)
        .children(unfold)
        .children(close);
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
    let edge_to_edge = item.edge_to_edge;
    let body = item.body.map(|body| {
        let holder = col().key(format!("layer-body-{}", item.key)).w_full();
        if edge_to_edge {
            return holder.child(body);
        }
        holder
            .max_h(240.0)
            .scroll(ScrollSpec::default())
            .child(col().w_full().pl(40.0).pr(16.0).pb(12.0).child(body))
    });
    col().w_full().role("alert").child(head.flex_wrap().justify_end()).children(body)
}

/// Folds the open row at once, as its button does. The list of the others stays as it is.
pub fn put_away(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    if let Some(place) = app.get_mut::<Layer>().places.get_mut().get_mut(thread) {
        place.folded = true;
        tx.animated();
    }
}

fn steps(app: &App, item: &str, steps: Steps) -> El {
    let c = &app.colors;
    let arrow = |name: &str, glyph: Icon, label: &str, press: Option<Press>| {
        let off = press.is_none();
        let button = Button::icon(glyph, t(app, label, &[]))
            .key(format!("layer-{name}-{item}"))
            .kind(ButtonKind::GhostMuted)
            .size(ButtonSize::Xs)
            .disabled(off)
            .on_press(move |app, tx| {
                if let Some(press) = &press {
                    press(app, tx);
                    tx.animated();
                }
            });
        button.build(app)
    };
    let args = [("at", (steps.at + 1).into()), ("count", steps.count.into())];
    let count = text(t(app, "{at} of {count}", &args)).font(font::SMALL).color(c.text_muted);
    row()
        .shrink_by(0.0)
        .gap(2.0)
        .items_center()
        .child(arrow("back", Icon::ChevronLeft, "Previous", steps.back))
        .child(count)
        .child(arrow("next", Icon::ChevronRight, "Next", steps.next))
}

/// The buttons there is no room for.
fn rest_menu(app: &App, item: &str, actions: &[&Action]) -> El {
    let off = actions.iter().all(|action| action.is_off());
    let trigger = Button::icon(Icon::Ellipsis, t(app, "More options", &[]))
        .key(format!("layer-more-{item}"))
        .size(ButtonSize::Sm)
        .disabled(off);
    let items = actions.iter().map(|action| {
        let press = action.press.clone();
        let row = MenuItem::new(action.label.clone())
            .key(action.label.clone())
            .disabled(action.is_off())
            .on_select(move |app, tx| {
                press(app, tx);
                tx.animated();
            });
        match &action.warning {
            Some(words) => row.icon(Icon::TriangleAlert).detail(words.clone()),
            None => row,
        }
    });
    let items: Vec<MenuItem> = items.collect();
    menu(app, &format!("layer-menu-{item}"), trigger.build(app), |menu| menu.items(items))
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
    let mut button = Button::new(action.label.clone())
        .key(format!("layer-{item}-{at}"))
        .kind(kind)
        .size(ButtonSize::Sm)
        .disabled(action.off)
        .on_press(move |app, tx| {
            press(app, tx);
            tx.animated();
        });
    if action.disabled.is_some() {
        button = button.disabled_because(action.disabled.clone());
    }
    if let Some(words) = &action.warning {
        button = button.lead(Icon::TriangleAlert).tooltip(words.clone());
    }
    match number {
        Some(number) => button.trail_el(cap(app, number, action.main)).build(app),
        None => button.build(app),
    }
    // The cursor stays in the text.
    .preserve_focus_on_press(true)
}

/// The number key that presses something.
pub fn cap(app: &App, number: usize, on_accent: bool) -> El {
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

    const IDLE: Hands = Hands { has_words: false, typing: false };
    const WRITTEN: Hands = Hands { has_words: true, typing: false };
    const TYPING: Hands = Hands { has_words: true, typing: true };

    fn item(key: &str, order: Order) -> Item {
        Item::new(key, order, Icon::Layers, key)
    }

    fn action(label: &str) -> Action {
        Action::new(label, |_, _| {})
    }

    #[test]
    fn what_waits_for_the_person_opens_unless_they_type() {
        let items = [item("sign in", Order::Asks), item("goal", Order::Notes)];
        let mut place = Place { open: Some("goal".into()), ..Place::default() };
        assert_eq!(choose(&items, &mut place, WRITTEN), 1);
        assert_eq!(choose(&items, &mut place, IDLE), 0);
    }

    #[test]
    fn a_row_the_person_opened_gives_way_only_to_something_newer() {
        let mut place = Place { open: Some("goal".into()), chosen: true, ..Place::default() };
        let items = [item("move", Order::Stops), item("goal", Order::Runs)];
        assert_eq!(choose(&items, &mut place, IDLE), 1);
        assert_eq!(choose(&items, &mut place, IDLE), 1);
        let items = [item("offline", Order::Stops), item("goal", Order::Runs)];
        assert_eq!(choose(&items, &mut place, WRITTEN), 1);
        assert_eq!(choose(&items, &mut place, IDLE), 0);
    }

    #[test]
    fn a_row_in_use_stays_open_beside_its_equals() {
        let items = [item("first", Order::Asks), item("second", Order::Asks)];
        let mut place = Place { open: Some("second".into()), ..Place::default() };
        assert_eq!(choose(&items, &mut place, IDLE), 1);
    }

    #[test]
    fn a_folded_row_that_goes_away_does_not_fold_the_next() {
        let items = [item("next", Order::Stops)];
        let mut place = Place { open: Some("gone".into()), folded: true, ..Place::default() };
        assert_eq!(choose(&items, &mut place, IDLE), 0);
        assert!(!place.folded);
    }

    #[test]
    fn a_row_that_takes_the_box_waits_until_the_message_is_gone() {
        for before in [None, Some("goal".to_owned())] {
            let items = [item("question", Order::Asks).writes(true), item("goal", Order::Notes)];
            let mut place = Place { open: before, ..Place::default() };
            assert_eq!(choose(&items, &mut place, TYPING), 0);
            assert!(place.folded, "the box stays theirs");
            place.open = Some("question".into());
            choose(&items, &mut place, WRITTEN);
            assert!(place.folded, "a pause is not the end of the message");
            choose(&items, &mut place, Hands { has_words: false, typing: true });
            assert!(place.folded, "the next message may follow the one just sent");
            choose(&items, &mut place, IDLE);
            assert!(!place.folded);
        }
        // A draft from before is kept apart, so the row can open over it.
        let items = [item("question", Order::Asks).writes(true)];
        let mut place = Place::default();
        choose(&items, &mut place, WRITTEN);
        assert!(!place.folded);
    }

    #[test]
    fn a_row_opened_by_hand_stays_open_over_what_was_there() {
        let items = [item("question", Order::Asks).writes(true), item("goal", Order::Notes)];
        let mut place = Place::default();
        assert_eq!(choose(&items, &mut place, IDLE), 0);
        place.open = Some("goal".into());
        assert_eq!(choose(&items, &mut place, IDLE), 1);
        let items = [item("another", Order::Asks).writes(true), item("goal", Order::Notes)];
        assert_eq!(choose(&items, &mut place, IDLE), 0, "but not over the next one");
    }

    #[test]
    fn numbers_count_from_the_best_and_can_be_fixed() {
        let count = |actions: &[Action]| numbers(actions);
        let off = action("off").disabled(true);
        assert_eq!(count(&[action("b"), off, action("a")]), [Some(2), None, Some(1)]);
        let risky = [action("allow").no_number(), action("decline").number(3)];
        assert_eq!(count(&risky), [None, Some(3)]);
        assert_eq!(count(&[action("cancel").in_menu(), action("a")]), [None, Some(1)]);
    }

    #[test]
    fn a_second_press_does_not_reach_the_next_row() {
        #[derive(Default)]
        struct Pressed(usize);
        let mut app = App::default();
        app.insert(Pressed::default());
        register(&mut app);
        let thread = ThreadRef { environment: "e".into(), thread: "t".into() };
        let count: Press = Rc::new(|app: &mut App, _: &mut Tx| app.get_mut::<Pressed>().0 += 1);
        let numbers = vec![(1, count.clone()), (2, count)];
        app.get_mut::<Layer>().numbers.get_mut().insert(thread.clone(), numbers);
        let tx = &mut Tx::default();
        assert!(press(&mut app, tx, &thread, 1));
        assert!(press(&mut app, tx, &thread, 1), "swallowed, so it is not typed either");
        assert_eq!(app.get::<Pressed>().0, 1);
        assert!(press(&mut app, tx, &thread, 2), "another number is another wish");
        assert_eq!(app.get::<Pressed>().0, 2);
        assert!(!press(&mut app, tx, &thread, 3));

        // One that came a moment ago: the key is part of what was being typed.
        app.get_mut::<Layer>().pressed = None;
        let place = Place { came: Some(Instant::now()), ..Place::default() };
        app.get_mut::<Layer>().places.get_mut().insert(thread.clone(), place);
        assert!(!press(&mut app, tx, &thread, 1));
        assert_eq!(app.get::<Pressed>().0, 2);
    }
}

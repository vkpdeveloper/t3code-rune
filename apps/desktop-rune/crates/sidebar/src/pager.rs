//! The sidebar's pages, one per profile, side by side. The page of the profile beside this one
//! only exists while it is in sight.
//!
//! Pages keep their place while the whole row of them moves, so a switch never jumps.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rune::{El, GesturePhase, Live, ScrollSource, Spring, Tx, WheelEvent, col, el};
use t3_core::App;
use t3_prefs::ui_state;
use t3_profiles::{Act, At, Hand, HandEvent, ProfileChanged, ProfilesEdited};
use t3_ui::after;

use crate::state::{self, Sidebar};

/// Settles in about 240 ms, without going past.
const SETTLE: Spring = Spring::new(0.24, 0.0);
const SETTLED: Duration = Duration::from_millis(300);
/// How far the sidebar gives where there is nothing to show, as a share of its width.
const GIVE: f32 = 0.16;
const PLACES: &str = "sidebar.profilePlaces";

pub struct Pager {
    hand: Hand,
    /// The last wheel event's own time in milliseconds, and when it got here. A slow frame holds
    /// events up, which is no pause of the hand.
    heard: (f64, Instant),
    /// The row of pages, in points. At rest 0.
    moved: Live<[f32; 2]>,
    /// Which place in the row this profile's page has.
    at: i32,
    /// The page in sight beside it, and its place.
    beside: Option<(At, i32)>,
    /// How far the hand or the last switch has the row away from its place.
    off: f32,
    /// How far it was when the hand took it up.
    base: f32,
    /// The speed the hand let go with, in points per second.
    speed: f32,
    flight: Option<Flight>,
    turn: u64,
    /// Whether a look at the hand is on its way.
    watching: bool,
    width: Cell<f32>,
    /// When somebody last scrolled a list. It hears most wheels without telling this row.
    scrolled: Rc<Cell<Option<Instant>>>,
    /// Where each profile's list is scrolled to.
    places: RefCell<HashMap<At, Rc<Cell<f32>>>>,
}

/// The row on its way back to its place.
struct Flight {
    began: Instant,
    from: f32,
    speed: f32,
}

impl Flight {
    /// How far it still is, as the spring draws it: critically damped.
    fn left(&self) -> f32 {
        let pace = std::f32::consts::TAU / 0.24;
        let passed = self.began.elapsed().as_secs_f32();
        (self.from + (self.speed + pace * self.from) * passed) * (-pace * passed).exp()
    }
}

impl Pager {
    pub fn load(app: &App) -> Self {
        let places: Vec<(Option<String>, f32)> = ui_state::get(app, PLACES).unwrap_or_default();
        let places = places.into_iter().map(|(at, y)| (at.map(Into::into), Rc::new(Cell::new(y))));
        Self {
            hand: Hand::default(),
            heard: (0.0, Instant::now()),
            moved: Live::new([0.0; 2]),
            at: 0,
            beside: None,
            off: 0.0,
            base: 0.0,
            speed: 0.0,
            flight: None,
            turn: 0,
            watching: false,
            width: Cell::new(240.0),
            scrolled: Rc::default(),
            places: RefCell::new(places.collect()),
        }
    }

    fn place(&self, at: &At) -> Rc<Cell<f32>> {
        self.places.borrow_mut().entry(at.clone()).or_default().clone()
    }

    fn now(&self) -> f64 {
        self.heard.0 + self.heard.1.elapsed().as_secs_f64() * 1000.0
    }

    /// Where the row is when this profile's page is in place.
    fn home(&self) -> f32 {
        -(self.at as f32) * self.width.get()
    }

    fn off_now(&self) -> f32 {
        self.flight.as_ref().map_or(self.off, Flight::left)
    }
}

pub fn register(app: &mut App) {
    app.on::<ProfileChanged>(changed);
    app.on::<ProfilesEdited>(|app, _, _| {
        let sidebar = app.get_mut::<Sidebar>();
        sidebar.touch();
        let beside = sidebar.pager.beside.as_ref().map(|(at, _)| at.clone());
        if beside.is_some_and(|at| !t3_profiles::exists(app, &at)) {
            app.get_mut::<Sidebar>().pager.beside = None;
        }
    });
}

/// The key of a profile's list, for scrolling it and finding rows in it.
pub fn list_key(at: &At) -> String {
    match at {
        Some(id) => format!("{}:{id}", state::LIST),
        None => state::LIST.into(),
    }
}

/// The key of the list the person sees.
pub fn here(app: &App) -> String {
    list_key(&t3_profiles::on_sidebar(app))
}

fn save(app: &mut App) {
    if !t3_profiles::has_any(app) {
        return;
    }
    let places = app.get::<Sidebar>().pager.places.borrow().clone();
    let places = places.iter().filter(|(at, _)| t3_profiles::exists(app, at));
    let places: Vec<(Option<String>, f32)> =
        places.map(|(at, y)| (at.as_ref().map(ToString::to_string), y.get())).collect();
    ui_state::set(app, PLACES, &places);
}

/// Follows where a list is scrolled to, without drawing anything again.
pub fn remembers(app: &App, at: &At, list: El) -> El {
    let pager = &app.get::<Sidebar>().pager;
    let (place, scrolled) = (pager.place(at), pager.scrolled.clone());
    list.on_scroll_offset(move |scroll| {
        place.set(scroll.offset[1]);
        if matches!(scroll.source, ScrollSource::Direct | ScrollSource::Momentum) {
            scrolled.set(Some(Instant::now()));
        }
    })
}

/// The pages in sight. `page` draws one; the second argument says that it is the one beside.
pub fn view(app: &App, width: f32, page: impl Fn(&At, bool) -> El) -> El {
    let here = t3_profiles::on_sidebar(app);
    if !t3_profiles::has_any(app) {
        return page(&here, false);
    }
    let pager = &app.get::<Sidebar>().pager;
    if pager.width.replace(width) != width {
        pager.moved.snap([pager.home() - pager.off_now(), 0.0]);
    }
    let slot = |at: &At, place: i32, beside: bool| {
        let key = at.as_ref().map_or("sidebar-page".into(), |id| format!("sidebar-page:{id}"));
        let inside = col().w_full().h_full().child(page(at, beside));
        let slot = el().key(key).absolute(place as f32 * width, 0.0).w(width).h_full();
        slot.child(if beside { inside.inert().a11y_hidden() } else { inside })
    };
    let beside = pager.beside.as_ref().filter(|(at, _)| *at != here);
    let beside = beside.map(|(at, place)| slot(at, *place, true));
    let row = el()
        .key("sidebar-pages")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .live_offset(pager.moved.smooth(SETTLE))
        .child(slot(&here, pager.at, false))
        .children(beside);
    el().w_full().grow(1.0).min_h(0.0).clip_x().child(row)
}

/// The sidebar hears every wheel first: with Shift, or sideways, it goes to another profile.
pub fn wheel(app: &mut App, event: WheelEvent, tx: &mut Tx) -> bool {
    if !t3_profiles::has_any(app)
        || t3_profiles::is_making(app)
        || crate::drag::active(app).is_some()
    {
        return false;
    }
    let pager = &mut app.get_mut::<Sidebar>().pager;
    let turned = event.ticks.filter(|ticks| *ticks != 0.0).or(event.ticks_x);
    let steps = if event.precise { 0.0 } else { turned.unwrap_or(1.0) };
    let at = event.time.map_or_else(|| pager.now(), |time| time * 1000.0);
    pager.heard = (at, Instant::now());
    if let Some(scrolled) = pager.scrolled.get() {
        pager.hand.scrolled(at - scrolled.elapsed().as_secs_f64() * 1000.0);
    }
    let felt = HandEvent {
        x: -event.dx,
        y: -event.dy,
        shift: event.mods.shift,
        steps,
        gliding: event.momentum,
        lifted: event.phase == GesturePhase::Ended && !event.momentum,
        at,
    };
    let before = pager.off_now();
    let fresh = !pager.hand.is_pushing();
    let act = pager.hand.feel(felt);
    if fresh && matches!(act, Act::Pull(_) | Act::Let(..)) {
        // It is taken up where it is, also on its way.
        (pager.off, pager.base, pager.flight) = (before, before, None);
    }
    watch(app);
    match act {
        Act::Scroll => {
            // Shift turned the wheel sideways, and the list goes up and down.
            if event.mods.shift && event.dy == 0.0 && event.dx != 0.0 {
                let (list, mut turned) = (here(app), event);
                turned.dy = event.unrouted_dy.unwrap_or(event.dx);
                (turned.dx, turned.unrouted_dy, turned.mods) = (0.0, None, rune::Mods::NONE);
                tx.forward_wheel_event_to(list, turned);
            }
            false
        }
        act => {
            follow(app, tx, act);
            true
        }
    }
}

/// Looks again when the push may be over, for hands that do not say so.
fn watch(app: &mut App) {
    let pager = &mut app.get_mut::<Sidebar>().pager;
    let Some(ends) = pager.hand.ends_at().filter(|_| !pager.watching) else { return };
    pager.watching = true;
    let wait = (ends - pager.now()).max(0.0) as u64 + 4;
    after(app, Duration::from_millis(wait), |app, tx| {
        let pager = &mut app.get_mut::<Sidebar>().pager;
        pager.watching = false;
        if pager.hand.ends_at().is_some_and(|ends| pager.now() >= ends) {
            let act = pager.hand.rest();
            return follow(app, tx, act);
        }
        tx.live_only();
        watch(app);
    });
}

fn follow(app: &mut App, tx: &mut Tx, act: Act) {
    match act {
        Act::Scroll | Act::Keep => tx.live_only(),
        Act::Pull(by) => pull(app, tx, by),
        Act::Let(way, speed) => {
            let next = if way == 0 { None } else { t3_profiles::beside(app, way) };
            app.get_mut::<Sidebar>().pager.speed = speed * 1000.0;
            match next {
                Some(to) => t3_profiles::go(app, tx, to),
                None => settle(app, tx),
            }
        }
    }
}

/// The row goes with the hand, one page at most. Past an end it gives a little.
fn pull(app: &mut App, tx: &mut Tx, by: f32) {
    let by = app.get::<Sidebar>().pager.base + by;
    let way = if by < 0.0 { -1 } else { 1 };
    let next = t3_profiles::beside(app, way);
    let pager = &mut app.get_mut::<Sidebar>().pager;
    let width = pager.width.get();
    let off = match next {
        Some(_) => by.clamp(-width, width),
        None => way as f32 * width * GIVE * (1.0 - (-by.abs() / width * 2.0).exp()),
    };
    pager.off = off;
    let beside = next.map(|at| (at, pager.at + way));
    let same = pager.beside == beside;
    let (home, moved) = (pager.home(), pager.moved.clone());
    moved.snap([home - off, 0.0]);
    if same {
        return tx.live_only();
    }
    let shown = beside.as_ref().map(|(at, _)| at.clone());
    pager.beside = beside;
    if let Some(at) = shown {
        restore(app, tx, &at);
    }
}

/// A list that comes into sight is where it was left.
fn restore(app: &App, tx: &mut Tx, at: &At) {
    let y = app.get::<Sidebar>().pager.place(at).get();
    tx.scroll_to_instant(list_key(at), 0.0, y);
}

/// Lets the row go to its place, starting as fast as the hand was.
fn settle(app: &mut App, tx: &mut Tx) {
    let pager = &mut app.get_mut::<Sidebar>().pager;
    let speed = std::mem::take(&mut pager.speed);
    let from = pager.off_now();
    pager.off = 0.0;
    pager.flight = Some(Flight { began: Instant::now(), from, speed });
    pager.turn += 1;
    let turn = pager.turn;
    pager.moved.set_with_velocity([pager.home(), 0.0], [-speed, 0.0]);
    tx.animated();
    after(app, SETTLED, move |app, tx| {
        let pager = &mut app.get_mut::<Sidebar>().pager;
        if pager.turn != turn || pager.hand.is_pushing() && pager.off != 0.0 {
            return tx.live_only();
        }
        // At rest only one page is left, in the first place.
        (pager.beside, pager.at, pager.flight, pager.off) = (None, 0, None, 0.0);
        pager.moved.snap([0.0; 2]);
    });
}

/// The new page takes its place beside the old one, and the row moves over to it.
fn changed(app: &mut App, tx: &mut Tx, change: &ProfileChanged) {
    save(app);
    let way = t3_profiles::way(app, &change.from, &change.to);
    let pager = &mut app.get_mut::<Sidebar>().pager;
    let by_hand = pager.beside.as_ref().is_some_and(|(at, _)| *at == change.to);
    (pager.off, pager.flight) = (pager.off_now(), None);
    let old = pager.at;
    let place = match &pager.beside {
        Some((_, place)) if by_hand => *place,
        _ => old + way,
    };
    // From the new page's place, the row is this far off.
    pager.off -= (place - old) as f32 * pager.width.get();
    pager.at = place;
    pager.beside = Some((change.from.clone(), old));
    let sidebar = app.get_mut::<Sidebar>();
    sidebar.cursor = None;
    sidebar.touch();
    if !by_hand {
        restore(app, tx, &change.to);
    }
    settle(app, tx);
}

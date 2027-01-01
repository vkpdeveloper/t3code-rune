//! Where there is no web view yet. Scenes and tests can turn on a stand-in that shows no page: it
//! writes down what it is asked and lets them send what a page would.

use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use rune::{Color, El, NativeView, TextStyle, col, text};

use crate::{Content, Emit, Event, State, Stored, WantsKey, shell_script};

static PRETEND: AtomicBool = AtomicBool::new(false);

/// Makes [`crate::supported`] true with the stand-in. Never call it from the app.
#[doc(hidden)]
pub fn pretend() {
    PRETEND.store(true, Ordering::Relaxed);
}

/// A browser somewhere else, to look at the panel with a real page on Linux.
#[doc(hidden)]
pub trait Behind: Send + Sync {
    fn open(&self, url: &str);
    fn reload(&self);
    fn evaluate(&self, script: &str) -> Option<String>;
    fn picture(&self) -> Option<Vec<u8>>;
    /// Draws the page on `host`.
    fn draw(&self, host: El) -> El;
}

static BEHIND: OnceLock<Box<dyn Behind>> = OnceLock::new();

/// Puts a real page behind the stand-in. Never call it from the app.
#[doc(hidden)]
pub fn pretend_with(behind: impl Behind + 'static) {
    pretend();
    let _ = BEHIND.set(Box::new(behind));
}

/// What a page sends when it opens a window.
#[doc(hidden)]
pub fn pretend_popup() -> Event {
    Event::Popup(crate::Popup::next())
}

pub fn forget_popup(_: u64) {}

pub fn supported() -> bool {
    PRETEND.load(Ordering::Relaxed)
}

pub struct Page {
    emit: Emit,
    asked: RefCell<Vec<String>>,
    /// The addresses opened, and which one it is on.
    visited: RefCell<(Vec<String>, usize)>,
    last_used: Cell<Option<Instant>>,
}

impl Page {
    pub fn new(_: &NativeView, content: Content, emit: Emit) -> Option<Self> {
        if !supported() {
            return None;
        }
        let page = Self {
            emit,
            asked: RefCell::default(),
            visited: RefCell::default(),
            last_used: Cell::new(None),
        };
        match content {
            Content::Framed(framed) => {
                page.ask(shell_script(&framed));
                page.visited.borrow_mut().0.push(framed.url);
            }
            Content::Browser(browser) => page.open(&browser.url),
        }
        Some(page)
    }

    /// A window another page opened. No page goes with it.
    pub fn popup(_: &NativeView, _: u64, emit: Emit) -> Option<Self> {
        supported().then(|| Self {
            emit,
            asked: RefCell::default(),
            visited: RefCell::default(),
            last_used: Cell::new(None),
        })
    }

    fn ask(&self, what: impl Into<String>) {
        self.asked.borrow_mut().push(what.into());
    }

    pub fn asked(&self) -> Vec<String> {
        self.asked.borrow().clone()
    }

    pub fn act(&self, event: Event) {
        self.last_used.set(Some(Instant::now()));
        (self.emit)(event);
    }

    pub fn stand_in(&self, host: El) -> El {
        if let Some(behind) = BEHIND.get() {
            return behind.draw(host);
        }
        let ink = Color::srgb_u8(0x80, 0x80, 0x88);
        let url = self.url().split(['?', '#']).next().unwrap_or_default().to_owned();
        let words = |line: String| text(line).font(TextStyle::new(12.0, 400.0)).color(ink);
        let note = col()
            .w_full()
            .h_full()
            .center()
            .gap(4.0)
            .child(words("Stand-in: a Mac or a Windows PC shows the page here".into()))
            .child(words(url));
        host.border(1.0, ink.alpha(0.5)).child(note)
    }

    pub fn set_dark(&self, _: bool) {}

    pub fn set_wants_key(&self, _: WantsKey) {}

    pub fn run(&self, script: &str) {
        self.ask(script);
    }

    pub fn open(&self, url: &str) {
        self.ask(format!("open {url}"));
        let (visited, at) = &mut *self.visited.borrow_mut();
        visited.truncate(*at + 1);
        visited.push(url.to_owned());
        *at = visited.len() - 1;
        if let Some(behind) = BEHIND.get() {
            behind.open(url);
        }
        self.tell_state(visited, *at);
    }

    fn url(&self) -> String {
        let (visited, at) = &*self.visited.borrow();
        visited.get(*at).cloned().unwrap_or_default()
    }

    fn go_to(&self, find: impl Fn(usize) -> Option<usize>) {
        let (visited, at) = &mut *self.visited.borrow_mut();
        if let Some(next) = find(*at).filter(|next| *next < visited.len()) {
            *at = next;
            self.tell_state(visited, next);
        }
    }

    fn tell_state(&self, visited: &[String], at: usize) {
        (self.emit)(Event::State(State {
            url: visited[at].clone(),
            title: String::new(),
            loading: false,
            can_go_back: at > 0,
            can_go_forward: at + 1 < visited.len(),
        }));
        (self.emit)(Event::Loaded);
    }

    pub fn back(&self) {
        self.ask("back");
        self.go_to(|at| at.checked_sub(1));
    }

    pub fn forward(&self) {
        self.ask("forward");
        self.go_to(|at| Some(at + 1));
    }

    pub fn reload(&self, fresh: bool) {
        self.ask(if fresh { "reload fresh" } else { "reload" });
        if let Some(behind) = BEHIND.get() {
            behind.reload();
            (self.emit)(Event::Loaded);
        }
    }

    pub fn stop(&self) {
        self.ask("stop");
    }

    pub fn find(&self, text: &str, backwards: bool) {
        self.ask(format!("find {text} backwards={backwards}"));
    }

    pub fn set_zoom(&self, zoom: f32) {
        self.ask(format!("zoom {zoom}"));
    }

    pub fn toggle_developer_tools(&self) {
        self.ask("developer tools");
    }

    pub fn clear(&self, what: Stored) {
        self.ask(format!("clear {what:?}"));
    }

    pub fn take_picture(&self, request: std::sync::Arc<str>) {
        self.ask("picture");
        if let Some(behind) = BEHIND.get() {
            (self.emit)(Event::Picture(request, behind.picture()));
        }
    }

    pub fn evaluate(&self, request: std::sync::Arc<str>, script: &str) {
        // The script is the same every time. What it is called with is on the last line.
        let call = script.lines().last().unwrap_or_default();
        self.ask(format!("evaluate {request} {call}"));
        if let Some(behind) = BEHIND.get() {
            (self.emit)(crate::picked(request, behind.evaluate(script)));
        }
    }

    pub fn ask_busy(&self, request: std::sync::Arc<str>) {
        self.ask(format!("evaluate {request}"));
    }

    pub fn is_downloading(&self) -> bool {
        false
    }

    pub fn focus(&self) {
        self.ask("focus");
    }

    pub fn is_focused(&self) -> bool {
        true
    }

    pub fn last_used(&self) -> Option<Instant> {
        self.last_used.get()
    }
}

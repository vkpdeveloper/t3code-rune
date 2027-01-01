//! Web pages inside the window, in the web view the system comes with.
//!
//! ```ignore
//! let view = WebView::new(app, Content::Browser(browser), |app, tx, event| { .. });
//! view.place(el().grow(1.0).w_full(), wants_key)
//! ```
//!
//! The Mac has WKWebView and Windows has WebView2. [`supported`] is false elsewhere, and features
//! keep what they show without it. A [`WebView`] is one page: keep it in the app's state, place it
//! in the tree while it should show, and drop it to end the page. Rune moves, clips, fades and
//! hides it with the element it is placed on, and draws dialogs and menus over it.

// Each system uses a part of it, and the stand-in the least.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

#[cfg(any(target_os = "macos", test))]
mod certificate;
#[cfg(target_os = "macos")]
pub use certificate::{Certificate, clear as forget_certificates};

#[cfg(any(windows, test))]
mod framed;
mod live;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(not(any(target_os = "macos", windows)))]
mod pretend;
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
mod relay;
mod rules;
mod shortcuts;
#[cfg(windows)]
mod win;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use rune::{Color, El, KeyEvent, NativeView, Tx};
use serde_json::{Value, json};
use t3_core::App;

pub use live::{Live, Room};
#[cfg(target_os = "macos")]
use mac as system;
#[cfg(target_os = "macos")]
pub use mac::{clear_profile, keeps_named_profiles, open_in_safari, set_cookies};
#[cfg(not(any(target_os = "macos", windows)))]
use pretend as system;
#[cfg(not(any(target_os = "macos", windows)))]
pub use pretend::{Behind, pretend, pretend_popup, pretend_with};
pub use relay::{Proxy, proxy_handshake, proxy_supported};
pub use shortcuts::app_shortcuts;
#[cfg(windows)]
use win as system;
#[cfg(windows)]
pub use win::{clear_profile, set_cookies, supported as keeps_named_profiles};

/// Whether this computer can show web pages in the app.
pub fn supported() -> bool {
    system::supported()
}

/// Whether it can also hold [`Framed`] pages to their rules, which Windows learns from the first.
pub fn frames_supported() -> bool {
    #[cfg(windows)]
    return system::frames_supported();
    #[cfg(not(windows))]
    supported()
}

pub enum Content {
    Framed(Framed),
    Browser(Browser),
}

/// A page an agent made. It runs in a sandboxed frame without cookies, cannot leave its own
/// address, open windows, or load anything from this machine or its network.
#[derive(Clone, Debug)]
pub struct Framed {
    /// The signed address of the page's file, or about:srcdoc for an offline document.
    pub url: String,
    pub srcdoc: Option<String>,
    pub title: String,
    pub permissions: Permissions,
    /// Set for a tool app: what its document proves itself with before it is heard.
    pub proof: Option<String>,
}

impl Framed {
    /// A file preview has no server URL, scripts, forms or network resources.
    pub fn document(title: String, html: String) -> Self {
        Self {
            url: "about:srcdoc".into(),
            srcdoc: Some(html),
            title,
            permissions: Permissions::default(),
            proof: None,
        }
    }
}

/// What a tool app says it needs. Everything else is refused without asking.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Permissions {
    pub geolocation: bool,
    pub clipboard_write: bool,
}

/// A page the person browses to themselves.
#[derive(Clone)]
pub struct Browser {
    pub proxy: Option<Proxy>,
    pub url: String,
    pub profile: Profile,
}

/// Where a browser page keeps its cookies.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Profile {
    #[default]
    Main,
    /// Kept apart from the others by its id.
    Named(String),
    /// Forgotten when its last page closes.
    Private(String),
}

/// What a profile keeps on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stored {
    /// Sign-ins and the site storage cleared with them.
    Cookies,
    Cache,
}

/// How a cookie limits itself to sites that may send it back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CookieSameSite {
    #[default]
    Unspecified,
    NoRestriction,
    Lax,
    Strict,
}

/// One cookie to write into a profile's jar, as [`set_cookies`] takes it.
#[derive(Clone, PartialEq, Eq)]
pub struct Cookie {
    pub url: String,
    pub name: String,
    pub value: String,
    /// `None` for a host-only cookie. A leading-dot domain widens it to subdomains.
    pub domain: Option<String>,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// Unix seconds, or `None` for a session cookie.
    pub expiration: Option<i64>,
    pub same_site: CookieSameSite,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gone {
    /// The document never proved itself.
    Missing,
    /// It went to another page.
    Navigated,
}

#[derive(Clone, Debug)]
pub enum Event {
    /// JSON a framed page sent.
    Message(String),
    /// A trusted context click in a document. The window supplies the pointer position.
    Selection(String, (f32, f32)),
    /// The page finished loading.
    Loaded,
    /// A tool app's document is no longer the one that was loaded.
    Gone(Gone),
    /// Escape, which the page had no use for.
    Escape,
    /// A key `wants_key` asked for.
    Key(KeyEvent),
    /// The pointer came over the page or left it, which the element under it may not hear.
    Hovered(bool),
    State(State),
    /// A rejected self-signed certificate for a browser navigation.
    #[cfg(target_os = "macos")]
    Untrusted {
        url: String,
        certificate: Certificate,
    },
    Failed {
        url: String,
        message: String,
    },
    /// The page's process ended.
    Crashed,
    /// The page asked for a window without a link to it, or for an address another app opens.
    OpenElsewhere(String),
    /// The page opened another window, which is still linked to it. Show it with
    /// [`WebView::popup`].
    Popup(Popup),
    /// The page closed itself.
    Closed,
    Downloaded(PathBuf),
    DownloadFailed(String),
    /// Whether [`WebView::find`] found anything.
    Found(bool),
    /// The PNG [`WebView::take_picture`] asked for. `None` when the page could not be drawn.
    Picture(Arc<str>, Option<Vec<u8>>),
    /// What [`WebView::adjust`] answered, or what [`WebView::pick`] found: `tag`, `label`, `selector`, `html`, `styles` and `rect`, the
    /// last as left, top, width and height.
    Picked(Arc<str>, Option<Value>),
}

/// A window a page opened, waiting to be shown. It closes if nobody does.
#[derive(Clone, Debug)]
pub struct Popup(Arc<Waiting>);

#[derive(Debug)]
struct Waiting(u64);

impl Popup {
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(Arc::new(Waiting(NEXT.fetch_add(1, Ordering::Relaxed))))
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        system::forget_popup(self.0);
    }
}

/// Sends events to the app from whichever callback they arrive in.
type Emit = Arc<dyn Fn(Event) + Send + Sync>;

/// Whether the app wants a key even while a page has focus.
pub type WantsKey = Rc<dyn Fn(&KeyEvent) -> bool>;

pub struct WebView {
    slot: NativeView,
    page: system::Page,
    zoom: Cell<f32>,
}

impl WebView {
    /// `None` where [`supported`] is false.
    pub fn new(
        app: &App,
        content: Content,
        on: impl Fn(&mut App, &mut Tx, Event) + Send + Sync + 'static,
    ) -> Option<Self> {
        Self::build(app, on, |slot, emit| {
            #[cfg(windows)]
            return system::Page::new(app, slot, content, emit);
            #[cfg(not(windows))]
            system::Page::new(slot, content, emit)
        })
    }

    /// Shows a window that a page opened. The two can still reach each other, which is how a
    /// sign-in reports back. `None` when it was shown before.
    pub fn popup(
        app: &App,
        popup: &Popup,
        on: impl Fn(&mut App, &mut Tx, Event) + Send + Sync + 'static,
    ) -> Option<Self> {
        Self::build(app, on, |slot, emit| system::Page::popup(slot, popup.0.0, emit))
    }

    fn build(
        app: &App,
        on: impl Fn(&mut App, &mut Tx, Event) + Send + Sync + 'static,
        page: impl FnOnce(&NativeView, Emit) -> Option<system::Page>,
    ) -> Option<Self> {
        let handle = app.handle.clone()?;
        let window = app.window().cloned();
        let on = Arc::new(on);
        let emit: Emit = Arc::new(move |event| {
            let (on, window) = (Arc::clone(&on), window.clone());
            handle.update(move |app: &mut App, tx: &mut Tx| {
                app.within(window.as_ref(), |app| on(app, tx, event));
            });
        });
        let slot = NativeView::new();
        let page = page(&slot, emit)?;
        slot.set_occupied(true);
        Some(Self { slot, page, zoom: Cell::new(1.0) })
    }

    /// Shows the page over `host`, which gives it its size. `wants_key` names the keys that go to
    /// the app while the page has focus.
    pub fn place(&self, host: El, dark: bool, wants_key: WantsKey) -> El {
        self.page.set_dark(dark);
        self.page.set_wants_key(wants_key);
        let host = self.page.stand_in(host);
        // Under the window's own drawing, menus and dialogs cover it as they cover everything.
        if NativeView::under_supported() {
            host.native_view_under(&self.slot)
        } else {
            host.native_view(&self.slot)
        }
    }

    /// Tells what is behind a framed page, where that does not show through by itself.
    pub fn set_background(&self, color: Color) {
        #[cfg(windows)]
        self.page.set_background(color);
        #[cfg(not(windows))]
        let _ = color;
    }

    /// Sends a message to a framed page.
    pub fn send(&self, message: &Value) {
        self.page.run(&format!("t3Send({message})"));
    }

    #[cfg(target_os = "macos")]
    pub fn retry(&self, url: &str, certificate: Certificate) {
        self.page.retry(url, certificate);
    }

    pub fn open(&self, url: &str) {
        self.page.open(url);
    }

    pub fn back(&self) {
        self.page.back();
    }

    pub fn forward(&self) {
        self.page.forward();
    }

    /// `fresh` leaves out everything kept from the last load.
    pub fn reload(&self, fresh: bool) {
        self.page.reload(fresh);
    }

    pub fn stop(&self) {
        self.page.stop();
    }

    /// Selects the next match and scrolls to it. Answers with [`Event::Found`].
    pub fn find(&self, text: &str, backwards: bool) {
        self.page.find(text, backwards);
    }

    /// Cheap to call with the zoom it already has.
    pub fn set_zoom(&self, zoom: f32) {
        if self.zoom.replace(zoom) != zoom {
            self.page.set_zoom(zoom);
        }
    }

    /// Opens or closes the page's developer tools, which have a window of their own.
    pub fn toggle_developer_tools(&self) {
        self.page.toggle_developer_tools();
    }

    /// Forgets what the page's profile keeps, for every site.
    pub fn clear(&self, what: Stored) {
        self.page.clear(what);
    }

    /// Answers with [`Event::Picture`].
    pub fn take_picture(&self, request: Arc<str>) {
        self.page.take_picture(request);
    }

    /// Reads presses since the last recorded frame. Returns JSON through the same script
    /// callback as the picker, identified by the recording's request id.
    pub fn recording_input(&self, request: Arc<str>, keys: bool, clicks: bool) {
        let script = include_str!("recording.js");
        let id = json!(&*request);
        self.page.evaluate(request, &format!("{script}({id}, {keys}, {clicks})"));
    }

    pub fn stop_recording_input(&self, request: Arc<str>) {
        // Use the same script context as recording_input. On Windows run() is for framed pages.
        let id = json!(&*request);
        self.page.evaluate(
            request,
            &format!(
                "if (window.__t3RecordingInput?.id === {id}) window.__t3RecordingInput.stop()"
            ),
        );
    }

    /// Finds the element at a point, in the page's own pixels. Answers with [`Event::Picked`].
    pub fn pick(&self, request: Arc<str>, [x, y]: [f32; 2]) {
        let script = include_str!("pick.js").trim_end().trim_end_matches(';');
        self.page.evaluate(request, &format!("({script})({x}, {y})"));
    }

    /// Changes elements of the page by hand, in the page only. `adjust.js` says what can be asked.
    /// Answers with [`Event::Picked`].
    pub fn adjust(&self, request: Arc<str>, question: &Value) {
        let script = include_str!("adjust.js").trim_end().trim_end_matches(';');
        self.page.evaluate(request, &format!("({script})({question})"));
    }

    pub fn is_downloading(&self) -> bool {
        self.page.is_downloading()
    }

    /// Asks whether ending the page would cut off sound or video. Answers with
    /// [`Event::Picked`], whose `busy` tells.
    pub fn ask_busy(&self, request: Arc<str>) {
        self.page.ask_busy(request);
    }

    pub fn focus(&self) {
        self.page.focus();
    }

    pub fn is_focused(&self) -> bool {
        self.page.is_focused()
    }

    /// Whether the person pressed a key or the pointer in the page that recently, and is still in
    /// it. A page cannot fake this, so it is what lets a page open a link.
    pub fn is_in_use(&self) -> bool {
        const RECENT: Duration = Duration::from_secs(5);
        self.is_focused() && self.page.last_used().is_some_and(|at| at.elapsed() < RECENT)
    }

    /// What was asked of the page, in place of a real one.
    #[cfg(not(any(target_os = "macos", windows)))]
    #[doc(hidden)]
    pub fn asked(&self) -> Vec<String> {
        self.page.asked()
    }

    /// Acts as the page would.
    #[cfg(not(any(target_os = "macos", windows)))]
    #[doc(hidden)]
    pub fn act(&self, event: Event) {
        self.page.act(event);
    }
}

/// The document a framed page sits in. It has no script of its own.
const SHELL: &str = "<!doctype html><html><head><meta charset=\"utf-8\">\
<meta name=\"referrer\" content=\"no-referrer\">\
<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'none'; object-src 'none'\">\
<style>html,body{margin:0;height:100%;overflow:hidden;background:transparent}\
iframe{display:block;width:100%;height:100%;border:0;background:transparent}</style>\
</head><body></body></html>";

fn shell_script(page: &Framed) -> String {
    if let Some(html) = &page.srcdoc {
        // Install the policy before any supplied markup. The frame has an opaque origin,
        // and this shell does not forward messages or grant permissions.
        let config = json!({ "title": page.title, "html": html });
        return format!(
            "({})({config})",
            include_str!("document.js").trim_end().trim_end_matches(';')
        );
    }
    let allowed = [
        // A tool app asks the app instead.
        (page.proof.is_none(), "fullscreen"),
        (page.permissions.geolocation, "geolocation"),
        (page.permissions.clipboard_write, "clipboard-write"),
    ];
    let allow: Vec<&str> = allowed.iter().filter(|(on, _)| *on).map(|(_, name)| *name).collect();
    let config = json!({
        "url": page.url, "title": page.title, "allow": allow.join("; "), "proof": page.proof,
    });
    let script = include_str!("shell.js");
    format!("({})({config})", script.trim_end().trim_end_matches(';'))
}

/// A name in the Downloads folder nothing has yet: `report.pdf`, then `report 2.pdf`.
pub fn free_download_path(name: &str) -> Option<PathBuf> {
    let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let folder = PathBuf::from(std::env::var_os(home)?).join("Downloads");
    let name = Path::new(name).file_name()?.to_string_lossy().into_owned();
    let (stem, ending) = match name.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() => (stem.to_owned(), format!(".{ending}")),
        _ => (name.clone(), String::new()),
    };
    let numbered = (2..1000).map(|count| folder.join(format!("{stem} {count}{ending}")));
    std::iter::once(folder.join(&name)).chain(numbered).find(|path| !path.exists())
}

/// `https://host:port/`, the server a page comes from.
fn origin(url: &str) -> Option<String> {
    if url == "about:srcdoc" {
        // The web view needs a base for its own shell. Never borrow the app's origin.
        return Some("https://preview.invalid/".into());
    }
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next().filter(|host| !host.is_empty())?;
    Some(format!("{scheme}://{host}/"))
}

/// What our scripts send.
fn read_note(note: &str) -> Option<(String, Value)> {
    let mut note: Value = serde_json::from_str(note).ok()?;
    Some((note["kind"].as_str()?.to_owned(), note["data"].take()))
}

/// The answer to [`WebView::pick`], from the text its script gave back.
fn picked(request: Arc<str>, answer: Option<String>) -> Event {
    let found = answer.and_then(|text| serde_json::from_str::<Value>(&text).ok());
    Event::Picked(request, found.filter(Value::is_object))
}

fn selected_text(data: &Value) -> Option<&str> {
    let text = data.as_str()?;
    (!text.trim().is_empty() && text.encode_utf16().nth(8000).is_none()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_only_accepts_bounded_text() {
        assert_eq!(selected_text(&json!("sample")), Some("sample"));
        assert_eq!(selected_text(&json!({"text":"ok", "action":"cite"})), None);
        assert_eq!(selected_text(&json!(" ")), None);
        assert!(selected_text(&json!("🌿".repeat(4000))).is_some());
        assert!(selected_text(&json!("🌿".repeat(4001))).is_none());
    }
}

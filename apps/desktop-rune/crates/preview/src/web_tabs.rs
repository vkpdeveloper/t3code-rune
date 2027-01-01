//! Tabs in the system web view. For a thread on another machine only that machine's
//! browser partition can reach its localhost through the preview tunnel.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rune::{El, TextEdit, Tx, el, row};
use serde_json::Value;
use t3_core::{App, EnvironmentId, ThreadRef, WindowKey};
use t3_prefs::{client, t};
use t3_store::{Id, Timestamp};
use t3_thread_find::{Count, find_bar};
use t3_web_view::{
    Content, Event, Live, Popup, Profile, Room, State, Stored, WebView, app_shortcuts,
};

use crate::sessions::{Nav, Session, TabId};
use crate::state::{self, browser, browser_mut};
use crate::stream::Size;
use crate::surface::{PAGE, Placed};
use crate::{adjust, annotate, capture, float, history, toolbar};

/// Each page is a process of its own. The others load again when their tab is picked.
const MOST_RUNNING: usize = 6;
/// How long a page out of sight goes on. Its tab stays, but what was typed in the page is lost.
const KEPT: Duration = Duration::from_secs(10 * 60);
const FIND: &str = "browser-find";

pub struct WebTabs {
    live: Live,
    views: HashMap<TabId, View>,
    proxies: HashMap<EnvironmentId, (t3_port_forward::BrowserProxy, t3_web_view::Proxy)>,
    shown: Option<TabId>,
    /// The window the panel is in. A web view is part of the window it was made in.
    window: Option<WindowKey>,
    find: Find,
    pub own_for_scenes: Option<EnvironmentId>,
}

struct View {
    page: WebView,
    screenshots: HashSet<t3_store::Id>,
    window: Option<WindowKey>,
    /// What it said last. After a page that did not open, this is the one before it.
    last: State,
    /// Only close the server tab after this page actually loads.
    moving: Option<Session>,
    opening: Option<Instant>,
    /// Only a native popup can still talk to the page that opened it.
    opener: Option<TabId>,
    /// Identifies the latest check and its retry. Showing the page cancels both.
    rest: Option<Id>,
}

impl View {
    fn new(page: WebView, window: Option<WindowKey>) -> Self {
        Self {
            page,
            window,
            screenshots: HashSet::new(),
            last: State::default(),
            moving: None,
            opening: None,
            opener: None,
            rest: None,
        }
    }

    fn next_check(&mut self) -> Id {
        let request = t3_store::new_id();
        self.rest = Some(request.clone());
        request
    }
}

#[derive(Default)]
struct Find {
    open: bool,
    query: TextEdit,
    found: Option<bool>,
}

pub enum PictureFor {
    Screenshot,
    Annotation,
}

impl Default for WebTabs {
    fn default() -> Self {
        Self {
            live: Live::new(MOST_RUNNING),
            views: HashMap::new(),
            proxies: HashMap::new(),
            shown: None,
            window: None,
            find: Find::default(),
            own_for_scenes: None,
        }
    }
}

fn primary(app: &App, environment: &str) -> bool {
    let own = t3_backend::connection(app, t3_backend::LOCAL);
    own.is_some_and(|own| own.environment.as_deref() == Some(environment))
        || (environment == t3_backend::LOCAL
            && browser(app).web.own_for_scenes.as_deref() == Some(environment))
}

fn local(app: &App, environment: &str) -> bool {
    browser(app).web.own_for_scenes.as_deref() == Some(environment) || primary(app, environment)
}

pub fn can_move(app: &App, environment: &str) -> bool {
    !primary(app, environment) && usable(app, environment)
}

fn remote(app: &App, environment: &str) -> bool {
    t3_web_view::proxy_supported() && t3_port_forward::can_forward(app, environment)
}

pub fn usable(app: &App, environment: &str) -> bool {
    t3_web_view::supported() && (local(app, environment) || remote(app, environment))
}

/// Each environment gets its own listener. Nothing in the system proxy settings changes.
fn proxy(app: &mut App, environment: &EnvironmentId) -> Option<t3_web_view::Proxy> {
    if !remote(app, environment) {
        return None;
    }
    if let Some((_, proxy)) = browser(app).web.proxies.get(environment) {
        return Some(proxy.clone());
    }
    let password = t3_backend::random_hex::<24>();
    let handshake = t3_web_view::proxy_handshake(app, password.clone());
    let listener = t3_port_forward::browser_proxy(app, environment, handshake)?;
    let proxy =
        t3_web_view::Proxy { port: listener.port(), password, environment: environment.clone() };
    browser_mut(app).web.proxies.insert(environment.clone(), (listener, proxy.clone()));
    Some(proxy)
}

pub fn routes_changed(app: &mut App, tx: &mut Tx) {
    let unavailable: Vec<_> =
        browser(app).web.proxies.keys().filter(|id| !remote(app, id)).cloned().collect();
    for id in unavailable {
        let state = browser_mut(app);
        // Close the sockets as soon as access is lost. A retained tab can open again later.
        if let Some((_, proxy)) = state.web.proxies.remove(&id) {
            proxy.forget();
        }
        for (thread, entry) in &state.threads {
            if thread.environment == id {
                for tab in entry.tabs.visible().filter(|tab| tab.is_own()) {
                    state.web.live.end(&tab.tab_id);
                    state.web.views.remove(&tab.tab_id);
                }
            }
        }
    }
    if browser(app).tab().is_some_and(Session::is_own) {
        state::sync(app, tx);
    }
}

/// Keep the source if the destination cannot load, or the source moves in the meantime.
pub fn move_here(app: &mut App, tx: &mut Tx) {
    let Some((thread, source)) = browser(app).shown.clone().zip(browser(app).tab().cloned()) else {
        return;
    };
    let Some(url) = source.url().and_then(|url| crate::address::normalize(url).ok()) else {
        return;
    };
    if !source.on_server() || !can_move(app, &thread.environment) {
        return;
    }
    let tab = t3_store::new_id();
    let like = Session {
        profile_id: source.profile_id.clone(),
        viewport: source.viewport.clone(),
        color_scheme: source.color_scheme.clone(),
        zoom_factor: source.zoom_factor,
        ..Session::default()
    };
    add(app, &thread, tab.clone(), &url, Some(like));
    state::sync(app, tx);
    if let Some(view) = browser_mut(app).web.views.get_mut(&tab) {
        view.moving = Some(source);
    }
}

/// Opens a new tab, which takes after the one a page opened it from.
pub fn open(app: &mut App, tx: &mut Tx, thread: &ThreadRef, url: &str, opener: Option<Session>) {
    add(app, thread, t3_store::new_id(), url, opener);
    state::sync(app, tx);
}

/// Shows the window a page opened as a tab. The two pages stay linked, so a sign-in in it can
/// report back.
fn open_popup(app: &mut App, tx: &mut Tx, thread: &ThreadRef, popup: &Popup, opener: Session) {
    let (tab, window) = (t3_store::new_id(), browser(app).web.window.clone());
    let hears = hears(thread, &tab);
    let page = app.within(window.as_ref(), |app| WebView::popup(app, popup, hears));
    if let Some(page) = page {
        let mut view = View::new(page, window);
        view.opener = Some(opener.tab_id.clone());
        add(app, thread, tab.clone(), "", Some(opener));
        browser_mut(app).web.views.insert(tab.clone(), view);
        state::sync(app, tx);
        let web = &mut browser_mut(app).web;
        if web.shown.as_ref() != Some(&tab)
            && let Some(view) = web.views.get_mut(&tab)
        {
            let request = view.next_check();
            rest_later(app, tab, request);
        }
    }
}

fn hears(thread: &ThreadRef, tab: &TabId) -> impl Fn(&mut App, &mut Tx, Event) + use<> {
    let (thread, tab) = (thread.clone(), tab.clone());
    move |app, tx, event| hear(app, tx, &thread, &tab, event)
}

fn add(app: &mut App, thread: &ThreadRef, tab: TabId, url: &str, opener: Option<Session>) {
    let settings = client::settings(app);
    let like = opener.unwrap_or_else(|| Session {
        viewport: settings.browser_default_viewport.clone(),
        color_scheme: Some(settings.browser_default_appearance.as_str().into()),
        zoom_factor: Some(settings.browser_default_zoom_factor),
        profile_id: Some(settings.browser_default_profile_id.clone()),
        ..Session::default()
    });
    let session = Session {
        opener_tab_id: Some(like.tab_id.clone()).filter(|tab| !tab.is_empty()),
        tab_id: tab,
        nav_status: Nav::Loading { url: url.into(), title: String::new() },
        can_go_back: false,
        can_go_forward: false,
        updated_at: Timestamp::now().to_iso(),
        ..like
    };
    let entry = browser_mut(app).threads.entry(thread.clone()).or_default();
    entry.tabs.open_own(session);
    entry.blank = false;
}

/// Forgets the page of a closed tab.
pub fn end(app: &mut App, tab: &str) {
    let state = browser_mut(app);
    state.web.live.end(tab);
    state.web.views.remove(tab);
    state.adjusts.remove(tab);
    release_unused(state);
}

fn release_unused(state: &mut state::Browser) {
    state.web.proxies.retain(|environment, (_, proxy)| {
        let used = state.threads.iter().any(|(thread, entry)| {
            &thread.environment == environment && entry.tabs.visible().any(Session::is_own)
        });
        if !used {
            proxy.forget();
        }
        used
    });
}

/// The panel came on screen in the window whose turn it is.
pub fn shown_in(app: &mut App) {
    let window = app.window().cloned();
    browser_mut(app).web.window = window;
}

pub fn is_shown_in_this_window(app: &App) -> bool {
    browser(app).web.window.as_ref() == app.window()
}

impl WebTabs {
    pub fn release_picture(&mut self, tab: &TabId) {
        if self.shown.as_ref() != Some(tab) {
            self.live.leave(tab);
        }
    }
}

pub fn page<'a>(app: &'a App, tab: &TabId) -> Option<&'a WebView> {
    browser(app).web.views.get(tab).map(|view| &view.page)
}

/// The page on screen, when it is one of these.
pub fn shown(app: &App) -> Option<&WebView> {
    let tab = browser(app).tab().filter(|tab| tab.is_own())?;
    let web = &browser(app).web;
    let view = web.views.get(&tab.tab_id)?;
    (view.window == web.window).then_some(&view.page)
}

pub fn stop_recording_input(app: &App, tab: &TabId, request: TabId) {
    if let Some(view) = browser(app).web.views.get(tab) {
        view.page.stop_recording_input(request);
    }
}

/// Starts the page of the tab on screen, unless it runs already.
pub fn settle(app: &mut App) {
    let tab = browser(app).tab().filter(|tab| tab.is_own());
    let wanted = tab.map(|tab| (tab.tab_id.clone(), tab.url().unwrap_or_default().to_owned()));
    let profile = tab.map(|tab| profile(app, tab.profile_id.as_deref())).unwrap_or_default();
    let mut hidden = None;
    let state = browser_mut(app);
    let next = wanted.as_ref().map(|(tab, _)| tab);
    if state.web.shown.as_ref() != next {
        if let Some(old) = state.web.shown.take() {
            if !crate::picture::holds(state, &old) {
                state.web.live.leave(&old);
            }
            if let Some(view) = state.web.views.get_mut(&old) {
                view.screenshots.clear();
                hidden = Some((old, view.next_check()));
            }
        }
        state.web.shown = next.cloned();
        state.web.find = Find::default();
        (state.annotation, state.error_details) = (None, false);
        state.device = Default::default();
    }
    if let Some(view) = next.and_then(|tab| state.web.views.get_mut(tab)) {
        view.rest = None;
    }
    let shown = state.shown.clone();
    if let Some((tab, request)) = hidden {
        rest_later(app, tab, request);
    }
    let (Some((tab, url)), Some(thread)) = (wanted, shown) else {
        return;
    };
    let state = browser_mut(app);
    if let Room::InPlaceOf(other) = state.web.live.enter(&tab, true) {
        state.web.views.remove(other.as_str());
    }
    let window = browser(app).web.window.clone();
    if browser(app).web.views.get(&tab).is_some_and(|view| view.window == window) {
        return;
    }
    let proxy = if local(app, &thread.environment) {
        None
    } else {
        // Failure must never silently send the page to this computer's localhost.
        let Some(proxy) = proxy(app, &thread.environment) else { return };
        Some(proxy)
    };
    let remote = proxy.is_some();
    let content = Content::Browser(t3_web_view::Browser { url, profile, proxy });
    let hears = hears(&thread, &tab);
    let page = app.within(window.as_ref(), |app| WebView::new(app, content, hears));
    if let Some(page) = page {
        let mut view = View::new(page, window);
        if let Some(session) = tab_mut(app) {
            settle_history(session, &view.last);
        }
        if remote {
            let started = Instant::now();
            view.opening = Some(started);
            let id = tab.clone();
            t3_ui::after(app, state::MOVE_TIMEOUT, move |app, tx| {
                expire(app, tx, &thread, &id, started);
            });
        }
        browser_mut(app).web.views.insert(tab, view);
    }
}

/// Ends a page that stays out of sight.
fn rest_later(app: &App, tab: TabId, request: Id) {
    t3_ui::after(app, KEPT, move |app, tx| {
        rest(app, tab, request);
        tx.live_only();
    });
}

fn held(state: &state::Browser, tab: &TabId) -> bool {
    crate::picture::holds(state, tab)
        || state.web.views.values().any(|view| view.opener.as_ref() == Some(tab))
}

fn rest(app: &mut App, tab: TabId, request: Id) {
    let state = browser_mut(app);
    let held = held(state, &tab);
    let Some(view) = state.web.views.get_mut(&tab) else { return };
    if view.rest.as_ref() != Some(&request) {
        return;
    }
    // The page may never answer. Retry even then, ignoring answers from earlier checks.
    let next = view.next_check();
    if !held {
        view.page.ask_busy(next.clone());
    }
    rest_later(app, tab, next);
}

fn expire(app: &mut App, tx: &mut Tx, thread: &ThreadRef, tab: &TabId, started: Instant) {
    let state = browser_mut(app);
    let Some(view) = state.web.views.get(tab) else { return };
    if view.opening != Some(started) {
        return;
    }
    let url = state
        .threads
        .get(thread)
        .and_then(|entry| entry.tabs.get(tab))
        .and_then(Session::url)
        .unwrap_or_default()
        .to_owned();
    view.page.stop();
    hear(app, tx, thread, tab, Event::Failed { url, message: "The request timed out.".into() });
}

fn profile(app: &App, id: Option<&str>) -> Profile {
    match id {
        None | Some("default") => Profile::Main,
        Some(id) if state::is_incognito(app, Some(id)) => Profile::Private(id.into()),
        Some(id) => Profile::Named(id.into()),
    }
}

#[cfg(any(target_os = "macos", windows))]
pub fn clear_profile(
    app: &mut App,
    tx: &mut Tx,
    id: &str,
    remove: bool,
    done: impl Fn(bool) + Send + 'static,
) {
    let profile = profile(app, Some(id));
    if remove && app.try_get::<state::Browser>().is_some() {
        close_profile(browser_mut(app), id);
        state::sync(app, tx);
    }
    #[cfg(windows)]
    t3_web_view::clear_profile(&profile, remove, done);
    #[cfg(target_os = "macos")]
    {
        let Some(handle) = app.handle.clone() else { return done(false) };
        t3_web_view::forget_certificates(profile.clone(), move |ok| {
            handle.update(move |_: &mut App, _: &mut Tx| {
                if ok {
                    t3_web_view::clear_profile(&profile, remove, done);
                } else {
                    done(false);
                }
            });
        });
    }
}

#[cfg(any(target_os = "macos", windows, test))]
fn named_destination(profiles: &[client::BrowserProfile], id: &str) -> bool {
    if matches!(id, "" | "default" | "incognito") {
        return false;
    }
    let mut matches = profiles.iter().filter(|profile| profile.id == id);
    matches.next().is_some_and(|profile| profile.kind == client::BrowserProfileKind::Persistent)
        && matches.next().is_none()
}

/// An unknown local policy or a missing profile must never fall back to the default store.
#[cfg(any(target_os = "macos", windows))]
pub fn can_import(app: &App, id: &str) -> bool {
    if !named_destination(&client::settings(app).browser_profiles, id)
        || !t3_web_view::keeps_named_profiles()
    {
        return false;
    }
    let Some(local) =
        t3_backend::connections(app).find(|c| c.kind == t3_backend::ConnectionKind::Local)
    else {
        return false;
    };
    let Some(env) = local.environment.as_deref() else { return false };
    if !app.environments.contains_key(env) {
        return false;
    }
    let Some(config) = t3_prefs::server::config(app, env) else { return false };
    import_allowed(config.get("managedPolicy"))
}

#[cfg(any(target_os = "macos", windows, test))]
fn import_allowed(policy: Option<&Value>) -> bool {
    let Some(policy) = policy else { return true };
    let Some(policy) = policy.as_object() else { return false };
    let Some(limits) = policy.get("limits") else { return true };
    let Some(limits) = limits.as_object() else { return false };
    limits.get("browserCookieImport").is_none_or(|allowed| allowed == true)
}

/// The browsers installed on this computer that can be imported from, with their profiles.
pub fn import_sources() -> Vec<t3_browser_import::Source> {
    t3_browser_import::installed_sources()
}

/// What an import wrote into a profile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportSummary {
    pub imported: usize,
    pub skipped: usize,
}

/// Reads a source browser's cookies on a background thread (the Keychain prompt and SQLite read can
/// block), then writes them into the profile's jar on the UI thread. `done` hears the outcome.
#[cfg(any(target_os = "macos", windows))]
pub fn import_cookies(
    app: &mut App,
    tx: &mut Tx,
    profile_id: &str,
    source_id: &str,
    source_profile_dir: &str,
    done: impl Fn(&mut App, &mut Tx, Result<ImportSummary, t3_browser_import::ImportError>)
    + Send
    + Sync
    + 'static,
) {
    use t3_browser_import::ImportError::DestinationUnavailable;
    let Some(handle) = app.handle.clone().filter(|_| can_import(app, profile_id)) else {
        return done(app, tx, Err(DestinationUnavailable));
    };
    let window = app.window().cloned();
    let profile_id = profile_id.to_owned();
    let source_id = source_id.to_owned();
    let source_dir = source_profile_dir.to_owned();
    let done = std::sync::Arc::new(done);
    std::thread::spawn(move || {
        let outcome = t3_browser_import::import(&source_id, &source_dir);
        let inject_handle = handle.clone();
        handle.update(move |app: &mut App, tx: &mut Tx| {
            // A system prompt can outlive the initiating window or a change in policy.
            let open = app.within(window.as_ref(), |app| app.window() == window.as_ref());
            if !open || !can_import(app, &profile_id) {
                return (*done)(app, tx, Err(DestinationUnavailable));
            }
            let profile = Profile::Named(profile_id);
            let read = match outcome {
                Ok(read) => read,
                Err(error) => return (*done)(app, tx, Err(error)),
            };
            let total = read.undecryptable + read.cookies.len();
            let cookies: Vec<t3_web_view::Cookie> =
                read.cookies.into_iter().map(to_web_cookie).collect();
            let done = std::sync::Arc::clone(&done);
            t3_web_view::set_cookies(&profile, cookies, move |imported| {
                let done = std::sync::Arc::clone(&done);
                inject_handle.update(move |app: &mut App, tx: &mut Tx| {
                    let skipped = total.saturating_sub(imported);
                    (*done)(app, tx, Ok(ImportSummary { imported, skipped }));
                });
            });
        });
    });
}

#[cfg(any(target_os = "macos", windows))]
fn to_web_cookie(cookie: t3_browser_import::ImportedCookie) -> t3_web_view::Cookie {
    use t3_browser_import::SameSite;
    use t3_web_view::CookieSameSite;
    t3_web_view::Cookie {
        url: cookie.url,
        name: cookie.name,
        value: cookie.value,
        domain: cookie.domain,
        path: cookie.path,
        secure: cookie.secure,
        http_only: cookie.http_only,
        expiration: cookie.expiration,
        same_site: match cookie.same_site {
            SameSite::Unspecified => CookieSameSite::Unspecified,
            SameSite::NoRestriction => CookieSameSite::NoRestriction,
            SameSite::Lax => CookieSameSite::Lax,
            SameSite::Strict => CookieSameSite::Strict,
        },
    }
}

#[cfg(any(target_os = "macos", windows, test))]
fn close_profile(browser: &mut state::Browser, id: &str) {
    for thread in browser.threads.values_mut() {
        let tabs: Vec<_> = thread
            .tabs
            .visible()
            .filter(|tab| tab.is_own() && tab.profile_id.as_deref() == Some(id))
            .map(|tab| tab.tab_id.clone())
            .collect();
        for tab in tabs {
            thread.tabs.remove(&tab);
            browser.web.live.end(&tab);
            browser.web.views.remove(&tab);
        }
    }
    release_unused(browser);
}

fn hear(app: &mut App, tx: &mut Tx, thread: &ThreadRef, tab: &TabId, event: Event) {
    let browser = browser_mut(app);
    let session = browser.threads.get_mut(thread).and_then(|entry| entry.tabs.own_mut(tab));
    let (Some(session), Some(view)) = (session, browser.web.views.get_mut(tab)) else {
        return;
    };
    match event {
        Event::State(now) => {
            view.last = now.clone();
            let before = session.nav_status.clone();
            if now.loading {
                session.nav_status = Nav::Loading { url: now.url, title: now.title };
            } else if !matches!(before, Nav::LoadFailed { .. }) {
                session.nav_status = Nav::Success { url: now.url, title: now.title };
            }
            settle_history(session, &view.last);
            let url = session.url().unwrap_or_default().to_owned();
            let arrived = matches!(session.nav_status, Nav::Success { .. });
            if arrived && session.nav_status != before {
                remember(app, thread, tab);
            }
            if arrived {
                adjust::page_changed(app, tab, &url, false);
            }
            state::sync(app, tx);
        }
        Event::Loaded => {
            view.opening = None;
            let url = session.url().unwrap_or_default().to_owned();
            // On Windows a failed navigation can report loading=false before the error.
            if let Some(source) = view.moving.take()
                && state::browser(app).shown.as_ref() == Some(thread)
                && state::browser(app).tab().is_some_and(|active| active.tab_id == *tab)
                && state::browser(app).thread().and_then(|entry| entry.tabs.get(&source.tab_id))
                    == Some(&source)
            {
                state::close(app, tx, &source.tab_id);
            }
            adjust::page_changed(app, tab, &url, true);
        }
        #[cfg(target_os = "macos")]
        Event::Untrusted { url, certificate } => {
            check_certificate(app, thread.clone(), tab.clone(), url, certificate, false);
        }
        Event::Failed { url, message } => {
            view.opening = None;
            view.moving = None;
            session.nav_status = failure(url, message);
            settle_history(session, &view.last);
            state::sync(app, tx);
        }
        Event::Crashed => {
            view.opening = None;
            view.moving = None;
            session.nav_status = failure(view.last.url.clone(), "The page stopped working".into());
            state::sync(app, tx);
        }
        Event::OpenElsewhere(url) => {
            if url.starts_with("http:") || url.starts_with("https:") {
                let opener = session.clone();
                open(app, tx, thread, &url, Some(opener));
            } else if view.page.is_in_use() {
                // A page's script can press its own links, and must not start another app.
                t3_ui::open_link(app, tx, &url);
            }
        }
        Event::Popup(popup) => {
            let opener = session.clone();
            open_popup(app, tx, thread, &popup, opener);
        }
        // As in a browser, a page can only close a tab that another page opened.
        Event::Closed if session.opener_tab_id.is_none() => {}
        Event::Closed => {
            browser.threads.entry(thread.clone()).or_default().tabs.remove(tab);
            end(app, tab);
            state::sync(app, tx);
        }
        Event::Downloaded(path) => capture::downloaded(app, tx, thread.clone(), path),
        Event::DownloadFailed(name) => {
            state::failed(app, tx, "Could not download file", &name);
        }
        Event::Picture(request, png) if request.starts_with("recording-") => {
            if let Some(recording) = &mut browser.recording {
                recording.picture(&request, png);
            }
            tx.live_only();
        }
        Event::Picked(request, input) if request.starts_with("recording-") => {
            if let (Some(recording), Some(input)) = (&browser.recording, input) {
                recording.input(&request, &input);
            }
            tx.live_only();
        }
        Event::Found(found) => {
            let find = &mut browser.web.find;
            find.found = (!find.query.text.is_empty()).then_some(found);
        }
        Event::Picture(request, png) if request.starts_with("preview-") => {
            crate::picture::received(app, &request, png);
            tx.live_only();
        }
        Event::Picture(request, png) if adjust::is_handing(&browser.adjusts, tab, &request) => {
            adjust::hand_over(app, tx, tab, png.map(Into::into));
        }
        Event::Picture(request, png) => {
            if browser.shown.as_ref() != Some(thread) || browser.web.shown.as_ref() != Some(tab) {
                return;
            }
            let png = png.map(Into::into);
            if view.screenshots.remove(&request) {
                capture::save_screenshot(app, tx, thread.clone(), tab.clone(), png);
            } else if let Some(mark) = &mut browser.annotation
                && mark.request.as_ref() == Some(&request)
            {
                mark.request = None;
                annotate::pictured(app, tx, png);
            }
        }
        Event::Picked(request, answer) if view.rest.as_ref() == Some(&request) => {
            if answer.is_some_and(|answer| answer["busy"] == false)
                && !view.page.is_downloading()
                && !held(browser, tab)
            {
                browser.web.live.end(tab);
                browser.web.views.remove(tab);
            }
            tx.live_only();
        }
        Event::Picked(request, found) => {
            if adjust::heard(app, tx, tab, &request, found.as_ref()) {
                return;
            }
            let browser = browser_mut(app);
            if browser.shown.as_ref() == Some(thread) && browser.web.shown.as_ref() == Some(tab) {
                annotate::picked(app, tx, &request, found.as_ref());
            }
        }
        Event::Key(event) => {
            if let Some(on_key) = app.on_key {
                on_key(app, &event, tx);
            }
        }
        Event::Selection(..)
        | Event::Message(_)
        | Event::Gone(_)
        | Event::Escape
        | Event::Hovered(_) => tx.live_only(),
    }
}

/// A page that did not open is not in the web view's history: back means the one before it.
fn settle_history(session: &mut Session, last: &State) {
    let failed = matches!(session.nav_status, Nav::LoadFailed { .. });
    let covers = failed && !last.url.is_empty() && session.url() != Some(&last.url);
    session.can_go_back = last.can_go_back || covers;
    session.can_go_forward = last.can_go_forward;
}

fn failure(url: String, message: String) -> Nav {
    let description = message.trim_end_matches('.').to_owned();
    Nav::LoadFailed { url, title: String::new(), code: 0, description, download: None }
}

fn remember(app: &mut App, thread: &ThreadRef, tab: &TabId) {
    let session = browser(app).threads.get(thread).and_then(|entry| entry.tabs.get(tab));
    let Some((session, url)) = session.and_then(|session| Some((session, session.url()?))) else {
        return;
    };
    if !state::is_incognito(app, session.profile_id.as_deref()) {
        let (url, title) = (url.to_owned(), session.title().map(str::to_owned));
        history::visit(app, thread, &url, title);
    }
}

/// The tab on screen, when it is one of these.
pub fn tab_mut(app: &mut App) -> Option<&mut Session> {
    let tab = browser(app).tab()?.tab_id.clone();
    let browser = browser_mut(app);
    browser.threads.get_mut(browser.shown.as_ref()?)?.tabs.own_mut(&tab)
}

/// Draws the page, in its device's size when it has one.
pub fn view(app: &App, tab: &Session) -> El {
    let area = el()
        .key(PAGE)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .shrink()
        .clip_rounded(0.0)
        .fill(app.colors.canvas)
        .on_layout_tx(|app: &mut App, [_, _, width, height], tx| {
            state::measured(app, [width, height], tx.scale());
        });
    let (Some(page), Some(size)) = (shown(app), page_size(app)) else {
        return area;
    };
    let placed = Placed::new(browser(app).room, &tab.viewport, size);
    page.set_zoom(placed.scale(size)[0]);
    let host = el().key(tab.tab_id.to_string());
    let host = match toolbar::size(&tab.viewport) {
        None => host.absolute(0.0, 0.0).w_full().h_full(),
        Some(_) => host.absolute(placed.x, placed.y).size(placed.width, placed.height),
    };
    let dark = match tab.color_scheme.as_deref() {
        Some("light") => false,
        Some("dark") => true,
        _ => app.colors.is_dark(),
    };
    let marking = browser(app).annotation.as_ref();
    area.child(page.place(host, dark, app_shortcuts(app)))
        .children(marking.map(|it| annotate::overlay(app, it, placed, size)))
        .children(find_view(app))
}

/// How large the page thinks it is, once the panel has a size.
pub fn page_size(app: &App) -> Option<Size> {
    let tab = browser(app).tab().filter(|tab| tab.is_own())?;
    let browser = browser(app);
    let floats = browser.float().map(|_| browser.panel_room.unwrap_or(float::USUAL_ROOM));
    let room = floats.unwrap_or(browser.room);
    let [width, height] =
        toolbar::size(&tab.viewport).map_or(room, |size| size.map(|side| side as f32));
    let zoom = tab.zoom_factor.unwrap_or(1.0) as f32;
    let has_room = room.iter().all(|side| *side >= 1.0);
    has_room.then_some(Size { width: width / zoom, height: height / zoom })
}

/// Whether there is a page on screen to take a picture of.
pub fn is_drawn(app: &App) -> bool {
    let failed = |tab: &Session| matches!(tab.nav_status, Nav::LoadFailed { .. });
    shown(app).is_some() && !browser(app).tab().is_some_and(failed)
}

pub fn go_through_history(app: &mut App, tx: &mut Tx, delta: i32) {
    let failed = browser(app).tab().and_then(|tab| match &tab.nav_status {
        Nav::LoadFailed { url, .. } => Some((tab.tab_id.clone(), url.clone())),
        _ => None,
    });
    if let Some((tab, url)) = failed.filter(|_| delta < 0)
        && let Some(last) = browser(app).web.views.get(&tab).map(|view| view.last.clone())
        && last.url != url
        && let Some(session) = tab_mut(app)
    {
        session.nav_status = Nav::Success { url: last.url.clone(), title: last.title.clone() };
        settle_history(session, &last);
        return state::sync(app, tx);
    }
    if let Some(page) = shown(app) {
        if delta < 0 { page.back() } else { page.forward() }
    }
}

#[cfg(target_os = "macos")]
fn current_certificate_tab(
    app: &App,
    thread: &ThreadRef,
    tab: &TabId,
    url: &str,
    certificate: &t3_web_view::Certificate,
) -> bool {
    browser(app).shown.as_ref() == Some(thread)
        && browser(app).tab().is_some_and(|session| {
            session.tab_id == *tab
                && session.url() == Some(url)
                && certificate.matches(&profile(app, session.profile_id.as_deref()), url)
        })
        && is_shown_in_this_window(app)
        && shown(app).is_some()
}

#[cfg(target_os = "macos")]
fn check_certificate(
    app: &App,
    thread: ThreadRef,
    tab: TabId,
    url: String,
    certificate: t3_web_view::Certificate,
    remember: bool,
) {
    let Some(handle) = app.handle.clone() else { return };
    let window = app.window().cloned();
    // The Keychain can ask for a password. WebKit already cancelled the original load.
    std::thread::spawn(move || {
        let result =
            if remember { certificate.remember().map(|()| true) } else { certificate.approved() };
        handle.update(move |app: &mut App, tx: &mut Tx| {
            app.within(window.as_ref(), |app| {
                if !current_certificate_tab(app, &thread, &tab, &url, &certificate) {
                    return;
                }
                let Some(page) = shown(app) else { return };
                match result {
                    Ok(true) => page.retry(&url, certificate),
                    Ok(false) => offer_certificate(app, tx, thread, tab, url, certificate),
                    Err(_) => {
                        let error =
                            t(app, "Could not access certificate approvals in Keychain.", &[]);
                        if let Some(session) = tab_mut(app) {
                            session.nav_status = failure(url, error);
                            state::sync(app, tx);
                        }
                    }
                }
            });
        });
    });
}

#[cfg(target_os = "macos")]
fn offer_certificate(
    app: &mut App,
    tx: &mut Tx,
    thread: ThreadRef,
    tab: TabId,
    url: String,
    certificate: t3_web_view::Certificate,
) {
    let reason = t(app, "No trusted authority issued this certificate.", &[]);
    if let Some(session) = tab_mut(app) {
        session.nav_status = failure(url.clone(), reason.clone());
        state::sync(app, tx);
    }
    if t3_ui::is_confirming(app) {
        return;
    }
    let title = t(app, "Untrusted certificate", &[]);
    let fingerprint = certificate
        .fingerprint()
        .as_bytes()
        .chunks(8)
        .filter_map(|bytes| std::str::from_utf8(bytes).ok())
        .collect::<Vec<_>>()
        .join(" ");
    let words = t(
        app,
        "Trust it only if you know it belongs to this site. Clearing this browser profile’s cookies forgets it.",
        &[],
    );
    let body =
        format!("{}\n{}\n\nSHA-256\n{}\n\n{}", certificate.origin(), reason, fingerprint, words);
    let question = t3_ui::Confirm::new(title)
        .unasked()
        .body(body)
        .action(t(app, "Trust and Remember", &[]))
        .cancel_label(t(app, "Cancel", &[]))
        .on_confirm(move |app, _| {
            if current_certificate_tab(app, &thread, &tab, &url, &certificate) {
                check_certificate(
                    app,
                    thread.clone(),
                    tab.clone(),
                    url.clone(),
                    certificate.clone(),
                    true,
                );
            }
        });
    t3_ui::confirm(app, tx, question);
}

pub fn go(app: &mut App, url: &str) {
    // Navigating elsewhere during a move does not complete the original transfer.
    let web = &mut browser_mut(app).web;
    if let Some(view) = web.shown.as_ref().and_then(|id| web.views.get_mut(id)) {
        view.moving = None;
        view.opening = None;
    }
    if let Some(page) = shown(app) {
        page.open(url);
        page.focus();
    }
    if let Some(tab) = tab_mut(app) {
        tab.nav_status = Nav::Loading { url: url.into(), title: String::new() };
    }
}

pub fn reload(app: &mut App, fresh: bool) {
    let Some(page) = shown(app) else {
        return;
    };
    // The page before it is the one the web view would load again.
    match browser(app).tab().map(|tab| &tab.nav_status) {
        Some(Nav::LoadFailed { url, .. }) => page.open(url),
        _ => page.reload(fresh),
    }
}

/// Does what `preview.adjust` does on the server, if the tab on screen is one of these.
pub fn adjust(app: &mut App, change: &Value) -> bool {
    match change["clear"].as_str().zip(shown(app)) {
        Some(("cookies", page)) => {
            #[cfg(target_os = "macos")]
            if let (Some(tab), Some(handle)) = (browser(app).tab(), app.handle.clone()) {
                t3_web_view::forget_certificates(
                    profile(app, tab.profile_id.as_deref()),
                    move |ok| {
                        if !ok {
                            handle.update(|app: &mut App, tx: &mut Tx| {
                                let error = t(
                                    app,
                                    "Could not clear certificate approvals in Keychain.",
                                    &[],
                                );
                                t3_ui::toast(app, tx, t3_ui::Toast::error(error));
                            });
                        }
                    },
                );
            }
            page.clear(Stored::Cookies);
        }
        Some((_, page)) => page.clear(Stored::Cache),
        None => {}
    }
    let Some(tab) = tab_mut(app) else {
        return false;
    };
    if let Some(scheme) = change["colorScheme"].as_str() {
        tab.color_scheme = Some(scheme.into());
    }
    tab.zoom_factor = change["zoomFactor"].as_f64().or(tab.zoom_factor);
    true
}

pub fn take_picture(app: &mut App, purpose: PictureFor) {
    let browser = browser_mut(app);
    let web = &mut browser.web;
    let Some(view) = web.shown.as_ref().and_then(|tab| web.views.get_mut(tab)) else { return };
    let request = t3_store::new_id();
    match purpose {
        PictureFor::Screenshot => {
            view.screenshots.insert(request.clone());
        }
        PictureFor::Annotation => {
            let Some(mark) = &mut browser.annotation else { return };
            mark.request = Some(request.clone());
        }
    }
    view.page.take_picture(request);
}

pub fn open_find(app: &mut App, tx: &mut Tx) {
    if is_drawn(app) {
        browser_mut(app).web.find.open = true;
        tx.focus_when_shown(format!("{FIND}-field"), false);
    }
}

pub fn find_for(app: &mut App, tx: &mut Tx, query: &str) {
    open_find(app, tx);
    browser_mut(app).web.find.query = TextEdit::new(query);
    find(app, false);
}

pub fn found(app: &App) -> Option<bool> {
    browser(app).web.find.found
}

fn find(app: &mut App, backwards: bool) {
    let query = browser(app).web.find.query.text.clone();
    if query.is_empty() {
        browser_mut(app).web.find.found = None;
    } else if let Some(page) = shown(app) {
        page.find(&query, backwards);
    }
}

pub fn close_find(app: &mut App) {
    browser_mut(app).web.find = Find::default();
    if let Some(page) = shown(app) {
        page.focus();
    }
}

/// Over the top right corner of the page.
fn find_view(app: &App) -> Option<El> {
    let state = Some(&browser(app).web.find).filter(|find| find.open)?;
    let count = match state.found {
        None => Count::Idle,
        Some(true) => Count::Found,
        Some(false) => Count::Matches { active: 0, total: 0 },
    };
    let bar = find_bar(FIND, t(app, "Find in page", &[]), &state.query)
        .on_edit(|app| &mut browser_mut(app).web.find.query)
        .on_change(|app, _| find(app, false))
        .on_step(|app, _, delta| find(app, delta < 0))
        .on_close(|app, _| close_find(app))
        .count(count)
        .build(app);
    let bar = el().grow(1.0).shrink().max_w(320.0).child(bar);
    let place = row().key("browser-find-place").justify_end().child(bar);
    Some(place.pin(Some(12.0), Some(8.0), Some(12.0), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn moving_needs_a_route_and_a_failed_load_keeps_the_source() {
        let mut app = App::default();
        let host =
            rune::App::new(rune::AppSpec::new("test", (320.0, 240.0), App::default, |_, _| el()));
        app.handle = Some(host.handle());
        app.insert(state::Browser::default());
        t3_web_view::pretend();
        let thread = ThreadRef { environment: "elsewhere".into(), thread: "one".into() };
        let url = "http://localhost:3000/start";
        let server = Session {
            tab_id: "server-tab".into(),
            runtime: Some("server".into()),
            nav_status: Nav::Success { url: url.into(), title: "Shop".into() },
            zoom_factor: Some(1.25),
            ..Session::default()
        };
        let state = browser_mut(&mut app);
        state.shown = Some(thread.clone());
        let tabs = &mut state.threads.entry(thread.clone()).or_default().tabs;
        tabs.answered(&serde_json::json!(server), true);
        let mut tx = Tx::default();
        move_here(&mut app, &mut tx);
        assert_eq!(browser(&app).tab(), Some(&server));
        assert!(shown(&app).is_none());

        crate::scene::own(&mut app, thread.environment.clone());
        move_here(&mut app, &mut tx);
        let destination = browser(&app).tab().unwrap();
        assert!(destination.is_own());
        assert_eq!(destination.zoom_factor, server.zoom_factor);
        assert_eq!(shown(&app).unwrap().asked(), [format!("open {url}")]);
        let id = destination.tab_id.clone();
        let started = Instant::now();
        browser_mut(&mut app).web.views.get_mut(&id).unwrap().opening = Some(started);
        expire(&mut app, &mut tx, &thread, &id, started - std::time::Duration::from_secs(1));
        assert!(browser(&app).web.views[&id].moving.is_some());
        expire(&mut app, &mut tx, &thread, &id, started);
        assert!(matches!(&browser(&app).tab().unwrap().nav_status,
            Nav::LoadFailed { description, .. } if description == "The request timed out"));
        hear(&mut app, &mut tx, &thread, &id, Event::Loaded);
        let state = browser(&app);
        assert!(state.web.views[&id].moving.is_none());
        assert!(state.thread().unwrap().tabs.visible().any(|tab| tab == &server));
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn a_late_picture_cannot_fill_a_new_annotation_or_follow_a_thread_switch() {
        let mut app = App::default();
        let host =
            rune::App::new(rune::AppSpec::new("test", (320.0, 240.0), App::default, |_, _| el()));
        app.handle = Some(host.handle());
        app.insert(state::Browser::default());
        t3_web_view::pretend();
        let thread = ThreadRef { environment: "local".into(), thread: "one".into() };
        crate::scene::own(&mut app, thread.environment.clone());
        let tab: TabId = "page".into();
        let browser = browser_mut(&mut app);
        browser.shown = Some(thread.clone());
        browser
            .threads
            .entry(thread.clone())
            .or_default()
            .tabs
            .open_own(Session { tab_id: tab.clone(), ..Default::default() });
        settle(&mut app);
        let mut tx = Tx::default();
        let mark = |app: &mut App| {
            browser_mut(app).annotation = Some(annotate::Annotation::default());
            take_picture(app, PictureFor::Annotation);
            state::browser(app).annotation.as_ref().unwrap().request.clone().unwrap()
        };
        let old = mark(&mut app);
        take_picture(&mut app, PictureFor::Screenshot);
        let new = mark(&mut app);
        hear(&mut app, &mut tx, &thread, &tab, Event::Picture(old, None));
        assert_eq!(state::browser(&app).annotation.as_ref().unwrap().request, Some(new));
        assert_eq!(state::browser(&app).web.views[&tab].screenshots.len(), 1);
        browser_mut(&mut app).shown = None;
        settle(&mut app);
        assert!(state::browser(&app).web.views[&tab].screenshots.is_empty());
        assert!(state::browser(&app).annotation.is_none());
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn a_popup_is_a_tab_that_gives_way_to_its_page_when_it_closes_itself() {
        let mut app = App::default();
        let host =
            rune::App::new(rune::AppSpec::new("test", (320.0, 240.0), App::default, |_, _| el()));
        app.handle = Some(host.handle());
        app.insert(state::Browser::default());
        t3_web_view::pretend();
        let thread = ThreadRef { environment: "local".into(), thread: "one".into() };
        crate::scene::own(&mut app, thread.environment.clone());
        let (page, mut tx): (TabId, _) = ("page".into(), Tx::default());
        browser_mut(&mut app).shown = Some(thread.clone());
        let own = |tab: &TabId, profile: &str| Session {
            tab_id: tab.clone(),
            profile_id: Some(profile.into()),
            ..Default::default()
        };
        let entry = browser_mut(&mut app).threads.entry(thread.clone()).or_default();
        entry.tabs.open_own(own(&"other".into(), "default"));
        entry.tabs.open_own(own(&page, "work"));
        settle(&mut app);
        hear(&mut app, &mut tx, &thread, &page, t3_web_view::pretend_popup());
        let popup = browser(&app).tab().unwrap().clone();
        assert_eq!(popup.opener_tab_id.as_ref(), Some(&page));
        assert_eq!(popup.profile_id.as_deref(), Some("work"));
        // Loading an address would cut the link to the page that opened it.
        assert!(shown(&app).unwrap().asked().is_empty());
        let timer = browser(&app).web.views[&page].rest.clone().unwrap();
        let before = browser(&app).web.views[&page].page.asked();
        rest(&mut app, page.clone(), timer);
        assert_eq!(
            browser(&app).web.views[&page].page.asked(),
            before,
            "the popup still needs its opener"
        );
        hear(&mut app, &mut tx, &thread, &popup.tab_id, Event::Closed);
        assert_eq!(browser(&app).tab().map(|tab| &tab.tab_id), Some(&page));
        assert!(!browser(&app).web.views.contains_key(&popup.tab_id));

        // The native window can arrive after the panel has closed.
        browser_mut(&mut app).shown = None;
        settle(&mut app);
        hear(&mut app, &mut tx, &thread, &page, t3_web_view::pretend_popup());
        let state = browser(&app);
        let popup = &state.threads[&thread].tabs.active().unwrap().tab_id;
        assert!(state.web.views[popup].rest.is_some());
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn a_page_out_of_sight_ends_unless_it_is_busy_and_its_tab_loads_it_again() {
        let mut app = App::default();
        let host =
            rune::App::new(rune::AppSpec::new("test", (320.0, 240.0), App::default, |_, _| el()));
        app.handle = Some(host.handle());
        app.insert(state::Browser::default());
        t3_web_view::pretend();
        let thread = ThreadRef { environment: "local".into(), thread: "one".into() };
        crate::scene::own(&mut app, thread.environment.clone());
        let (tab, mut tx): (TabId, _) = ("page".into(), Tx::default());
        let nav_status = Nav::Success { url: "http://localhost:3000/".into(), title: "".into() };
        let session = Session { tab_id: tab.clone(), nav_status, ..Default::default() };
        let state = browser_mut(&mut app);
        state.shown = Some(thread.clone());
        state.threads.entry(thread.clone()).or_default().tabs.open_own(session);
        settle(&mut app);
        let show = |app: &mut App, thread: Option<&ThreadRef>| {
            browser_mut(app).shown = thread.cloned();
            settle(app);
            browser(app).web.views[&tab].rest.clone()
        };
        let asked = |app: &App| page(app, &tab).unwrap().asked().len();
        let check = |app: &mut App, timer| {
            rest(app, tab.clone(), timer);
            let asked = page(app, &tab).unwrap().asked();
            Id::from(asked.last().unwrap().strip_prefix("evaluate ").unwrap())
        };
        let answer = |app: &mut App, tx: &mut Tx, request: Id, busy: bool| {
            let answer = Some(serde_json::json!({ "busy": busy }));
            hear(app, tx, &thread, &tab, Event::Picked(request, answer));
            browser(app).web.views.contains_key(&tab)
        };

        let session = tab_mut(&mut app).unwrap();
        session.can_go_back = true;
        session.can_go_forward = true;
        let early = show(&mut app, None).unwrap();
        assert_eq!(show(&mut app, Some(&thread)), None);
        let before = asked(&app);
        rest(&mut app, tab.clone(), early);
        assert_eq!(asked(&app), before, "it came back in time");

        let hidden = show(&mut app, None).unwrap();
        let old = check(&mut app, hidden);
        show(&mut app, Some(&thread));
        let hidden = show(&mut app, None).unwrap();
        assert!(answer(&mut app, &mut tx, old, false), "it just went out of sight again");
        let busy = check(&mut app, hidden);
        assert!(answer(&mut app, &mut tx, busy.clone(), true), "it plays something");
        let failed = check(&mut app, busy);
        hear(&mut app, &mut tx, &thread, &tab, Event::Picked(failed.clone(), None));
        assert!(page(&app, &tab).is_some(), "a failed script cannot confirm the page is idle");
        let slow = check(&mut app, failed);
        let current = check(&mut app, slow.clone());
        assert!(answer(&mut app, &mut tx, slow, false), "a newer check is pending");
        assert!(!answer(&mut app, &mut tx, current, false));
        assert_eq!(show(&mut app, Some(&thread)), None);
        assert_eq!(shown(&app).unwrap().asked(), ["open http://localhost:3000/"]);
        let session = browser(&app).tab().unwrap();
        assert!(!session.can_go_back && !session.can_go_forward);
    }

    #[test]
    fn policy_blocks_disabled_or_malformed_import_permissions() {
        use serde_json::json;
        assert!(import_allowed(None));
        assert!(import_allowed(Some(&json!({"limits": {}}))));
        assert!(import_allowed(Some(&json!({"limits": {"browserCookieImport": true}}))));
        for denied in [json!(false), json!("true"), Value::Null] {
            assert!(!import_allowed(Some(&json!({"limits": {"browserCookieImport": denied}}))));
        }
        assert!(!import_allowed(Some(&json!({"limits": []}))));
        assert!(!import_allowed(Some(&Value::Null)));
    }

    #[test]
    fn import_requires_one_existing_named_persistent_profile() {
        use client::{BrowserProfile, BrowserProfileKind};
        let mut work = BrowserProfile { id: "work".into(), ..Default::default() };
        assert!(named_destination(std::slice::from_ref(&work), "work"));
        assert!(!named_destination(&[], "work"));
        assert!(!named_destination(&[work.clone(), work.clone()], "work"));
        work.kind = BrowserProfileKind::Incognito;
        assert!(!named_destination(&[work], "work"));
        for id in ["", "default", "incognito"] {
            let reserved = BrowserProfile { id: id.into(), ..Default::default() };
            assert!(!named_destination(&[reserved], id));
        }
    }

    #[test]
    fn removing_a_profile_closes_its_tabs_even_in_hidden_threads() {
        let mut browser = state::Browser::default();
        for id in ["one", "two"] {
            let thread = ThreadRef { environment: "local".into(), thread: id.into() };
            let tabs = &mut browser.threads.entry(thread).or_default().tabs;
            for profile in ["keep", "remove"] {
                tabs.open_own(Session {
                    tab_id: format!("{id}-{profile}").into(),
                    profile_id: Some(profile.into()),
                    ..Default::default()
                });
            }
        }
        close_profile(&mut browser, "remove");
        for thread in browser.threads.values() {
            assert_eq!(thread.tabs.visible().count(), 1);
            assert_eq!(thread.tabs.active().unwrap().profile_id.as_deref(), Some("keep"));
        }
    }
}

//! Which tabs each thread has, which one is on screen, and the requests that change them.

use std::collections::{HashMap, HashSet};

use rune::{TextEdit, Tx};
use serde::Deserialize;
use serde_json::{Value, json};
use t3_core::{App, EnvironmentId, RpcError, StreamEvent, Subscription, ThreadRef};
use t3_prefs::client::{self, BROWSER_ZOOM_STEPS, BrowserViewport};
use t3_prefs::{server, t};
use t3_store::Store;
use t3_ui::{Toast, toast};

use crate::adjust::{self, Adjust};
use crate::annotate::Annotation;
use crate::capture::Recording;
use crate::float::{self, Float};
use crate::live::{self, Live};
use crate::sessions::{Outcome, Session, TabId, Tabs, revealed_by};
use crate::toolbar::DeviceFields;
use crate::web_tabs::{self, WebTabs};
use crate::{address, history};

pub const MOVE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Default)]
pub struct Browser {
    pub threads: HashMap<ThreadRef, ThreadBrowser>,
    follows: HashMap<EnvironmentId, Subscription>,
    /// The thread whose panel is on screen. Everything below belongs to it.
    pub shown: Option<ThreadRef>,
    /// The chat its page floats over, when that is where it is on screen.
    pub over: Option<ThreadRef>,
    /// By the chat they are over.
    pub floats: HashMap<ThreadRef, Float>,
    pub servers: Vec<LocalServer>,
    server_follow: Option<Subscription>,
    pub live: Option<Live>,
    pub web: WebTabs,
    pub picture: Option<crate::picture::Picture>,
    pub address: TextEdit,
    pub device: DeviceFields,
    pub annotation: Option<Annotation>,
    /// What was changed by hand on the pages of each tab.
    pub adjusts: HashMap<TabId, Adjust>,
    /// Where those elements are, for the picture that goes with them.
    pub adjusted: Vec<crate::note::Rect>,
    /// The note last seen open, whose recording ends with it.
    pub noted: Option<t3_store::Id>,
    pub recording: Option<Recording>,
    pub reply: Reply,
    pub error_details: bool,
    /// The page's room in points, and the window's pixels per point.
    pub room: [f32; 2],
    pub scale: f32,
    /// The room the panel gave a page last. One that floats keeps that size, drawn smaller.
    pub panel_room: Option<[f32; 2]>,
}

/// What the person types into a page's dialog.
#[derive(Default)]
pub struct Reply {
    pub text: TextEdit,
    pub password: TextEdit,
}

#[derive(Default)]
pub struct ThreadBrowser {
    pub tabs: Tabs,
    pub listing: Listing,
    /// An empty tab nobody has given an address yet. The server only hears of it then.
    pub blank: bool,
    blank_profile: Option<String>,
    pub opening: Option<std::time::Instant>,
    /// The local source and its destination while moving into the server browser.
    pub moving: Option<(Session, TabId)>,
    /// Something changed while the list was being fetched.
    outdated: bool,
    /// The list came once, so a tab that was not in it is new.
    listed: bool,
    /// Tabs that opened before it came.
    early: HashSet<TabId>,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub enum Listing {
    #[default]
    Unasked,
    Asked,
    Ready,
    NotAllowed,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalServer {
    pub host: String,
    pub port: u16,
    pub url: String,
    pub process_name: Option<String>,
}

impl Browser {
    pub fn thread(&self) -> Option<&ThreadBrowser> {
        self.threads.get(self.shown.as_ref()?)
    }

    /// The page on screen, when it floats.
    pub fn float(&self) -> Option<&TabId> {
        self.floats.get(self.over.as_ref()?)?.page()
    }

    /// The tab on screen, unless that is an empty one.
    pub fn tab(&self) -> Option<&Session> {
        if let Some(float) = self.float() {
            return self.thread()?.tabs.visible().find(|tab| &tab.tab_id == float);
        }
        self.thread().filter(|thread| !thread.blank)?.tabs.active()
    }

    /// The tab on screen when it can be driven from here.
    pub fn driven(&self) -> Option<&Session> {
        let tab = self.tab()?;
        let live = self.live.as_ref().filter(|live| live.tab == tab.tab_id);
        (tab.is_own() || live.is_some_and(|live| live.control.is_yours())).then_some(tab)
    }
}

pub fn browser(app: &App) -> &Browser {
    app.get()
}

pub fn browser_mut(app: &mut App) -> &mut Browser {
    app.get_mut()
}

/// Whether pages open in the panel. The server's say is yes until its config has come: opening then
/// either works or says why, and no address goes to the system browser by mistake.
pub fn supported(app: &App, environment: &str) -> bool {
    web_tabs::usable(app, environment)
        || server::config(app, environment).is_none()
        || server::capability(app, environment, "serverBrowser")
}

/// Hears the environment's tabs opening, moving and closing.
pub fn follow(app: &mut App, environment: &EnvironmentId) {
    let owner = environment.clone();
    let subscription =
        app.subscribe(environment, "subscribePreviewEvents", json!({}), move |app, tx, event| {
            if let StreamEvent::Values(events) = event {
                events.iter().for_each(|event| hear(app, tx, &owner, event));
            }
        });
    if let Some(subscription) = subscription {
        browser_mut(app).follows.insert(environment.clone(), subscription);
    }
    // Events were missed while nothing listened.
    let known = browser(app).threads.keys().filter(|thread| thread.environment == *environment);
    for thread in known.cloned().collect::<Vec<_>>() {
        list(app, &thread);
    }
}

pub fn unfollow(app: &mut App, environment: &EnvironmentId) {
    let browser = browser_mut(app);
    crate::picture::disconnected(browser, environment);
    browser.follows.remove(environment);
    if browser.shown.as_ref().is_some_and(|thread| thread.environment == *environment) {
        browser.server_follow = None;
    }
}

fn hear(app: &mut App, tx: &mut Tx, environment: &EnvironmentId, event: &Value) {
    let Some(thread) = event["threadId"].as_str() else {
        return;
    };
    let thread = ThreadRef { environment: environment.clone(), thread: thread.into() };
    let entry = browser_mut(app).threads.entry(thread.clone()).or_default();
    if entry.listing != Listing::Ready {
        return hear_early(app, tx, &thread, event);
    }
    let known = entry.tabs.sessions().to_vec();
    let before = entry.tabs.active().map(|tab| tab.tab_id.clone());
    match entry.tabs.event(event) {
        Outcome::Ignored => return,
        Outcome::Changed => {}
        Outcome::Visited { url, title, profile } => {
            if !is_incognito(app, profile.as_deref()) {
                history::visit(app, &thread, &url, title);
            }
        }
        Outcome::Stale => return list(app, &thread),
    }
    let entry = browser_mut(app).threads.entry(thread.clone()).or_default();
    if entry.tabs.active().map(|tab| &tab.tab_id) != before.as_ref() {
        entry.blank = false;
    }
    let revealed = entry.tabs.revealed_since(&known);
    float::reveal(app, tx, &thread, revealed);
    sync(app, tx);
}

/// Before the list is here only a tab seen opening is known to be new, and it may ask to be seen.
fn hear_early(app: &mut App, tx: &mut Tx, thread: &ThreadRef, event: &Value) {
    let entry = browser_mut(app).threads.entry(thread.clone()).or_default();
    // The answer on its way may have been made before this.
    entry.outdated |= entry.listing == Listing::Asked;
    if let Some(tab) = event["tabId"].as_str().filter(|_| event["type"] == "opened") {
        entry.early.insert(tab.into());
    }
    let revealed = revealed_by(event).filter(|(tab, _)| entry.early.contains(tab));
    let unasked = entry.listing == Listing::Unasked;
    if let Some(revealed) = revealed {
        if unasked {
            list(app, thread);
        }
        float::reveal(app, tx, thread, vec![revealed]);
    }
}

pub fn list(app: &mut App, thread: &ThreadRef) {
    browser_mut(app).threads.entry(thread.clone()).or_default().listing = Listing::Asked;
    let (owner, again) = (thread.clone(), thread.clone());
    let input = json!({ "threadId": thread.thread });
    app.call(&thread.environment, "preview.list", input, move |app, tx, reply| {
        let entry = browser_mut(app).threads.entry(owner).or_default();
        let known = entry.tabs.sessions().to_vec();
        let mut revealed = Vec::new();
        entry.listing = match reply {
            Ok(reply) => {
                entry.tabs.list(&reply);
                // What the first list has was there before this app looked.
                if std::mem::replace(&mut entry.listed, true) {
                    revealed = entry.tabs.revealed_since(&known);
                }
                entry.early.clear();
                Listing::Ready
            }
            Err(RpcError::Failed(why)) if why["_tag"] == "EnvironmentAuthorizationError" => {
                Listing::NotAllowed
            }
            Err(why) => Listing::Failed(why.to_string()),
        };
        if std::mem::take(&mut entry.outdated) && entry.listing == Listing::Ready {
            list(app, &again);
        }
        float::reveal(app, tx, &again, revealed);
        sync(app, tx);
    });
}

/// The panel for this thread came on screen, and takes its page back from the chat.
pub fn show(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let state = browser_mut(app);
    state.over = None;
    state.floats.retain(|_, float| float.thread != *thread || float.page().is_none());
    take_screen(app, thread);
    follow_servers(app, thread);
    sync(app, tx);
}

/// The page floating over the chat of `host` came on screen.
pub fn show_floating(app: &mut App, tx: &mut Tx, host: &ThreadRef) {
    let state = browser(app);
    // Another window's panel keeps the one page there can be.
    if state.shown.is_some() && state.over.is_none() && !web_tabs::is_shown_in_this_window(app) {
        return;
    }
    let Some(thread) = state.floats.get(host).map(|float| float.thread.clone()) else { return };
    browser_mut(app).over = Some(host.clone());
    take_screen(app, &thread);
    sync(app, tx);
}

fn take_screen(app: &mut App, thread: &ThreadRef) {
    let state = browser_mut(app);
    if state.shown.as_ref() != Some(thread) {
        state.servers.clear();
        state.shown = Some(thread.clone());
        state.address = TextEdit::default();
    }
    state.threads.entry(thread.clone()).or_default();
    web_tabs::shown_in(app);
    let state = browser_mut(app);
    if !state.follows.contains_key(&thread.environment) {
        follow(app, &thread.environment);
    }
    if browser(app).threads[thread].listing != Listing::Ready {
        list(app, thread);
    }
}

pub fn hide(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    // When one thread's panel replaces another's, the new one may have come first.
    if browser(app).shown.as_ref() == Some(thread) && browser(app).over.is_none() {
        leave_screen(app, tx);
    }
}

pub fn hide_floating(app: &mut App, tx: &mut Tx, host: &ThreadRef, thread: &ThreadRef) {
    let state = browser(app);
    if state.over.as_ref() == Some(host) && state.shown.as_ref() == Some(thread) {
        leave_screen(app, tx);
    }
}

fn leave_screen(app: &mut App, tx: &mut Tx) {
    let browser = browser_mut(app);
    (browser.shown, browser.over, browser.server_follow) = (None, None, None);
    sync(app, tx);
}

/// The page's room on screen changed.
pub fn measured(app: &mut App, room: [f32; 2], scale: f32) {
    let browser = browser_mut(app);
    let resized = browser.room != room;
    (browser.room, browser.scale) = (room, scale);
    if browser.over.is_none() {
        browser.panel_room = Some(room);
    }
    if resized {
        adjust::resized(app);
    }
}

/// Finding dev servers makes the server scan its ports, so only while the panel shows.
fn follow_servers(app: &mut App, thread: &ThreadRef) {
    let configured = configured_urls(app, thread);
    let input =
        if configured.is_empty() { json!({}) } else { json!({ "configuredUrls": configured }) };
    let owner = thread.clone();
    let subscription = app.subscribe(
        &thread.environment,
        "subscribeDiscoveredLocalServers",
        input,
        move |app, _, event| {
            let StreamEvent::Values(values) = event else {
                return;
            };
            if browser(app).shown.as_ref() != Some(&owner) {
                return;
            }
            let Some(found) = values.last().and_then(|value| value["servers"].as_array()) else {
                return;
            };
            let mut servers: Vec<LocalServer> =
                found.iter().filter_map(|raw| LocalServer::deserialize(raw).ok()).collect();
            servers.sort_by_key(|server| {
                let listed = configured
                    .iter()
                    .any(|url| address::host(url).ends_with(&format!(":{}", server.port)));
                (!listed, server.port)
            });
            browser_mut(app).servers = servers;
        },
    );
    browser_mut(app).server_follow = subscription;
}

/// The dev server addresses the project's scripts name.
fn configured_urls(app: &App, thread: &ThreadRef) -> Vec<String> {
    let store = app.get::<Store>();
    let project = store
        .thread(thread)
        .and_then(|found| store.project(&thread.environment, &found.project_id));
    let mut urls: Vec<String> = Vec::new();
    for script in project.iter().flat_map(|project| &project.scripts) {
        let url = script.preview_url.as_deref().and_then(|url| address::normalize(url).ok());
        let Some(mut url) = url.and_then(|url| url::Url::parse(&url).ok()) else {
            continue;
        };
        url.set_fragment(None);
        let local = address::is_local(&url);
        let url = String::from(url);
        if local && !urls.contains(&url) {
            urls.push(url);
        }
    }
    urls
}

/// Brings the connection and the address bar in line with the tab that should be on screen.
pub fn sync(app: &mut App, tx: &mut Tx) {
    crate::agents::settle(app);
    float::settle(browser_mut(app));
    crate::picture::settle(browser_mut(app));
    let wanted = browser(app)
        .shown
        .clone()
        .zip(browser(app).tab().filter(|tab| tab.on_server()).map(|tab| tab.tab_id.clone()));
    let current = browser(app).live.as_ref().map(|live| (&live.thread, &live.tab));
    if current != wanted.as_ref().map(|(thread, tab)| (thread, tab)) {
        crate::capture::finish_recording(app, tx);
        let browser = browser_mut(app);
        (browser.live, browser.annotation, browser.error_details) = (None, None, false);
        browser.device = DeviceFields::default();
        if let Some((thread, tab)) = wanted {
            live::open(app, tx, thread, tab);
        }
    }
    crate::capture::settle(app, tx);
    web_tabs::settle(app);
    crate::annotate::settle(app);
    if !browser(app).address.focused {
        reset_address(app);
    }
    crate::toolbar::sync_fields(app);
}

/// Shows the page's address again in place of what was typed.
pub fn reset_address(app: &mut App) {
    let url = browser(app).tab().and_then(Session::url).unwrap_or_default().to_owned();
    let address = &mut browser_mut(app).address;
    if address.text != url {
        let focused = address.focused;
        *address = TextEdit::new(url);
        address.focused = focused;
    }
}

pub fn new_tab(app: &mut App, tx: &mut Tx) {
    let Some(thread) = browser(app).shown.clone() else {
        return;
    };
    start_tab(app, tx, &thread, None);
}

pub fn start_tab(app: &mut App, tx: &mut Tx, thread: &ThreadRef, profile: Option<String>) {
    let entry = browser_mut(app).threads.entry(thread.clone()).or_default();
    entry.blank = true;
    entry.blank_profile = profile;
    tx.focus_when_shown(crate::chrome::ADDRESS, false);
    if browser(app).shown.as_ref() != Some(thread) {
        return;
    }
    sync(app, tx);
    let address = &mut browser_mut(app).address;
    *address = TextEdit::default();
    address.focused = true;
}

/// A blank tab has no session yet, so neither the server nor WebKit can close it.
pub fn profiles_changed(app: &mut App, tx: &mut Tx, change: &client::ClientSettingsChanged) {
    let before = &change.before.browser_profiles;
    if *before == client::settings(app).browser_profiles {
        return;
    }
    for profile in before {
        if client::settings(app).browser_profiles.iter().any(|it| it.id == profile.id) {
            continue;
        }
        let state = browser_mut(app);
        let mut visible = false;
        for (thread, entry) in &mut state.threads {
            if entry.blank_profile.as_ref() == Some(&profile.id) {
                visible |= entry.blank && state.shown.as_ref() == Some(thread);
                entry.blank = false;
                entry.blank_profile = None;
            }
        }
        if visible {
            state.address.focused = false;
            sync(app, tx);
        }
    }
}

/// Leaves the empty tab for the one shown before it.
pub fn close_blank(app: &mut App, tx: &mut Tx) {
    if let Some(thread) = browser(app).shown.clone() {
        browser_mut(app).threads.entry(thread).or_default().blank = false;
        browser_mut(app).address.focused = false;
        sync(app, tx);
    }
}

/// Picks the tab a thread's panel shows, before the panel is on screen.
pub fn select_tab(app: &mut App, tx: &mut Tx, thread: &ThreadRef, tab: &TabId) {
    let entry = browser_mut(app).threads.entry(thread.clone()).or_default();
    entry.blank = false;
    entry.tabs.select(tab);
    sync(app, tx);
}

pub fn select(app: &mut App, tx: &mut Tx, tab: &TabId) {
    let Some(thread) = browser(app).shown.clone() else {
        return;
    };
    browser_mut(app).address.focused = false;
    select_tab(app, tx, &thread, tab);
}

/// The person closed one page of a thread's browser. [`reopen`] brings it back.
pub struct PageClosed {
    pub thread: ThreadRef,
    pub page: Session,
}

pub fn close(app: &mut App, tx: &mut Tx, tab: &TabId) {
    if adjust::holds(app, tx, tab, close) {
        return;
    }
    let Some(thread) = browser(app).shown.clone() else {
        return;
    };
    let tabs = &mut browser_mut(app).threads.entry(thread.clone()).or_default().tabs;
    let Some(page) = tabs.get(tab).cloned() else {
        return;
    };
    if page.is_own() {
        tabs.remove(tab);
        web_tabs::end(app, tab);
        sync(app, tx);
        return app.emit(tx, PageClosed { thread, page });
    }
    tabs.close(tab);
    sync(app, tx);
    let input = json!({ "threadId": thread.thread, "tabId": tab });
    let (owner, tab) = (thread.clone(), tab.clone());
    app.call(&thread.environment, "preview.close", input, move |app, tx, reply| {
        if let Err(why) = reply {
            browser_mut(app).threads.entry(owner).or_default().tabs.close_failed(&tab);
            sync(app, tx);
            return failed(app, tx, "Unable to change the browser tab", &why.to_string());
        }
        app.emit(tx, PageClosed { thread: owner, page });
    });
}

/// The system browser needs a forwarded port for the page's remote localhost.
pub fn outside(app: &App, url: String) -> impl Fn(&mut App, &mut Tx) + use<> {
    let environment = browser(app).shown.as_ref().map(|thread| thread.environment.clone());
    move |app, tx| {
        if let Some(id) = &environment {
            t3_port_forward::open_link(app, tx, id, &url);
        }
    }
}

/// Opens what the address bar holds in the tab on screen.
pub fn submit(app: &mut App, tx: &mut Tx) {
    let typed = browser(app).address.text.trim().to_owned();
    if typed.is_empty() {
        return;
    }
    let resolved = address::resolve(&typed, address::search_template(client::settings(app)));
    let Ok(url) = resolved else {
        failed(app, tx, "Could not open this address", "Enter an http or https URL.");
        return;
    };
    go(app, tx, &url);
}

/// Opens an address in the tab on screen, or in a new one when there is none to use.
pub fn go(app: &mut App, tx: &mut Tx, url: &str) {
    let Some(thread) = browser(app).shown.clone() else {
        return;
    };
    browser_mut(app).address.focused = false;
    if !supported(app, &thread.environment) {
        t3_port_forward::open_link(app, tx, &thread.environment, url);
        reset_address(app);
        return;
    }
    if browser(app).tab().is_some_and(Session::is_own) {
        web_tabs::go(app, url);
        sync(app, tx);
    } else if browser(app).driven().is_some() {
        live::send(app, json!({ "type": "navigate", "url": url }));
        browser_mut(app).address = TextEdit::new(url);
        tx.focus(crate::surface::PAGE, false);
    } else {
        let profile =
            browser(app).thread().filter(|it| it.blank).and_then(|it| it.blank_profile.clone());
        open(app, tx, &thread, url, profile);
    }
}

/// Opens a new tab in a thread's browser.
pub fn open(app: &mut App, tx: &mut Tx, thread: &ThreadRef, url: &str, profile: Option<String>) {
    let settings = client::settings(app);
    let like = Session {
        profile_id: Some(profile.unwrap_or_else(|| settings.browser_default_profile_id.clone())),
        viewport: settings.browser_default_viewport.clone(),
        color_scheme: Some(settings.browser_default_appearance.as_str().into()),
        zoom_factor: Some(settings.browser_default_zoom_factor),
        ..Session::default()
    };
    open_like(app, tx, thread, url, like, |_, _| {});
}

/// Opens a closed page again, with the profile, size, zoom and appearance it had.
pub fn reopen(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    page: Session,
    on_failure: impl FnOnce(&mut App, &mut Tx) + Send + 'static,
) {
    let Some(url) = page.url().map(str::to_owned) else {
        return start_tab(app, tx, thread, page.profile_id);
    };
    let like = Session {
        profile_id: page.profile_id,
        viewport: page.viewport,
        color_scheme: page.color_scheme,
        zoom_factor: page.zoom_factor,
        ..Session::default()
    };
    open_like(app, tx, thread, &url, like, on_failure);
}

fn open_like(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    url: &str,
    like: Session,
    on_failure: impl FnOnce(&mut App, &mut Tx) + Send + 'static,
) {
    if web_tabs::usable(app, &thread.environment) {
        return web_tabs::open(app, tx, thread, url, Some(like));
    }
    let entry = browser_mut(app).threads.entry(thread.clone()).or_default();
    if entry.opening.is_some() {
        return on_failure(app, tx);
    }
    entry.opening = Some(std::time::Instant::now());
    let mut input = json!({
        "threadId": thread.thread,
        "runtime": "server",
        "viewport": like.viewport,
        "url": url,
    });
    // The server takes these as absent, not as null.
    if let Some(profile) = like.profile_id {
        input["profileId"] = profile.into();
    }
    if let Some(zoom) = like.zoom_factor {
        input["zoomFactor"] = zoom.into();
    }
    if let Some(scheme) = like.color_scheme {
        input["colorScheme"] = scheme.into();
    }
    report_profiles(app, &thread.environment);
    let owner = thread.clone();
    app.call(&thread.environment, "preview.open", input, move |app, tx, reply| {
        let entry = browser_mut(app).threads.entry(owner).or_default();
        entry.opening = None;
        match reply {
            Ok(snapshot) => {
                entry.tabs.answered(&snapshot, true);
                entry.blank = false;
                sync(app, tx);
            }
            Err(why) => {
                failed(app, tx, "Unable to open browser", &why.to_string());
                on_failure(app, tx);
            }
        }
    });
    sync(app, tx);
}

/// The server keeps cookies per profile and has to know which ones exist.
pub fn report_profiles(app: &App, environment: &str) {
    let settings = client::settings(app);
    let input = json!({
        "profiles": settings.browser_profiles,
        "defaultProfileId": settings.browser_default_profile_id,
        "recordingFrameRate": settings.browser_recording_frame_rate,
    });
    app.call(environment, "preview.reportProfiles", input, |_, _, _| {});
}

pub fn is_incognito(app: &App, profile: Option<&str>) -> bool {
    let profiles = &client::settings(app).browser_profiles;
    profile == Some("incognito")
        || profiles.iter().any(|known| {
            Some(&*known.id) == profile && known.kind == client::BrowserProfileKind::Incognito
        })
}

/// Changes the tab's appearance, zoom or stored data.
pub fn adjust(app: &mut App, change: Value) {
    if web_tabs::adjust(app, &change) {
        return;
    }
    let (Some(thread), Some(tab)) = (browser(app).shown.clone(), browser(app).tab()) else {
        return;
    };
    let mut input = change;
    input["threadId"] = (*thread.thread).into();
    input["tabId"] = (*tab.tab_id).into();
    request(app, &thread, "preview.adjust", input, "Unable to change the browser tab");
}

pub fn resize(app: &mut App, viewport: &BrowserViewport) {
    if let Some(tab) = web_tabs::tab_mut(app) {
        tab.viewport = viewport.clone();
        return crate::toolbar::sync_fields(app);
    }
    let (Some(thread), Some(tab)) = (browser(app).shown.clone(), browser(app).tab()) else {
        return;
    };
    let input = json!({ "threadId": thread.thread, "tabId": tab.tab_id, "viewport": viewport });
    request(app, &thread, "preview.resize", input, "Unable to resize browser viewport");
}

fn request(app: &mut App, thread: &ThreadRef, method: &str, input: Value, title: &'static str) {
    let owner = thread.clone();
    app.call(&thread.environment, method, input, move |app, tx, reply| match reply {
        Ok(snapshot) => {
            let entry = browser_mut(app).threads.entry(owner).or_default();
            entry.tabs.answered(&snapshot, false);
            sync(app, tx);
        }
        Err(why) => failed(app, tx, title, &why.to_string()),
    });
}

pub fn zoom(app: &mut App, step: i32) {
    let Some(tab) = browser(app).tab() else {
        return;
    };
    adjust(app, json!({ "zoomFactor": zoom_step(tab.zoom_factor.unwrap_or(1.0), step) }));
}

/// The next zoom level up or down; 0 goes back to 100%.
fn zoom_step(current: f64, step: i32) -> f64 {
    let mut levels = BROWSER_ZOOM_STEPS.into_iter();
    match step {
        1.. => levels.find(|level| *level > current + 0.001),
        0 => Some(1.0),
        _ => levels.rfind(|level| *level < current - 0.001),
    }
    .unwrap_or(current)
}

pub fn failed(app: &mut App, tx: &mut Tx, title: &'static str, why: &str) {
    let (title, why) = (t(app, title, &[]), t(app, why, &[]));
    toast(app, tx, Toast::error(title).description(why));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removing_a_profile_closes_only_its_blank_tabs_across_threads() {
        let mut app = App::default();
        let mut tx = Tx::default();
        let dir = std::env::temp_dir().join(&*t3_store::new_id());
        t3_prefs::register_in(&mut app, &dir);
        crate::register(&mut app);
        let thread = |id: &str| ThreadRef { environment: "local".into(), thread: id.into() };
        browser_mut(&mut app).shown = Some(thread("visible"));
        for id in ["visible", "hidden"] {
            start_tab(&mut app, &mut tx, &thread(id), Some("remove".into()));
        }
        start_tab(&mut app, &mut tx, &thread("other"), Some("incognito".into()));
        browser_mut(&mut app).address.text = "example.org".into();
        let mut before = client::ClientSettings::default();
        before
            .browser_profiles
            .push(client::BrowserProfile { id: "remove".into(), ..Default::default() });
        app.emit(&mut tx, client::ClientSettingsChanged { before });
        let threads = &browser(&app).threads;
        assert!(!threads[&thread("visible")].blank);
        assert!(!threads[&thread("hidden")].blank);
        assert!(threads[&thread("other")].blank);
        assert!(browser(&app).address.text.is_empty());
    }

    #[test]
    fn a_page_an_agent_opens_asks_to_be_seen_even_in_a_thread_never_looked_at() {
        use std::cell::RefCell;
        use std::rc::Rc;
        let mut app = App::default();
        let mut tx = Tx::default();
        let dir = std::env::temp_dir().join(&*t3_store::new_id());
        t3_prefs::register_in(&mut app, &dir);
        crate::register(&mut app);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let told = seen.clone();
        app.on::<float::Revealed>(move |_, _, page| {
            told.borrow_mut().push((page.tab.to_string(), page.force));
        });
        let event = |kind: &str, tab: &str, more: Value| {
            let mut snapshot = json!({
                "tabId": tab, "runtime": "server", "navStatus": { "_tag": "Idle" },
                "updatedAt": "2026-01-01T00:00:00Z",
            });
            for (key, value) in more.as_object().into_iter().flatten() {
                snapshot[key] = value.clone();
            }
            json!({ "type": kind, "threadId": "one", "tabId": tab, "snapshot": snapshot })
        };
        let asks = |id: &str, force: bool| json!({ "reveal": true, "revealRequest": { "id": id, "force": force } });
        let environment: EnvironmentId = "local".into();
        let mut tell = |app: &mut App, event: Value| hear(app, &mut tx, &environment, &event);
        // It may have asked long ago: this app has not seen it open.
        tell(&mut app, event("navigated", "old", asks("a", true)));
        tell(&mut app, event("opened", "quiet", json!({ "reveal": false })));
        assert!(seen.borrow().is_empty());
        tell(&mut app, event("navigated", "quiet", asks("b", false)));
        assert_eq!(seen.take(), [("quiet".to_owned(), false)]);
        client::update(&mut app, &mut Tx::default(), |settings| {
            settings.browser_auto_show_floating_preview = false;
        });
        tell(&mut app, event("navigated", "quiet", asks("c", false)));
        assert!(seen.borrow().is_empty());
        tell(&mut app, event("navigated", "quiet", asks("d", true)));
        assert_eq!(seen.take(), [("quiet".to_owned(), true)]);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_closed_page_opens_again_as_it_was() {
        struct Heard(Vec<PageClosed>);
        t3_web_view::pretend();
        let mut app = App::default();
        let tx = &mut Tx::default();
        let dir = std::env::temp_dir().join(&*t3_store::new_id());
        t3_store::register(&mut app);
        t3_prefs::register_in(&mut app, &dir);
        crate::register(&mut app);
        app.insert(Heard(Vec::new()));
        app.on::<PageClosed>(|app, _, closed| {
            let PageClosed { thread, page } = closed;
            let closed = PageClosed { thread: thread.clone(), page: page.clone() };
            app.get_mut::<Heard>().0.push(closed);
        });
        let thread = ThreadRef { environment: "local".into(), thread: "one".into() };
        crate::scene::own(&mut app, thread.environment.clone());
        browser_mut(&mut app).shown = Some(thread.clone());
        open(&mut app, tx, &thread, "https://example.org/", Some("work".into()));
        adjust(&mut app, json!({ "zoomFactor": 1.5 }));
        let tab = browser(&app).tab().unwrap().tab_id.clone();
        close(&mut app, tx, &tab);
        assert!(browser(&app).tab().is_none());

        let closed = app.get_mut::<Heard>().0.pop().unwrap();
        let saved = serde_json::to_value(&closed.page).unwrap();
        let page = Session::deserialize(saved).unwrap();
        reopen(&mut app, tx, &closed.thread, page, |_, _| unreachable!());
        let tab = browser(&app).tab().unwrap();
        assert_eq!(tab.url(), Some("https://example.org/"));
        assert_eq!((tab.profile_id.as_deref(), tab.zoom_factor), (Some("work"), Some(1.5)));
    }

    #[test]
    fn zoom_moves_between_levels_and_stops_at_the_ends() {
        assert_eq!(zoom_step(1.0, 1), 1.1);
        assert_eq!(zoom_step(1.03, -1), 1.0);
        assert_eq!(zoom_step(1.75, 0), 1.0);
        let (least, most) = (super::BROWSER_ZOOM_STEPS[0], super::BROWSER_ZOOM_STEPS[16]);
        assert_eq!((zoom_step(least, -1), zoom_step(most, 1)), (least, most));
    }
}

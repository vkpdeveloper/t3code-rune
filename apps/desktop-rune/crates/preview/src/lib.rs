//! The browser panel. Where the system web view can reach the thread's localhost, the person
//! can browse directly in the window. Other pages stream from the server browser. Agents can
//! drive only the latter, so this client registers no automation host.

mod address;
mod adjust;
mod agents;
mod annotate;
mod capture;
mod chrome;
mod float;
mod float_layout;
mod frames;
mod history;
mod indicators;
mod keyboard;
mod live;
mod note;
mod overlays;
mod pages;
#[cfg(any(target_os = "macos", test))]
mod passkeys;
mod picture;
#[doc(hidden)]
pub mod scene;
mod sessions;
mod state;
mod stream;
mod surface;
mod toolbar;
mod web_tabs;

pub use sessions::Session as Page;

use rune::{Cx, El, Tx, col};
use t3_core::intent::{Connected, Disconnected, OpenPanel, Panel};
use t3_core::{App, ThreadRef};
use t3_prefs::keys;

pub use annotate::{NoteTools, Written, comment, comment_mut, connect_notes};
pub use float::{
    DockDevice, FloatRequested, Revealed, float, float_current, float_device, hide_device,
    panel_closed, view as floating,
};
use state::{Browser, browser};
pub use state::{PageClosed, is_incognito, reopen};
pub use state::{select_tab, start_tab};

#[cfg(any(target_os = "macos", windows))]
pub use web_tabs::clear_profile;
pub use web_tabs::{ImportSummary, import_sources};
#[cfg(any(target_os = "macos", windows))]
pub use web_tabs::{can_import, import_cookies};

/// The browsers installed on this computer that can be imported from, with their profiles.
pub use t3_browser_import::{
    ImportError, Source as ImportSource, SourceProfile as ImportSourceProfile,
};

pub fn can_find_in_page(app: &App, thread: &ThreadRef) -> bool {
    app.try_get::<Browser>()
        .is_some_and(|browser| browser.shown.as_ref() == Some(thread) && browser.over.is_none())
        && web_tabs::is_drawn(app)
}

pub fn register(app: &mut App) {
    app.insert(Browser::default());
    app.on(state::profiles_changed);
    app.on::<t3_port_forward::Changed>(|app, tx, _| web_tabs::routes_changed(app, tx));
    app.on::<t3_device::Ended>(|app, tx, ended| {
        hide_device(app, tx, &ended.thread, Some(&ended.device))
    });
    app.on::<Connected>(|app, _, Connected(environment)| state::follow(app, environment));
    app.on::<Disconnected>(|app, _, Disconnected(environment)| state::unfollow(app, environment));
    app.on::<OpenPanel>(|app, tx, open| {
        if let Panel::Browser { url: Some(url) } = &open.panel {
            open_url(app, tx, &open.thread, url);
        }
    });
    keys::when(app, "previewOpen", |app, _| {
        browser(app).shown.is_some() && browser(app).over.is_none()
    });
    keys::when(app, "previewFocus", |app, tx| {
        browser(app).shown.is_some()
            && ([surface::PAGE, chrome::ADDRESS].iter().any(|key| tx.focus_within(key))
                || web_tabs::shown(app).is_some_and(t3_web_view::WebView::is_focused))
    });
    app.command("preview.refresh", |app, _| chrome::reload(app, false));
    app.command("preview.find", web_tabs::open_find);
    app.command("preview.focusUrl", chrome::focus_address);
    app.command("preview.zoomIn", |app, _| state::zoom(app, 1));
    app.command("preview.zoomOut", |app, _| state::zoom(app, -1));
    app.command("preview.resetZoom", |app, _| state::zoom(app, 0));
}

/// Opens an address in a new tab of a thread's browser, or in the system browser when the server
/// cannot run pages. Does not open the panel; send [`OpenPanel`] for that.
pub fn open_url(app: &mut App, tx: &mut Tx, thread: &ThreadRef, url: &str) {
    let Ok(url) = address::normalize(url) else {
        return state::failed(
            app,
            tx,
            "Could not open this address",
            "Enter an http or https URL.",
        );
    };
    if state::supported(app, &thread.environment) {
        state::open(app, tx, thread, &url, None);
    } else {
        t3_port_forward::open_link(app, tx, &thread.environment, &url);
    }
}

/// The address of the selected tab, excluding a blank tab or a floating browser.
pub fn active_url<'a>(app: &'a App, thread: &ThreadRef) -> Option<&'a str> {
    let browser = app.try_get::<Browser>()?;
    if browser.shown.as_ref() != Some(thread) || browser.over.is_some() {
        return None;
    }
    browser.tab()?.url()
}

pub fn panel(app: &App, cx: &mut Cx<App>, thread: &ThreadRef) -> El {
    let key = format!("browser-{}-{}", thread.environment, thread.thread);
    let (shown, hidden) = (thread.clone(), thread.clone());
    let root = col()
        .key(key.clone())
        .w_full()
        .h_full()
        .min_h(0.0)
        .on_mount(move |app: &mut App, tx: &mut Tx| state::show(app, tx, &shown))
        .on_unmount(move |app: &mut App, tx: &mut Tx| state::hide(app, tx, &hidden));
    if browser(app).shown.as_ref() != Some(thread) || browser(app).over.is_some() {
        return root;
    }
    let width = cx.layout_with(&key, |rect| rect[2]).unwrap_or(480.0);
    let line = |under: &str| t3_ui::separator(app).key(format!("line-{under}"));
    let mut root = root;
    if let Some(tabs) = chrome::tabs(app) {
        root = root.child(tabs).child(line("tabs"));
    }
    root = root.child(chrome::bar(app)).child(line("bar"));
    if toolbar::is_shown(app) {
        root = root.child(toolbar::view(app, width)).child(line("device"));
    }
    if let Some(control) = pages::control_bar(app) {
        root = root.child(control).child(line("control"));
    }
    root.child(pages::body(app, thread)).children(adjust::dock(app))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_browser_has_no_page_to_search() {
        let mut app = App::default();
        let thread = ThreadRef { environment: "server".into(), thread: "thread".into() };
        app.insert(Browser::default());
        app.get_mut::<Browser>().shown = Some(thread.clone());
        assert!(!can_find_in_page(&app, &thread));
    }
}

//! Browser profiles. A server keeps each one's cookies and logins apart.

use std::sync::{Arc, Mutex};

use rune::{El, Tx, col, el, row, text};
use serde_json::json;
use t3_core::{App, EnvironmentId};
use t3_prefs::client::{self, BrowserProfile, BrowserProfileKind};
use t3_prefs::{server, t, t_in};
use t3_ui::{
    Button, ButtonKind, ButtonSize, Confirm, Icon, MenuItem, Placement, SettingsRow, Toast, Tone,
    badge, confirm, font, menu, toast,
};

use crate::pages::controls::text_field;
use crate::pages::scoped::device_locked;

const DEFAULT: &str = "default";
const INCOGNITO: &str = "incognito";
const MOST: usize = 24;
const LONGEST_NAME: usize = 48;

/// Connected servers that run a browser and so hold profile data.
fn servers(app: &App) -> Vec<EnvironmentId> {
    let connected = app.environments.keys();
    connected.filter(|id| server::capability(app, id, "serverBrowser")).cloned().collect()
}

pub fn section_row(app: &App) -> El {
    #[cfg(any(target_os = "macos", windows))]
    import_dialog(app);
    let own = &client::settings(app).browser_profiles;
    let own = own.iter().filter(|profile| profile.id != DEFAULT && profile.id != INCOGNITO);
    let builtin = BrowserProfile {
        id: DEFAULT.into(),
        name: "Default".into(),
        kind: BrowserProfileKind::Persistent,
    };
    let profiles: Vec<BrowserProfile> = std::iter::once(builtin).chain(own.cloned()).collect();
    let chosen = &client::settings(app).browser_default_profile_id;
    let chosen = profiles.iter().find(|profile| profile.id == *chosen).map_or(DEFAULT, |it| &it.id);

    let full = client::settings(app).browser_profiles.len() >= MOST;
    let add = Button::new(t(app, "Add profile", &[]))
        .key("browser-profile-add")
        .lead(Icon::Plus)
        .kind(ButtonKind::GhostMuted)
        .size(ButtonSize::Sm)
        .disabled(full)
        .on_press(create);
    let mut add = add;
    if full {
        add = add.tooltip(t(app, "You’ve reached the profile limit", &[]));
    }
    let list = profiles.iter().map(|profile| listed(app, profile, profile.id == chosen));
    let about = "Profiles separate cookies and logins. Incognito data is cleared when the app \
                 closes.";
    SettingsRow::new("browser-profiles", t(app, "Browser profiles", &[]))
        .description(t(app, about, &[]))
        .control(add.build(app))
        .below(col().w_full().children(list))
        .build(app)
}

fn create(app: &mut App, tx: &mut Tx) {
    let base = t(app, "New profile", &[]);
    client::update(app, tx, |settings| {
        let profiles = &mut settings.browser_profiles;
        if profiles.len() >= MOST {
            return;
        }
        let taken = |name: &str| {
            [DEFAULT, INCOGNITO].iter().any(|it| it.eq_ignore_ascii_case(name))
                || profiles.iter().any(|profile| profile.name == name)
        };
        let numbered = (2..).map(|number| format!("{base} {number}"));
        let name = std::iter::once(base.clone()).chain(numbered).find(|name| !taken(name));
        let id = format!("profile-{}", t3_store::new_id());
        let kind = BrowserProfileKind::Persistent;
        profiles.push(BrowserProfile { id, name: name.unwrap_or(base.clone()), kind });
    });
}

fn listed(app: &App, profile: &BrowserProfile, is_default: bool) -> El {
    let c = &app.colors;
    let builtin = profile.id == DEFAULT;
    let name = if builtin {
        text(profile.name.clone()).font(font::BODY).color(c.text).px(8.0).truncate()
    } else {
        let id = profile.id.clone();
        let label = t3_prefs::t!(app, "Rename {name}", name = profile.name.clone());
        let save = move |app: &mut App, typed: String, tx: &mut Tx| {
            let name: String = typed.trim().chars().take(LONGEST_NAME).collect();
            if name.is_empty() {
                return;
            }
            client::update(app, tx, |settings| {
                let mut profiles = settings.browser_profiles.iter_mut();
                if let Some(profile) = profiles.find(|profile| profile.id == id) {
                    profile.name = name;
                }
            });
        };
        let key = format!("browser-profile-name:{}", profile.id);
        el().w(208.0).child(text_field(app, &key, label, &profile.name, String::new(), save))
    };
    let mark = is_default.then(|| {
        badge(app, t_in(app, "default browser profile badge", "Default", &[]), Tone::Neutral)
    });
    row()
        .key(format!("browser-profile:{}", profile.id))
        .w_full()
        .min_h(36.0)
        .gap(8.0)
        .items_center()
        .child(name)
        .children(mark)
        .child(el().grow(1.0))
        .child(options(app, profile, is_default))
}

fn options(app: &App, profile: &BrowserProfile, is_default: bool) -> El {
    let label = t3_prefs::t!(app, "{name} options", name = profile.name.clone());
    let trigger = Button::icon(Icon::Ellipsis, label)
        .key(format!("browser-profile-more:{}", profile.id))
        .kind(ButtonKind::GhostMuted)
        .size(ButtonSize::Xs)
        .build(app);
    menu(app, &format!("browser-profile-menu:{}", profile.id), trigger, |menu| {
        let offline = !available(app, &servers(app));
        let busy = profile_busy(app, &profile.id);
        let id = profile.id.clone();
        let menu = menu.placement(Placement::BottomEnd).item(
            MenuItem::new(t(app, "Set as default", &[]))
                .disabled_reason(device_locked(app).or_else(|| {
                    is_default.then(|| t(app, "This is already the default profile.", &[]))
                }))
                .on_select(move |app, tx| {
                    let id = id.clone();
                    client::update(app, tx, |settings| settings.browser_default_profile_id = id);
                }),
        );
        let own = profile.clone();
        let menu = menu.item(
            MenuItem::new(t(app, "Clear cookies and cache", &[]))
                .disabled(offline || busy)
                .on_select(move |app, tx| ask_to_clear(app, tx, &own)),
        );
        let own = profile.clone();
        let menu = menu.maybe((profile.id != DEFAULT).then(|| {
            MenuItem::new(t(app, "Remove profile and data", &[]))
                .danger()
                .disabled(offline || busy)
                .on_select(move |app, tx| ask_to_remove(app, tx, &own))
        }));
        #[cfg(any(target_os = "macos", windows))]
        let menu = menu.maybe(t3_preview::can_import(app, &profile.id).then(|| {
            let id = profile.id.clone();
            MenuItem::new(t(app, "Import sign-ins", &[]))
                .disabled(busy)
                .on_select(move |app, tx| choose_source(app, tx, &id))
        }));
        if !offline {
            return menu;
        }
        let words = t(app, "Connect to an environment to clear profile data", &[]);
        menu.separator().item(MenuItem::new(words).disabled(true))
    })
}

/// Whether pages of the app's own keep profiles on this system.
const HAS_PAGES: bool = cfg!(any(target_os = "macos", windows));

fn available(app: &App, servers: &[EnvironmentId]) -> bool {
    !servers.is_empty() || (HAS_PAGES && !app.environments.is_empty())
}

// Clearing and importing can each outlive the settings window, including a native store callback.
#[derive(Default)]
struct BusyProfiles(std::collections::HashSet<String>);

fn profile_busy(app: &App, id: &str) -> bool {
    app.try_get::<BusyProfiles>().is_some_and(|busy| busy.0.contains(id))
}

fn clear(
    app: &mut App,
    tx: &mut Tx,
    profile: &str,
    remove: bool,
    done: impl Fn(&mut App, &mut Tx, bool) + Send + Sync + 'static,
) {
    let servers = servers(app);
    if !available(app, &servers) || profile_busy(app, profile) {
        return done(app, tx, false);
    }
    #[cfg(any(target_os = "macos", windows))]
    let pending = {
        if app.handle.is_none() {
            return done(app, tx, false);
        }
        app.get_mut::<BusyProfiles>().0.insert(profile.to_owned());
        profile.to_owned()
    };
    let left = Mutex::new((servers.len() + usize::from(HAS_PAGES), true));
    let finish = Arc::new(move |app: &mut App, tx: &mut Tx, success| {
        let ended = {
            let mut left = left.lock().unwrap_or_else(|broken| broken.into_inner());
            left.0 -= 1;
            left.1 &= success;
            (left.0 == 0).then_some(left.1)
        };
        if let Some(ok) = ended {
            #[cfg(any(target_os = "macos", windows))]
            app.get_mut::<BusyProfiles>().0.remove(&pending);
            done(app, tx, ok);
        }
    });
    for environment in servers {
        let finish = finish.clone();
        let payload = json!({ "profileId": profile });
        app.call(&environment, "preview.clearProfile", payload, move |app, tx, answer| {
            finish(app, tx, answer.is_ok());
        });
    }
    #[cfg(any(target_os = "macos", windows))]
    if let Some(handle) = app.handle.clone() {
        t3_preview::clear_profile(app, tx, profile, remove, move |ok| {
            let finish = finish.clone();
            handle.update(move |app: &mut App, tx: &mut Tx| finish(app, tx, ok));
        });
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = remove;
}

fn ask_to_clear(app: &mut App, tx: &mut Tx, profile: &BrowserProfile) {
    let name = profile.name.clone();
    let title = t3_prefs::t!(app, "Clear “{name}”’s cookies and cache?", name = name.clone());
    let about = "You are signed out of its sites. Server browser tabs open in this profile close \
                 now.";
    let id = profile.id.clone();
    let question = Confirm::new(title)
        .body(t(app, about, &[]))
        .action(t(app, "Clear data", &[]))
        .danger()
        .on_confirm(move |app, tx| {
            let name = name.clone();
            clear(app, tx, &id, false, move |app, tx, ok| {
                let said = if ok {
                    let words = "Cleared {name}'s cookies and cache";
                    Toast::success(t(app, words, &[("name", name.clone().into())]))
                } else {
                    let words = "Could not clear {name}'s data";
                    Toast::error(t(app, words, &[("name", name.clone().into())]))
                };
                toast(app, tx, said);
            });
        });
    confirm(app, tx, question);
}

fn ask_to_remove(app: &mut App, tx: &mut Tx, profile: &BrowserProfile) {
    let title = t3_prefs::t!(app, "Remove “{name}”?", name = profile.name.clone());
    let about = "Its tabs close and its cookies and logins are deleted.";
    let id = profile.id.clone();
    let question = Confirm::new(title)
        .body(t(app, about, &[]))
        .action(t(app, "Remove profile", &[]))
        .danger()
        .on_confirm(move |app, tx| {
            let own = id.clone();
            clear(app, tx, &id, true, move |app, tx, ok| {
                if !ok {
                    let words = "Profile data could not be deleted. Try again.";
                    let words = t(app, words, &[]);
                    return toast(app, tx, Toast::error(words));
                }
                client::update(app, tx, |settings| {
                    settings.browser_profiles.retain(|profile| profile.id != own);
                    if settings.browser_default_profile_id == own {
                        settings.browser_default_profile_id = DEFAULT.into();
                    }
                });
            });
        });
    confirm(app, tx, question);
}

#[cfg(any(target_os = "macos", windows))]
pub(super) fn register(app: &mut App) {
    app.insert(BusyProfiles::default());
    app.insert_per_window::<ImportPicker>();
}

#[cfg(any(target_os = "macos", windows))]
const IMPORT: &str = "browser-import";

#[cfg(any(target_os = "macos", windows))]
#[derive(Default)]
struct ImportPicker {
    request: t3_store::Id,
    target: String,
    choices: Option<Vec<(String, String, t3_preview::ImportSourceProfile)>>,
    selected: Option<usize>,
}

#[cfg(any(target_os = "macos", windows))]
fn choose_source(app: &mut App, tx: &mut Tx, id: &str) {
    let Some(handle) = app.handle.clone() else { return };
    if profile_busy(app, id) || !t3_preview::can_import(app, id) {
        return;
    }
    let request = t3_store::new_id();
    *app.get_mut::<ImportPicker>() =
        ImportPicker { request: request.clone(), target: id.to_owned(), ..Default::default() };
    t3_ui::open(app, tx, IMPORT);
    let window = app.window().cloned();
    std::thread::spawn(move || {
        let mut choices = Vec::new();
        for source in t3_preview::import_sources() {
            for profile in source.profiles {
                choices.push((source.id.clone(), source.name.clone(), profile));
            }
        }
        handle.update(move |app: &mut App, _| {
            app.within(window.as_ref(), |app| {
                if app.window() == window.as_ref()
                    && t3_ui::is_open(app, IMPORT)
                    && app.get::<ImportPicker>().request == request
                {
                    app.get_mut::<ImportPicker>().choices = Some(choices);
                }
            });
        });
    });
}

#[cfg(any(target_os = "macos", windows))]
fn import_dialog(app: &App) {
    use t3_ui::{Dialog, Select};
    Dialog::new(IMPORT, t(app, "Import sign-ins", &[])).build(app, |dialog| {
        let picker = app.get::<ImportPicker>();
        let dismiss = |app: &mut App, _: &mut Tx| *app.get_mut::<ImportPicker>() = ImportPicker::default();
        let cancel = Button::new(t(app, "Cancel", &[])).key("browser-import-cancel")
            .on_press(move |app, tx| {
                dismiss(app, tx);
                t3_ui::close(app, tx, IMPORT);
            });
        let dialog = dialog.action(cancel).on_close(dismiss);
        let Some(target) = client::settings(app).browser_profiles.iter().find(|p| p.id == picker.target)
            .filter(|_| t3_preview::can_import(app, &picker.target)) else {
            return dialog.description(t(app, "This profile is no longer available for import.", &[]));
        };
        let Some(choices) = &picker.choices else {
            return dialog.description(t(app, "Looking for browser profiles…", &[]));
        };
        if choices.is_empty() {
            return dialog.description(t(app, "No browser profiles found on this computer.", &[]));
        }
        let label = t(app, "Choose a browser profile", &[]);
        let mut select = Select::new("browser-import-source", &label).placeholder(label).fill_width();
        for (index, (_, browser, profile)) in choices.iter().enumerate() {
            select = select.option(index.to_string(), format!("{browser} ({})", profile.name));
        }
        if let Some(index) = picker.selected {
            select = select.current(index.to_string());
        }
        let select = select.on_change(|app, id, _| {
            app.get_mut::<ImportPicker>().selected = id.parse().ok();
        });
        let about = t3_prefs::t!(app,
            "This copies cookies for all sites from the selected browser profile into “{name}” on this computer. Existing sign-ins can be replaced.",
            name = target.name.clone()
        );
        dialog.description(about).child(select.build(app)).action(
            Button::new(t(app, "Import", &[])).key("browser-import-confirm").primary()
                .disabled(picker.selected.is_none() || profile_busy(app, &picker.target))
                .on_press(confirm_import)
        )
    });
}

#[cfg(any(target_os = "macos", windows))]
fn confirm_import(app: &mut App, tx: &mut Tx) {
    let picker = std::mem::take(app.get_mut::<ImportPicker>());
    t3_ui::close(app, tx, IMPORT);
    let (Some(choices), Some(index)) = (picker.choices, picker.selected) else { return };
    let Some((id, name, profile)) = choices.get(index) else { return };
    let pending = picker.target.clone();
    if !app.get_mut::<BusyProfiles>().0.insert(pending.clone()) {
        return;
    }
    let name = name.clone();
    let window = app.window().cloned();
    t3_preview::import_cookies(
        app,
        tx,
        &picker.target,
        id,
        &profile.directory,
        move |app, tx, result| {
            app.get_mut::<BusyProfiles>().0.remove(&pending);
            app.within(window.as_ref(), |app| {
                if app.window() == window.as_ref() {
                    toast(app, tx, import_toast(app, &name, result));
                }
            });
        },
    );
}

#[cfg(any(target_os = "macos", windows))]
fn import_toast(
    app: &App,
    source_name: &str,
    result: Result<t3_preview::ImportSummary, t3_preview::ImportError>,
) -> Toast {
    match result {
        Ok(summary) if summary.imported > 0 => Toast::success(t3_prefs::t!(
            app,
            "Imported sign-ins from {name}",
            name = source_name.to_owned()
        )),
        Ok(summary) if summary.skipped > 0 => Toast::error(t3_prefs::t!(
            app,
            "Could not import sign-ins from {name}.",
            name = source_name.to_owned()
        )),
        Ok(_) => Toast::error(t3_prefs::t!(
            app,
            "No sign-ins to import from {name}",
            name = source_name.to_owned()
        )),
        Err(error) => Toast::error(import_error(app, source_name, error)),
    }
}

#[cfg(any(target_os = "macos", windows))]
fn import_error(app: &App, source_name: &str, error: t3_preview::ImportError) -> String {
    use t3_preview::ImportError;
    match error {
        ImportError::DestinationUnavailable => {
            t(app, "This profile is no longer available for import.", &[])
        }
        ImportError::NeedsFullDiskAccess => t(
            app,
            "Give T3 Code Full Disk Access in System Settings → Privacy & Security, then retry.",
            &[],
        ),
        ImportError::NeedsKeychainApproval | ImportError::KeychainUnavailable => {
            t(app, "Needs Keychain access to read its cookies.", &[])
        }
        ImportError::KeychainItemMissing => t(
            app,
            "No encryption key in your Keychain. Sign in to that browser once, then retry.",
            &[],
        ),
        ImportError::UnsupportedPlatform => {
            t(app, "Importing from this browser isn’t possible on this platform.", &[])
        }
        ImportError::NotInstalled | ImportError::UnknownSourceProfile => {
            t(app, "That browser is no longer available to import from.", &[])
        }
        ImportError::ReadFailed => {
            t3_prefs::t!(app, "Could not read {name}’s cookies.", name = source_name.to_owned())
        }
    }
}

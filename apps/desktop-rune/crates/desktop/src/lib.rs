//! What surrounds the window: its frame and place, the application menu, quitting, links,
//! updates and window snapshots.

mod crash;
mod links;
mod menu;
mod presence;
mod quit;
#[cfg(target_os = "macos")]
mod secure_input;
mod shortcut;
mod snapshot;
mod sound;
mod updates;
mod window;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
mod xauth;

use rune::{Key, KeyEvent, Mods, SharedWindowSpec, Tx};
use t3_core::{App, activity};

pub use links::{
    AppLink, WebLink, app_id, link_prompt, show_thread, shows_as_written, take_pairing_link,
};
pub use menu::keep_from_menu;
pub use shortcut::{GlobalShortcut, listen as listen_everywhere};
pub use snapshot::{
    capture_window, set_snapshot_target, snapshot_available, snapshot_keys, snapshot_problem,
};
pub use sound::{Sound, play as play_sound};
#[doc(hidden)]
pub use updates::pretend as pretend_update;
pub use updates::{
    UpdateChanged, UpdateStatus, Updates, check as check_for_updates, install as install_update,
    prepare as prepare_update, release_notes, review as review_update, updates,
};
pub use window::{
    NAME, initial_size, is_focused, reset_zoom, scale, set_taskbar, thread_title, zoom_in, zoom_out,
};

/// The executable that will still exist when this AppImage is unmounted.
pub fn launcher_path() -> std::io::Result<std::path::PathBuf> {
    updates::app_image().map_or_else(std::env::current_exe, Ok)
}

/// One of the app's windows came to the front.
pub struct WindowFocused;

/// A window lost keyboard focus, including when another app window took it.
pub struct WindowBlurred;

/// The modifier keys held in this window changed.
pub struct ModifiersChanged(pub Mods);

/// The main window closed, possibly leaving the app running.
pub struct WindowClosed;

/// The app is about to end.
pub struct Quitting;

type OnKey = fn(&mut App, &KeyEvent, &mut Tx) -> bool;

/// The key handler that was there before this crate put its own in front.
struct Keys(Option<OnKey>);

pub fn register(app: &mut App) {
    window::register(app);
    links::register(app);
    sound::register(app);
    snapshot::register(app);
    updates::register(app);
    menu::register(app);
    presence::register(app);
    quit::register(app);
    let previous = app.on_key.replace(on_key);
    app.insert(Keys(previous));
}

/// A firmware framebuffer cannot accelerate Rune. Probing Vulkan on these hosts
/// loads a software rasterizer that stays resident even when Rune keeps painting
/// on the CPU. Keep automatic selection for unknown devices and driver overrides.
#[cfg(target_os = "linux")]
fn simple_framebuffer_only() -> bool {
    if [
        "RUNE_CPU_FIRST",
        "RUNE_GPU_BACKEND",
        "WGPU_ADAPTER_NAME",
        "WGPU_BACKEND",
        "VK_DRIVER_FILES",
        "VK_ADD_DRIVER_FILES",
        "VK_ICD_FILENAMES",
    ]
    .iter()
    .any(|name| std::env::var_os(name).is_some())
        || ["/dev/nvidiactl", "/dev/dxg"].iter().any(|path| std::path::Path::new(path).exists())
    {
        return false;
    }
    let Ok(devices) = std::fs::read_dir("/sys/class/drm") else { return false };
    let mut found = false;
    for device in devices {
        let Ok(device) = device else { return false };
        let name = device.file_name();
        let Some(name) = name.to_str() else { return false };
        if name.starts_with("renderD") {
            return false;
        }
        if name.strip_prefix("card").is_some_and(|n| n.parse::<u32>().is_ok()) {
            if !std::fs::read_link(device.path().join("device/driver"))
                .is_ok_and(|path| path.ends_with("simple-framebuffer"))
            {
                return false;
            }
            found = true;
        }
    }
    found
}

/// Window-level wiring that has to happen before the app starts. A second copy of the app ends
/// here, after handing its links to the first.
pub fn configure(app: rune::App<App>) -> rune::App<App> {
    // Short-lived connection threads otherwise leave many glibc arenas
    // resident after handing off their sockets. Leave room for the four RPC
    // workers to decode snapshots alongside the UI and renderer.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if std::env::var_os("MALLOC_ARENA_MAX").is_none()
        && std::env::var_os("GLIBC_TUNABLES").is_none()
    {
        // SAFETY: arena configuration is process-wide and set before spawning threads.
        unsafe { libc::mallopt(libc::M_ARENA_MAX, 8) };
    }
    // Before anything here starts a thread.
    #[cfg(target_os = "linux")]
    xauth::prepare();
    #[cfg(target_os = "linux")]
    let app = if !rune::is_headless() && simple_framebuffer_only() {
        app.cpu_first(rune::CpuFirst::Only)
    } else {
        app
    };
    #[cfg(target_os = "macos")]
    updates::before_launch();
    #[cfg(windows)]
    windows::check_install();
    let app = links::configure(app);
    #[cfg(target_os = "macos")]
    updates::mark_started();
    #[cfg(target_os = "macos")]
    if !rune::is_headless() {
        secure_input::watch_deactivation();
    }
    let app = crash::configure(app);
    let app = window::configure(app);
    let input = app.handle();
    let app = app.on_window_pointer(move |_| activity::touched(&input));
    // On a Mac closing the window is not quitting: agents go on, and the Dock brings it back.
    let app = if cfg!(target_os = "macos") { app.keep_running() } else { app };
    app.standard_menus()
        .on_key_up_capture(quit::on_key_up)
        .on_modifiers(on_modifiers)
        .on_quit_key(quit::on_quit_key)
        .on_focus(on_focus)
        .on_reopen(|app: &mut App, _, _| {
            raise(app);
            true
        })
        .on_close(closed)
        .on_quit(|app: &mut App, tx: &mut Tx| {
            app.emit(tx, Quitting);
            window::flush(app);
            t3_prefs::flush(app);
        })
        .on_quit_cleanup(t3_backend::QUIT_LIMIT, t3_backend::quit)
}

/// Hiding to the tray skips the normal close callback.
pub fn closed(app: &mut App, tx: &mut Tx) {
    app.get_mut::<window::Window>().focused = false;
    presence::changed(app);
    app.emit(tx, WindowClosed);
    window::flush(app);
    t3_prefs::flush(app);
}

/// Brings the window in front of other apps, also when it was closed or minimized.
pub fn raise(app: &App) {
    if let Some(window) = &app.handle {
        window.open();
    }
}

fn on_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    if let Some(window) = &app.handle {
        activity::touched(window);
    }
    if !matches!(event.key, Key::Modifier { .. }) {
        menu::disarm(app);
    }
    quit::on_key(app, event, tx)
        || app.get::<Keys>().0.is_some_and(|next| next(app, event, tx))
        || menu::on_key(app, event, tx)
}

fn on_modifiers(app: &mut App, mods: Mods, tx: &mut Tx) {
    app.emit(tx, ModifiersChanged(mods));
    app.emit(tx, mods);
    quit::on_modifiers(app, mods, tx);
    menu::on_modifiers(app, mods, tx);
}

/// The frame, keys and focus of the main window, for another window of the app.
pub fn configure_window(app: &App, spec: SharedWindowSpec<App>) -> SharedWindowSpec<App> {
    let spec = match app.handle.clone() {
        Some(input) => spec.on_window_pointer(move |_| activity::touched(&input)),
        None => spec,
    };
    spec.titlebar(window::titlebar(1.0))
        .on_key_capture(on_key)
        .on_key_up_capture(quit::on_key_up)
        .on_mods(on_modifiers)
        .on_focus(on_focus)
}

fn on_focus(app: &mut App, focused: bool, tx: &mut Tx) {
    if !focused {
        app.emit(tx, WindowBlurred);
    }
    // Going from one window to another can report the new focus before the lost one.
    if !focused && !app.is_front() {
        return;
    }
    let was_focused = std::mem::replace(&mut app.get_mut::<window::Window>().focused, focused);
    if focused {
        app.set_front();
        app.emit(tx, WindowFocused);
        // The initial focus event would cancel connections still opening at launch.
        if !was_focused {
            t3_backend::wake(app);
        }
    } else {
        #[cfg(target_os = "macos")]
        secure_input::window_blurred();
        presence::changed(app);
        app.emit(tx, Mods::default());
        menu::disarm(app);
        quit::cancel(app, tx);
    }
}

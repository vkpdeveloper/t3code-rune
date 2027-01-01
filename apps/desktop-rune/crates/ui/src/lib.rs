//! The app's widgets: icons, buttons, fields, menus, dialogs, toasts and settings rows, with their
//! motion. Everything takes `&App`, so colours and sizes come from the theme.
//!
//! Popups keep their own open state under the key you give them, so a view only describes them:
//!
//! ```ignore
//! let trigger = Button::icon(Icon::Ellipsis, "More actions").key("thread-more").build(app);
//! menu(app, "thread-menu", trigger, |menu| {
//!     menu.item(MenuItem::new("Rename").icon(Icon::Pencil).on_select(|app, tx| rename(app, tx)))
//!         .separator()
//!         .item(MenuItem::new("Delete").icon(Icon::Trash2).danger().on_select(|app, tx| {
//!             confirm(app, tx, Confirm::new("Delete thread?").action("Delete").danger().on_confirm(delete));
//!         }))
//! })
//! ```

mod actions;
mod avatar;
mod badge;
mod button;
mod dialog;
mod field;
pub mod font;
mod icons;
mod layout;
mod live_refresh;
mod look;
mod menu;
pub mod motion;
mod popover;
mod qr;
mod search_menu;
mod select;
mod settings;
mod state;
mod status;
pub mod swipe;
pub mod tab_strip;
mod toast;
mod toggles;

pub use actions::*;
pub use avatar::*;
pub use badge::*;
pub use button::*;
pub use dialog::*;
pub use field::*;
pub use icons::*;
pub use layout::*;
pub use live_refresh::{keep_fresh, refresh_page};
pub use menu::*;
pub use popover::*;
pub use qr::*;
use rune::Color;
/// Where a popup sits beside its trigger.
pub use rune_kit::Placement;
pub use search_menu::{open_search_menu, search_menu};
pub use select::*;
pub use settings::*;
pub use state::{any_open, close, is_open, open, toggle};
pub use status::*;
use t3_core::intent::ModalChanged;
use t3_core::{App, Slot};
pub use toast::*;
pub use toggles::*;

// Build kit controls disabled first so they omit their input handlers and popup.
fn explain_disabled(control: rune::El, reason: Option<String>) -> rune::El {
    match reason {
        Some(why) => control.disabled(false).focusable(true).aria_disabled(true).help(why),
        None => control,
    }
}

pub fn register(app: &mut App) {
    look::apply(app);
    app.insert_per_window::<state::Ui>();
    live_refresh::register(app);
    app.on::<ModalChanged>(|app, _, _| state::close_all(app));
    app.fill(Slot::Overlay("ui"), look::overlay);
}

/// A colour from `0xRRGGBB`, for data that carries its own (brand marks, labels, file types).
pub fn rgb(hex: u32) -> Color {
    Color::srgb_u8((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Key, KeyEvent, Mods, col};

    #[test]
    fn explained_controls_take_focus_without_running_the_action() {
        let size = (420.0, 300.0);
        let scene =
            rune::App::new(rune::AppSpec::new("Controls", size, App::default, |app, cx| {
                let why = || Some("Locked".to_owned());
                let button = Button::icon(Icon::Plus, "Add")
                    .key("add")
                    .disabled_because(why())
                    .on_press(|_, _| panic!("blocked button"))
                    .build(app);
                let toggle = Toggle::new("enabled", "Enabled", false)
                    .disabled_because(why())
                    .on_change(|_, _, _| panic!("blocked switch"))
                    .switch(app);
                let check = Toggle::new("secret", "Secret", true)
                    .disabled_because(why())
                    .on_change(|_, _, _| panic!("blocked checkbox"))
                    .checkbox(app);
                let select = Select::new("model", "Model")
                    .option("a", "First")
                    .disabled_because(why())
                    .on_change(|_, _, _| panic!("blocked select"))
                    .build(app);
                let dictionary = SettingsRow::new("dictionary", "Dictionary")
                    .locked(Some("Managed by your organization.".into()))
                    .below(Button::new("Add word").disabled(true).build(app))
                    .build(app);
                app.compose(
                    col().w_full().children([button, toggle, check, select, dictionary]),
                    cx,
                )
            }));
        let mut rt = scene.headless_runtime(size, Env::default());
        register(&mut rt.state);
        let _ = rt.frame(1.0 / 60.0);
        let tree = rt.accessibility_tree();
        let (_, lock) = tree
            .nodes
            .iter()
            .find(|(_, node)| node.author_id() == Some("dictionary-lock"))
            .unwrap();
        assert_eq!(lock.label(), Some("Dictionary"));
        assert_eq!(lock.description(), Some("Managed by your organization."));
        let bounds = lock.bounds().unwrap();
        assert!(bounds.width() >= 24.0 && bounds.height() >= 24.0);
        for expected in ["add", "enabled", "secret", "model-trigger", "dictionary-lock"] {
            for key in [Key::Tab, Key::Enter] {
                for _ in 0..3 {
                    let _ = rt.frame(1.0 / 60.0);
                }
                rt.key(KeyEvent { key, mods: Mods::NONE });
                let _ = rt.frame(1.0 / 60.0);
                rt.update(move |_, tx| assert_eq!(tx.focused(), Some(expected)));
            }
        }
    }
}

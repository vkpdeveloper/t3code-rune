//! Bots: chat, details, dialogs, reactions, watches (not the desktop pets).

mod bubbles;
mod chat;
mod clock;
mod composer;
mod copy;
mod data;
mod details;
mod dialogs;
mod events;
mod files;
mod guests;
mod header;
mod list;
mod model;
pub mod notices;
mod ok_card;
mod page;
mod pet_jobs;
mod pets;
mod reactions;
mod reply;
pub use reply::response_record;
mod rows;
mod rules;
mod started_by;
mod strip;
pub mod tab;

use std::collections::BTreeSet;

use rune::{El, Tx};
use t3_core::{App, EnvironmentId, Route, Slot, ThreadRef, intent};

pub use guests::{Note, NotesChanged, here, note_row, notes};
pub use list::{section as sidebar_section, unread_badge};
pub use pets::hold_still;
pub use started_by::{started_by_mark, started_by_tag};
pub use t3_pets::{portrait, sheet_bytes as sheet};
pub use t3_settings_connections::bots::enabled;

use data::BotRef;

pub fn register(app: &mut App) {
    data::register(app);
    guests::register(app);
    app.insert(pets::Sheets::default());
    app.insert(t3_timeline_user::ShownItems(rows::shown_in_chat));
    app.on::<intent::Navigate>(|app, tx, to| {
        data::navigated(app, tx, &to.0);
        if let Route::Thread(thread) = &to.0 {
            notices::opened(app, tx, thread);
        }
    });
    app.on::<t3_store::ShellChanged>(|app, tx, _| {
        tab::stir(app, tx);
        notices::review(app, tx);
    });
    app.on::<t3_store::MessageSending>(|app, tx, sending| composer::follow(app, tx, &sending.0));
    app.on::<intent::OpenPanel>(|app, tx, open| events::panel_opened(app, tx, &open.thread));
    app.fill(Slot::Page("bots"), page::view);
    app.fill(Slot::Overlay("bots"), dialogs::draw);
}

/// Whether this thread is a bot's chat, which opens on the bots page.
pub fn is_bot_thread(app: &App, thread: &ThreadRef) -> bool {
    data::bot_of_thread(app, thread).is_some()
}

/// The bots' chats, which the bots section lists in place of the thread lists.
pub fn chat_threads(app: &App) -> BTreeSet<ThreadRef> {
    data::all(app).map(|(at, bot)| data::thread_of(&at, bot)).collect()
}

/// Supplied by the tabs, whose bar has the tools of every chat while this is true.
pub struct ToolsAbove(pub fn(&App) -> bool);

fn has_tools_above(app: &App) -> bool {
    app.try_get::<ToolsAbove>().is_some_and(|above| (above.0)(app))
}

/// Whether the details beside a bot's chat are open, where every other chat has its right panel.
/// None when the bots page is not on screen.
pub fn details_open(app: &App) -> Option<bool> {
    (app.route == Route::Page("bots")).then(|| details::is_open(app))
}

pub fn toggle_details(app: &mut App, tx: &mut Tx) {
    let open = details::is_open(app);
    details::set_open(app, tx, !open);
}

/// The bar above a bot's thread while it shows everything the bot did. `details` is the button for
/// the thread's details, for a window without tabs.
pub fn work_header(app: &App, thread: &ThreadRef, details: El) -> Option<El> {
    let at = data::bot_of_thread(app, thread)?;
    let bot = data::bot(app, &at)?;
    Some(header::bar(app, &at, bot, header::Shows::Work, details))
}

/// Shows a bot's chat on the bots page.
pub fn open(app: &mut App, tx: &mut Tx, environment: &EnvironmentId, bot: &str) {
    list::go_to(app, tx, BotRef { environment: environment.clone(), bot: bot.into() });
}

/// Opens "New bot".
pub fn open_create(app: &mut App, tx: &mut Tx) {
    dialogs::create::open(app, tx);
}

/// Opens a bot's settings.
pub fn open_settings(app: &mut App, tx: &mut Tx, environment: &EnvironmentId, bot: &str) {
    let at = BotRef { environment: environment.clone(), bot: bot.into() };
    dialogs::settings::open(app, tx, &at);
}

/// A bot's own chat is not watched. Scenes may run without bots.
pub fn can_watch(app: &App, thread: &ThreadRef) -> bool {
    app.try_get::<data::Bots>().is_some()
        && enabled(app, &thread.environment)
        && !is_bot_thread(app, thread)
        && data::all(app).next().is_some()
}

pub fn watch_item(app: &App, thread: &ThreadRef) -> Option<t3_ui::MenuItem> {
    if !can_watch(app, thread) {
        return None;
    }
    let thread = thread.clone();
    Some(
        t3_ui::MenuItem::new(t3_prefs::t(app, "Watch with a bot…", &[]))
            .icon(t3_ui::Icon::Eye)
            .on_select(move |app, tx| open_watch(app, tx, &thread)),
    )
}

/// Opens "Watch with a bot" for a thread.
pub fn open_watch(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    dialogs::watch::open(app, tx, thread, None);
}

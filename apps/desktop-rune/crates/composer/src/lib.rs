//! The composer: writing a message, sending it, stopping the agent, and starting threads.
//!
//! It keeps a draft per thread. Neighbours reach it with [`text`], [`set_text`], [`insert`],
//! [`focus`] and [`new_thread`], or without depending on it through `intent::InsertText` and
//! `intent::AddContext`.

mod anywhere;
mod balance;
mod chips;
mod citation;
mod clones;
mod commands;
mod compact;
mod dictation;
mod draft;
mod drops;
pub use drops::{drop_thread, hold_thread};
mod folders;
mod goal;
mod history;
mod home;
mod input;
mod limits;
mod markdown;
mod nearly;
pub mod notes;
mod notices;
mod offline;
mod queued;
mod reply;
mod saved;
mod secrets;
mod send;
mod stop;
mod suggestion;
mod tokens;
mod typing;
mod unsent;
mod view;
mod welcome;
mod workspace;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use rune::{Live, TextEdit, Tx};
use t3_core::{App, EnvironmentId, Route, Slot, ThreadRef, intent};
use t3_prefs::client;

pub use anywhere::{paste_anywhere, type_anywhere};
use draft::Draft;
pub use limits::fallback;
pub use nearly::nearly;
pub use offline::Away;
pub use reply::{lead, reply_to};
pub use saved::save_all as save_drafts;
pub use send::{resume, send_apart, send_words, side_chat_blocked, start_side_chat, try_again};
pub use stop::{is_stopping, stop, stop_background};
pub use unsent::{Unsent, discard_if_blank, discard_unsent, first_line, is_blank, unsent};
pub use view::{drop_target, embedded, width};
pub use workspace::MissingWorkspace;

#[derive(Default)]
pub(crate) struct Composer {
    pub drafts: HashMap<ThreadRef, Draft>,
    /// The sender owns these records until the message succeeds or goes back into a draft.
    pub sending: Vec<std::sync::Weak<serde_json::Value>>,
    /// The drafts of threads whose queued message is being edited.
    pub aside: HashMap<ThreadRef, queued::Aside>,
    /// New threads being written, one per project and group. The home page shows the first.
    pub homes: Vec<home::Home>,
    pub preparing: HashSet<input::Worktree>,
    pub forcing: HashSet<ThreadRef>,
    pub stops: HashMap<ThreadRef, stop::Stop>,
    /// Sends that wait for their attachments.
    pub held: HashMap<ThreadRef, send::How>,
    /// New threads whose least busy machine is being looked for.
    pub checks: HashMap<ThreadRef, balance::Check>,
    /// Sends waiting for a machine choice or its worktree commands. Edits cancel the wait.
    pub finding: HashMap<ThreadRef, t3_store::Id>,
    /// Threads being resumed.
    pub resuming: HashSet<ThreadRef>,
    /// Waiting for the server to accept /compact before queuing the prompt.
    pub compacting: HashSet<ThreadRef>,
    pub dictation: dictation::Dictation,
    pub suggestion: suggestion::Suggestion,
    /// The thread that shows its usage limits.
    pub limits: Option<ThreadRef>,
    /// The used up allowance whose fallback notice was closed.
    pub quiet_fallback: Option<(String, Option<i64>)>,
    /// What was said about a full account or conversation, and read.
    pub read: nearly::Read,
    /// What the message box says about it now, by thread.
    pub told: RefCell<HashMap<ThreadRef, nearly::Signal>>,
    /// Only the composer that requested a plain paste may bypass key detection.
    pub paste_as_text: Option<ThreadRef>,
    pub rich: bool,
    /// The message someone types in now, and when they last did. None after a pause.
    pub typed: Option<(ThreadRef, Instant)>,
    /// Shown for the moment before a thread's draft exists.
    pub blank: TextEdit,
    /// Whether something covers a thread's composer, see [`covered_when`].
    pub covered: Option<fn(&App, &ThreadRef) -> bool>,
}

/// The home page, which was on screen already, shows another new thread.
pub struct NewThreadShown;

#[derive(Default)]
struct EditorMotion {
    over: Option<ThreadRef>,
    /// How tall each thread's text is, moving while it gets or loses a line.
    pub rooms: RefCell<HashMap<ThreadRef, Live<f32>>>,
    /// Where each editor on screen stands.
    pub places: RefCell<HashMap<ThreadRef, Live<[f32; 4]>>>,
}

impl Composer {
    pub fn draft_mut(&mut self, thread: &ThreadRef) -> &mut Draft {
        let rich = self.rich;
        self.drafts.entry(thread.clone()).or_insert_with(|| Draft::new("", Vec::new(), rich))
    }
}

fn keeps_machine(app: &App, thread: &ThreadRef) -> Option<&'static str> {
    if t3_attachments::count(app, thread) > 0 {
        return Some("Remove attachments from this draft to switch machines.");
    }
    secrets::machine_lock(app, thread).or_else(|| {
        t3_terminal::has_sessions(app, thread)
            .then_some("Close this draft’s terminal sessions to switch machines.")
    })
}

fn keeps_project(app: &App, thread: &ThreadRef) -> Option<&'static str> {
    t3_terminal::has_sessions(app, thread)
        .then_some("Close this draft’s terminal sessions to switch projects.")
}

/// Tells when the side panel covers a thread's composer, which then takes no keys meant for nobody.
pub fn covered_when(app: &mut App, covered: fn(&App, &ThreadRef) -> bool) {
    app.get_mut::<Composer>().covered = Some(covered);
}

pub fn register(app: &mut App) {
    let composer = Composer {
        drafts: saved::load(app).into_iter().collect(),
        homes: home::load(app),
        rich: client::settings(app).composer_rich_text_enabled,
        ..Composer::default()
    };
    app.insert(composer);
    app.insert_per_window::<send::approval::Review>();
    app.insert(t3_core::HomeThread(|app| {
        current(app).filter(|thread| t3_branch::project_folder(app, thread).is_some())
    }));
    app.insert_per_window::<EditorMotion>();
    app.fill(Slot::Composer, view::composer);
    t3_composer_layer::provide(app, notices::rows);
    t3_branch::keep_machine_while(app, keeps_machine);
    t3_branch::keep_project_while(app, keeps_project);
    citation::register(app);
    clones::register(app);
    commands::register(app);
    dictation::register(app);
    app.on(folders::added);
    home::register(app);
    input::register(app);
    nearly::register(app);
    workspace::register(app);
    offline::register(app);
    send::register(app);
    stop::register(app);
    suggestion::register(app);
    app.on::<intent::ComposeTask>(|app, tx, draft| {
        let thread = match &draft.target {
            intent::DraftTarget::Project { environment, project } => {
                let thread = home::start_in_tab(app, tx, environment, project);
                t3_branch::start_in_project(app, &thread);
                thread
            }
            intent::DraftTarget::Thread(thread) => {
                let edit = &mut app.get_mut::<Composer>().draft_mut(thread).edit;
                edit.set_caret(edit.text.len());
                thread.clone()
            }
        };
        for (label, body) in &draft.context {
            input::add_context(app, tx, &thread, label, body);
        }
        if !draft.prompt.is_empty() {
            insert(app, tx, &thread, &draft.prompt);
        }
        match draft.target {
            intent::DraftTarget::Project { .. } => show_draft(app, tx, &thread),
            intent::DraftTarget::Thread(_) => focus(app, tx, &thread),
        }
    });
    app.on::<intent::InsertText>(|app, tx, it| {
        insert(app, tx, &it.thread, &it.text);
        focus(app, tx, &it.thread);
    });
    app.on::<t3_requests::LeftOver>(|app, tx, it| {
        input::append(app, tx, &it.thread, &it.text, None);
        focus(app, tx, &it.thread);
    });
    app.on::<intent::AddContext>(|app, tx, it| {
        notes::add(app, tx, &it.thread, &it.label, &it.body);
    });
    app.on::<intent::Navigate>(|app, tx, it| {
        saved::save_all(app);
        if matches!(it.0, Route::Home | Route::Thread(_)) {
            home::ensure(app, tx);
            if let Some(thread) = current(app) {
                focus(app, tx, &thread);
            }
        }
    });
    app.on::<client::ClientSettingsChanged>(|app, _, _| {
        let rich = client::settings(app).composer_rich_text_enabled;
        let composer = app.get_mut::<Composer>();
        if std::mem::replace(&mut composer.rich, rich) != rich {
            let aside = composer.aside.values_mut().map(|aside| &mut aside.draft);
            for draft in composer.drafts.values_mut().chain(aside) {
                let (keys, reply) = (std::mem::take(&mut draft.keys), draft.reply.take());
                *draft = Draft::new(&draft.prompt(), std::mem::take(&mut draft.contexts), rich);
                (draft.keys, draft.reply) = (keys, reply);
            }
        }
    });
}

/// The thread whose composer is on screen: the open one, or on the home page the new one.
pub fn current(app: &App) -> Option<ThreadRef> {
    match &app.route {
        Route::Home => home::current(app).map(home::Home::thread_ref),
        _ => t3_core::ChatPane::Main.thread(app).cloned(),
    }
}

/// What is written in a thread's composer, as the prompt it would send.
pub fn text(app: &App, thread: &ThreadRef) -> String {
    app.get::<Composer>().drafts.get(thread).map(Draft::prompt).unwrap_or_default()
}

pub fn is_empty(app: &App, thread: &ThreadRef) -> bool {
    app.get::<Composer>().drafts.get(thread).is_none_or(Draft::is_empty)
}

/// Replaces what is written. Undo brings it back.
pub fn set_text(app: &mut App, tx: &mut Tx, thread: &ThreadRef, text: &str) {
    let all = 0..app.get_mut::<Composer>().draft_mut(thread).edit.text.len();
    input::replace(app, tx, thread, all, text);
}

/// Types into a composer at the cursor.
pub fn insert(app: &mut App, tx: &mut Tx, thread: &ThreadRef, text: &str) {
    let (start, end) = app.get_mut::<Composer>().draft_mut(thread).edit.range();
    input::replace(app, tx, thread, start..end, text);
}

/// Goes to what the message box writes now: the message, or the reply to an open request.
pub fn focus(app: &App, tx: &mut Tx, thread: &ThreadRef) {
    if !read_only(app, thread) {
        let reply = t3_requests::reply_key(app, thread);
        tx.focus_when_shown(reply.unwrap_or_else(|| view::field_key(thread)), false);
    }
}

/// Whether the thread asks something that is not on screen yet, as its conversation still loads. A
/// number pressed now is meant for that, and not the start of a message.
fn asks_soon(app: &App, thread: &ThreadRef) -> bool {
    let store = app.get::<t3_store::Store>();
    let asks = store.thread(thread).is_some_and(|it| it.pending_runtime_request.is_some());
    asks && store.detail(thread).is_none_or(|detail| !detail.is_loaded())
}

/// Whether nothing is written in what the box shows, which leaves the number keys to its rows.
fn is_box_empty(app: &App, thread: &ThreadRef) -> bool {
    match t3_requests::replying(app, thread) {
        Some(reply) => t3_requests::is_blank(app, thread, &reply),
        None => is_empty(app, thread),
    }
}

/// Opens the new thread page for a project, with whatever was written there before. Returns the
/// thread its first message will make.
pub fn new_thread(
    app: &mut App,
    tx: &mut Tx,
    environment: &EnvironmentId,
    project: &t3_store::Id,
) -> ThreadRef {
    new_thread_in_group(app, tx, environment, project, None)
}

pub fn new_thread_in_group(
    app: &mut App,
    tx: &mut Tx,
    environment: &EnvironmentId,
    project: &t3_store::Id,
    group: Option<&t3_store::ThreadGroup>,
) -> ThreadRef {
    let thread = home::start(app, tx, environment, project, group, false);
    show_draft(app, tx, &thread);
    thread
}

/// Begins one more new thread in the project, to show with [`resume_draft`]. `like` is the
/// conversation it takes its model, effort, permissions and kind of workspace from.
pub fn begin_in_tab(
    app: &mut App,
    tx: &mut Tx,
    environment: &EnvironmentId,
    project: &t3_store::Id,
    like: Option<&ThreadRef>,
) -> ThreadRef {
    let thread = home::start_in_tab(app, tx, environment, project);
    if let Some(like) = like {
        t3_branch::start_like(app, tx, &thread, like);
        t3_model_picker::start_like(app, &thread, like);
    }
    thread
}

/// Whether the thread waits for its first message.
pub fn is_unsent(app: &App, thread: &ThreadRef) -> bool {
    app.get::<Composer>().homes.iter().any(|home| home.thread_ref() == *thread)
}

/// A new thread's project.
pub fn unsent_project<'a>(app: &'a App, thread: &ThreadRef) -> Option<&'a t3_store::Id> {
    let homes = &app.get::<Composer>().homes;
    homes.iter().find(|home| home.thread_ref() == *thread).map(|home| &home.project)
}

pub fn resume_draft(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let homes = &mut app.get_mut::<Composer>().homes;
    let Some(at) = homes.iter().position(|home| home.thread_ref() == *thread) else { return };
    let home = homes.remove(at);
    home::open(app, tx, home);
    show_draft(app, tx, thread);
}

fn show_draft(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    if app.route == Route::Home {
        focus(app, tx, thread);
        tx.animated();
        app.emit(tx, NewThreadShown);
    } else {
        app.emit(tx, intent::Navigate(Route::Home));
    }
}

/// [`new_thread`] in another thread's project, to work on that thread's branch.
pub fn new_thread_on_branch(app: &mut App, tx: &mut Tx, other: &ThreadRef) {
    let Some(found) = app.get::<t3_store::Store>().thread(other).cloned() else { return };
    let thread = home::start(app, tx, &other.environment, &found.project_id, None, true);
    t3_branch::start_beside(app, tx, &thread, &found);
    show_draft(app, tx, &thread);
}

fn provider_agent<'a>(app: &'a App, thread: &ThreadRef) -> Option<&'a t3_store::Thread> {
    let store = app.get::<t3_store::Store>();
    store
        .thread(thread)
        .map(|t| &**t)
        .or_else(|| store.detail(thread).map(|d| &d.thread))
        .filter(|it| it.is_provider_subagent())
}

fn read_only(app: &App, thread: &ThreadRef) -> bool {
    app.get::<t3_store::Store>().is_peer_thread(thread) || provider_agent(app, thread).is_some()
}

fn focused(app: &App, tx: &Tx) -> Option<ThreadRef> {
    let thread = match t3_core::ChatPane::focused(tx) {
        t3_core::ChatPane::Main => current(app),
        side => side.thread(app).cloned(),
    }?;
    (!read_only(app, &thread)).then_some(thread)
}

pub fn add_thread(app: &mut App, tx: &mut Tx, parent: &ThreadRef, child: &ThreadRef) {
    let Some(it) = app.get::<t3_store::Store>().thread(child) else { return };
    if it.latest_user_message_at.is_none() || read_only(app, parent) {
        return;
    }
    let link = t3_composer_menus::thread_link(&child.environment, it);
    drops::context(app, tx, parent, link);
}

//! Sending: to a thread, to a new one, or to several at once.

mod apart;
pub(crate) mod approval;
mod tag;

use std::sync::Arc;
use std::time::Duration;

use rune::Tx;
use serde_json::Value;
use t3_core::{App, EnvironmentId, Route, RpcError, ThreadRef, intent};
use t3_model_picker::Choice;
use t3_prefs::client::{self, FollowUpBehavior};
use t3_prefs::server::capability;
use t3_prefs::t;
use t3_settings_system::voice;
use t3_store::{
    Attachment, Id, ItemBody, NewMessage, NewThread, SendMode, ShellChanged, Status, Store,
    Workspace, new_id,
};
use t3_ui::{Toast, after, toast};

pub use apart::{send_apart, send_words};

use crate::draft::Draft;
use crate::{
    Composer, balance, compact, dictation, home, input, limits, notices, offline, queued, reply,
    stop,
};

pub(crate) const ATTACHMENTS_ONLY: &str = "[User attached one or more files without additional text. Respond using the conversation context and the attached files.]";
const LIMIT: usize = 120_000;
const TITLE_LENGTH: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum How {
    Default,
    /// Queues where a message would steer, and the other way round.
    Alternate,
    /// Starts the thread without leaving the page.
    Background,
    AndNew,
    AndNext,
}

/// Why a message is still in the box after it was sent. Any edit calls it off.
pub(crate) enum Stuck {
    /// It goes when its machine is back.
    Offline(How),
    /// No machine is free, so the person picks one of these.
    NoMachine(How, Vec<balance::Busy>),
}

pub(crate) fn stuck<'a>(app: &'a App, thread: &ThreadRef) -> Option<&'a Stuck> {
    app.get::<Composer>().drafts.get(thread)?.stuck.as_ref()
}

/// Keeps the message where it is and says on the box what it waits for.
pub(crate) fn hold_back(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    why: Stuck,
    row: &'static str,
) {
    app.get_mut::<Composer>().draft_mut(thread).stuck = Some(why);
    t3_composer_layer::open(app, thread, row);
    tx.animated();
}

pub(crate) fn register(app: &mut App) {
    app.on::<ShellChanged>(|app, tx, ShellChanged(environment)| back(app, tx, environment));
}

/// Sends what waited for this machine, once it has told which threads it has. Before that a
/// thread would look like a new one.
fn back(app: &mut App, tx: &mut Tx, environment: &EnvironmentId) {
    let drafts = app.get::<Composer>().drafts.iter();
    let waiting = drafts.filter_map(|(thread, draft)| match draft.stuck {
        Some(Stuck::Offline(how)) if thread.environment == *environment => {
            Some((thread.clone(), how))
        }
        _ => None,
    });
    let waiting: Vec<(ThreadRef, How)> = waiting.collect();
    let is_ready = app.environments.contains_key(environment)
        && app.get::<Store>().shell(environment).is_some_and(|shell| shell.is_synchronized());
    if !is_ready {
        return;
    }
    for (thread, how) in waiting {
        app.get_mut::<Composer>().draft_mut(&thread).stuck = None;
        let is_elsewhere = crate::current(app).as_ref() != Some(&thread);
        // Much can have happened since, so it never takes the person to another page.
        let how = match how {
            _ if is_elsewhere && launches(app, &thread) => How::Background,
            How::Alternate => How::Alternate,
            _ => How::Default,
        };
        send(app, tx, &thread, how);
    }
}

/// A message keeps a thread here whose move still waited.
pub(crate) fn stays(app: &App, thread: &ThreadRef, moving: Option<Id>) {
    if let Some(moving) = moving {
        t3_machines::call_off_move(app, thread, &moving);
    }
}

/// What the main button does now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Primary {
    Send,
    Steer,
    Queue,
    /// Saves the queued message being edited.
    Update,
    Resume,
    Stop,
}

pub(crate) fn primary(app: &App, thread: &ThreadRef) -> Primary {
    if t3_queue::is_editing(app, thread) {
        return Primary::Update;
    }
    let has_content = !crate::is_empty(app, thread)
        || t3_attachments::count(app, thread) > 0
        || dictation::is_busy(app, thread);
    match (has_content, stop::can_stop(app, thread)) {
        (false, true) => Primary::Stop,
        (true, true) => match mode(app, thread, false) {
            SendMode::Auto => Primary::Send,
            SendMode::Queue => Primary::Queue,
            _ => Primary::Steer,
        },
        (false, false) if can_resume(app, thread) => Primary::Resume,
        _ => Primary::Send,
    }
}

pub(crate) fn mode(app: &App, thread: &ThreadRef, alternate: bool) -> SendMode {
    if !app.get::<Store>().thread(thread).is_some_and(|row| row.is_working()) {
        return SendMode::Auto;
    }
    // A message that joined the run now could settle what waits for the person. It goes after it.
    // The thread's row knows of a request before the conversation is loaded.
    let row = app.get::<Store>().thread(thread);
    let asks = row.is_some_and(|row| row.pending_runtime_request.is_some());
    if asks || t3_requests::waiting(app, thread) {
        return SendMode::Queue;
    }
    let detail = app.get::<Store>().detail(thread);
    let compacting = detail.is_some_and(|detail| {
        let latest = detail.items().rev().take(8);
        latest
            .filter(|item| matches!(item.body, ItemBody::Compaction(_)))
            .any(|item| item.status.is_active())
    });
    let queues = client::settings(app).follow_up_behavior == FollowUpBehavior::Queue;
    if compacting || queues != alternate { SendMode::Queue } else { SendMode::Steer }
}

pub(crate) fn is_offline(app: &App, thread: &ThreadRef) -> bool {
    !app.environments.contains_key(&thread.environment)
}

/// Why nothing can be sent, whatever is written.
pub(crate) fn blocked(app: &App, thread: &ThreadRef) -> Option<String> {
    let store = app.get::<Store>();
    if let Some(handoff) = store.thread(thread).and_then(|it| it.handoff.as_ref()) {
        let machine = [("machine", handoff.label.as_str().into())];
        match &*handoff.state {
            "departing" => return Some(t(app, "Moving to {machine}", &machine)),
            "departed" => return Some(t(app, "Continues on {machine}", &machine)),
            _ => {}
        }
    }
    if is_offline(app, thread) {
        return Some(t(app, "Environment disconnected", &[]));
    }
    if t3_branch::pending_machine(app, thread).is_some() {
        return Some(t(app, "Waiting for the workspace", &[]));
    }
    if crate::workspace::blocked(app, thread) {
        return Some(t(app, "Workspace folder missing", &[]));
    }
    if app.get::<Composer>().compacting.contains(thread) {
        return Some(t(app, "Compacting context", &[]));
    }
    crate::clones::blocks(app, thread)
        .or_else(|| crate::secrets::blocks(app, thread))
        .or_else(|| t3_model_picker::choice(app, thread).blocked)
}

/// The run that was cut off and can go on.
fn cut_off_run(app: &App, thread: &ThreadRef) -> Option<Id> {
    let store = app.get::<Store>();
    let run = store.detail(thread)?.latest_run()?;
    let limited =
        || store.thread(thread)?.last_error_class.as_deref().map(|it| it == "usage_limit");
    let cut_off = run.status == Status::Interrupted
        || run.status == Status::Failed && limited() == Some(true);
    cut_off.then(|| run.id.clone())
}

fn can_resume(app: &App, thread: &ThreadRef) -> bool {
    !t3_requests::waiting(app, thread)
        && (cut_off_run(app, thread).is_some() || t3_queue::is_held(app, thread))
}

pub fn resume(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let composer = app.get::<Composer>();
    // The second half of a double click on Stop is not a wish to go on.
    if composer.stops.contains_key(thread)
        || composer.resuming.contains(thread)
        || crate::workspace::blocked(app, thread)
    {
        return;
    }
    let is_held = t3_queue::is_held(app, thread);
    let Some(run) = cut_off_run(app, thread) else {
        if is_held {
            app.emit(tx, t3_store::MessageSending(thread.clone()));
            t3_queue::resume(app, tx, thread);
        }
        return;
    };
    let choice = t3_model_picker::prepare_send(app, tx, thread);
    let message = NewMessage {
        mode: SendMode::Start,
        continues_run: Some(run),
        model_selection: Some(choice.model.clone()),
        ..NewMessage::default()
    };
    app.get_mut::<Composer>().resuming.insert(thread.clone());
    let place = thread.clone();
    let moving = t3_machines::waiting_move(app, thread);
    t3_store::send_message(app, tx, thread, message, move |app, tx, result| {
        app.get_mut::<Composer>().resuming.remove(&place);
        match result {
            Ok(()) => {
                stays(app, &place, moving);
                t3_model_picker::sent(app, &place, &choice);
                if t3_queue::is_held(app, &place) {
                    t3_queue::resume(app, tx, &place);
                }
            }
            Err(error) => {
                let title = t(app, "Could not resume thread.", &[]);
                toast(app, tx, Toast::error(title).description(error.to_string()));
            }
        }
    });
    tx.animated();
}

/// Asks again after an error. The server picks up only what was stopped or hit a limit, so this is
/// a message: the same one while the agent had not begun, else a request to go on. What is typed
/// stays.
pub fn try_again(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let store = app.get::<Store>();
    if stop::can_stop(app, thread)
        || store.sending(thread).next().is_some()
        || blocked(app, thread).is_some()
    {
        return;
    }
    let text = store.detail(thread).and_then(unanswered);
    let text = text.unwrap_or_else(|| "Continue where you left off.".to_owned());
    let choice = t3_model_picker::prepare_send(app, tx, thread);
    let message =
        NewMessage { model_selection: Some(choice.model.clone()), ..NewMessage::text(text) };
    let place = thread.clone();
    t3_store::send_message(app, tx, thread, message, move |app, tx, result| match result {
        Ok(()) => t3_model_picker::sent(app, &place, &choice),
        Err(error) => {
            let title = t(app, "Could not try again", &[]);
            toast(app, tx, Toast::error(title).description(error.to_string()));
        }
    });
    tx.animated();
}

/// The words of the latest message, when the agent did nothing with it. Not with files or context,
/// which belong to the message that is there already.
fn unanswered(detail: &t3_store::ThreadDetail) -> Option<String> {
    let run = detail.latest_run()?;
    let began = detail
        .items()
        .rev()
        .take_while(|it| it.run_id.as_ref() == Some(&run.id))
        .any(|item| !matches!(item.body, ItemBody::UserMessage(_) | ItemBody::Error(_)));
    let message = detail.run_message(run).filter(|_| !began)?;
    let plain = message.attachments.is_empty() && message.context.is_none();
    (plain && !message.text.trim().is_empty()).then(|| message.text.to_string())
}

/// Sends what is written, or says why it cannot. The composer is empty at once; a failure brings
/// everything back.
pub(crate) fn send(app: &mut App, tx: &mut Tx, thread: &ThreadRef, how: How) {
    if crate::read_only(app, thread) {
        return;
    }
    if crate::workspace::blocked(app, thread) {
        t3_composer_layer::open(app, thread, crate::workspace::ROW);
        return tx.animated();
    }
    let prompt = crate::text(app, thread).trim().to_owned();
    let files = t3_attachments::count(app, thread);
    let editing = t3_queue::is_editing(app, thread);
    let composer = app.get::<Composer>();
    let waits = composer.held.contains_key(thread)
        || composer.finding.contains_key(thread)
        || t3_branch::pending_machine(app, thread).is_some();
    if waits {
        return;
    }
    if composer.drafts.get(thread).is_some_and(|draft| !draft.pending_threads.is_empty()) {
        let title = t(app, "Loading thread context…", &[]);
        return toast(app, tx, Toast::info(title).key("loading-thread-context"));
    }
    if dictation::is_busy(app, thread) {
        let to = thread.clone();
        let send = move |app: &mut App, tx: &mut Tx| send(app, tx, &to, how);
        voice::submit_after(app, tx, &dictation::owner(thread), send);
        return;
    }
    if prompt.is_empty() && files == 0 {
        if !editing && can_resume(app, thread) && !stop::can_stop(app, thread) {
            resume(app, tx, thread);
        }
        return;
    }
    let is_words = editing || files > 0 || reply::is_set(app, thread);
    if !is_words && run_command(app, tx, thread, &prompt) {
        return;
    }
    if is_offline(app, thread) {
        return hold_back(app, tx, thread, Stuck::Offline(how), offline::ROW);
    }
    if let Some(reason) = blocked(app, thread) {
        let Some(row) = notices::blocker(app, thread) else {
            return fail(app, tx, thread, reason);
        };
        t3_composer_layer::open(app, thread, row);
        return tx.animated();
    }
    let over = prompt.encode_utf16().count().saturating_sub(LIMIT);
    if over > 0 {
        let words = if over == 1 {
            "Prompt is {n} character over the {limit}-character limit. Shorten or split it before sending."
        } else {
            "Prompt is {n} characters over the {limit}-character limit. Shorten or split it before sending."
        };
        let reason = t(app, words, &[("n", over.to_string().into()), ("limit", "120,000".into())]);
        return fail(app, tx, thread, reason);
    }
    if editing {
        return queued::save(app, tx, thread, how);
    }
    if balance::before_send(app, tx, thread, how) {
        return;
    }
    send_from_here(app, tx, thread, how);
}

/// Sends a message that has been looked at, from the machine its thread is on.
pub(crate) fn send_from_here(app: &mut App, tx: &mut Tx, thread: &ThreadRef, how: How) {
    let launches = launches(app, thread);
    // Until the server has the thread, a second message would start it a second time.
    if launches && app.get::<Store>().sending(thread).next().is_some() {
        let title = t(app, "Still sending your previous message.", &[]);
        let help = t(app, "Send again once it goes through or fails.", &[]);
        return toast(app, tx, Toast::info(title).description(help).key("composer-sending"));
    }
    let place = if launches { Some(launch_place(app, thread)) } else { None };
    let place = match place.transpose() {
        Ok(place) => place,
        Err(reason) => return fail(app, tx, thread, reason),
    };
    let place = match place {
        Some(place)
            if matches!(place.workspace, Workspace::Worktree { .. })
                || place.choice.several.len() > 1 =>
        {
            return approval::check(app, tx, thread, place, how);
        }
        other => other,
    };
    send_ready(app, tx, thread, how, place);
}

fn send_ready(app: &mut App, tx: &mut Tx, thread: &ThreadRef, how: How, place: Option<Place>) {
    let attachments = match t3_attachments::take(app, tx, thread) {
        Ok(attachments) => attachments,
        Err(reason) => return not_ready(app, tx, thread, how, reason),
    };
    let sent = Sent::take(app, tx, thread, attachments);
    match place {
        Some(place) => launch(app, tx, thread, sent, place, how),
        None if tag::tag(app, tx, thread, &sent) => {}
        None => dispatch(app, tx, thread, sent, how),
    }
}

pub(crate) fn launches(app: &App, thread: &ThreadRef) -> bool {
    t3_branch::launches(app, thread) || app.get::<Store>().thread(thread).is_none()
}

fn fail(app: &mut App, tx: &mut Tx, thread: &ThreadRef, reason: String) {
    let draft = app.get_mut::<Composer>().draft_mut(thread);
    draft.error = Some(reason);
    draft.background_refusal = false;
    tx.animated();
}

/// Waits while the files still upload, else says what is wrong with them.
pub(crate) fn not_ready(app: &mut App, tx: &mut Tx, thread: &ThreadRef, how: How, reason: String) {
    if t3_attachments::block_reason(app, thread).is_some() {
        hold(app, tx, thread, how);
    } else {
        fail(app, tx, thread, reason);
    }
}

/// Waits for the uploads. Escape or any edit calls it off.
fn hold(app: &mut App, tx: &mut Tx, thread: &ThreadRef, how: How) {
    app.get_mut::<Composer>().held.insert(thread.clone(), how);
    tx.animated();
    wait(app, thread.clone());
}

fn wait(app: &App, thread: ThreadRef) {
    after(app, Duration::from_millis(150), move |app, tx| {
        let Some(how) = app.get::<Composer>().held.get(&thread).copied() else { return };
        if t3_attachments::block_reason(app, &thread).is_some() {
            tx.live_only();
            return wait(app, thread);
        }
        app.get_mut::<Composer>().held.remove(&thread);
        send(app, tx, &thread, how);
        tx.animated();
    });
}

/// What was in the composer, to send and to bring back.
#[derive(Clone)]
struct Sent {
    prompt: String,
    keys: t3_requests::pasted::Keys,
    context: Option<Arc<Value>>,
    reply: Option<Value>,
    attachments: Vec<Attachment>,
    fresh: bool,
}

impl Sent {
    fn take(app: &mut App, tx: &mut Tx, thread: &ThreadRef, attachments: Vec<Attachment>) -> Self {
        let composer = app.get_mut::<Composer>();
        let mut empty = Draft::new("", Vec::new(), composer.rich);
        let draft = composer.draft_mut(thread);
        // The field's focus lives in its text. Without this the cursor leaves after every message.
        empty.edit.focused = draft.edit.focused;
        let draft = std::mem::replace(draft, empty);
        input::changed(app, tx, thread);
        t3_composer_menus::reset(app, thread);
        tx.animated();
        let prompt = draft.prompt().trim().to_owned();
        let context = draft.context().map(Arc::new);
        if let Some(context) = &context {
            let sending = &mut app.get_mut::<Composer>().sending;
            sending.retain(|it| it.strong_count() > 0);
            sending.push(Arc::downgrade(context));
        }
        let (reply, fresh, keys) = (draft.reply, draft.fresh, draft.keys);
        Self { prompt, context, reply, attachments, fresh, keys }
    }

    fn message(&self) -> NewMessage {
        let text = if self.prompt.is_empty() { ATTACHMENTS_ONLY } else { &self.prompt };
        let context = self.context.as_deref().cloned();
        let (text, context) = match &self.reply {
            Some(to) => (reply::lead(to, text), Some(reply::with_record(context, to))),
            None => (text.to_owned(), context),
        };
        NewMessage {
            attachments: self.attachments.clone(),
            context,
            title_seed: Some(self.title()),
            ..NewMessage::text(text)
        }
    }

    fn title(&self) -> String {
        let shown = plain(&self.prompt);
        if shown.is_empty() {
            let file = self.attachments.first().map(|file| file.name.to_string());
            return file.unwrap_or_else(|| "New thread".into());
        }
        truncated(&shown)
    }

    /// Puts it back before anything written since.
    fn give_back(self, app: &mut App, tx: &mut Tx, thread: &ThreadRef, reason: String) {
        let since = crate::text(app, thread);
        let draft = app.get_mut::<Composer>().draft_mut(thread);
        draft.keys.restore_plain(self.keys);
        for record in self.context.iter().filter_map(|it| it["records"].as_array()).flatten() {
            draft.add_context(record.clone());
        }
        let whole = if since.trim().is_empty() {
            self.prompt
        } else {
            format!("{}\n\n{since}", self.prompt)
        };
        // Restore a whole prompt even if the new draft starts with a code block.
        let mut restored = Draft::new(whole.trim_start(), Vec::new(), draft.is_rich());
        restored.edit.focused = draft.edit.focused;
        draft.edit = restored.edit;
        input::changed(app, tx, thread);
        tx.animated();
        app.emit(tx, crate::notes::Restored(thread.clone()));
        if !self.attachments.is_empty() {
            t3_attachments::put_back(app, tx, thread, self.attachments);
        }
        let draft = app.get_mut::<Composer>().draft_mut(thread);
        draft.fresh |= self.fresh;
        draft.reply = draft.reply.take().or(self.reply);
        fail(app, tx, thread, reason);
    }
}

/// The prompt as the editor shows it, on one line.
fn plain(prompt: &str) -> String {
    let doc = crate::markdown::parse(prompt, true);
    doc.text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncated(text: &str) -> String {
    match text.char_indices().nth(TITLE_LENGTH) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_owned(),
    }
}

fn words(error: &RpcError) -> String {
    error.to_string()
}

fn dispatch(app: &mut App, tx: &mut Tx, thread: &ThreadRef, sent: Sent, how: How) {
    let choice = t3_model_picker::prepare_send(app, tx, thread);
    let compact = !sent.fresh
        && !compact::manual(&sent.prompt)
        && compact::offered(app, thread, None).is_some();
    let mut message = NewMessage {
        mode: mode(app, thread, how == How::Alternate),
        model_selection: Some(choice.model.clone()),
        fresh_context: sent.fresh,
        ..sent.message()
    };
    let place = thread.clone();
    let moving = t3_machines::waiting_move(app, thread);
    let id = message.id.get_or_insert_with(new_id);
    // Its words leave the box and land in the chat. One that waits for its turn stays out of it.
    if message.mode != SendMode::Queue && !compact && !sent.prompt.is_empty() {
        tx.launch(crate::view::field_key(thread), format!("message-{id}/bubble"));
    }
    compact::send(app, tx, thread, message, compact, move |app, tx, result| match result {
        Ok(()) => {
            stays(app, &place, moving);
            t3_model_picker::sent(app, &place, &choice);
        }
        Err(error) => {
            sent.give_back(app, tx, &place, words(&error));
            app.get_mut::<Composer>().draft_mut(&place).background_refusal =
                t3_store::is_background_work_refusal(&error);
        }
    });
    if t3_core::ChatPane::is_side(app, thread) {
        return;
    }
    match how {
        How::AndNew => _ = app.run_command("chat.new", tx),
        How::AndNext => _ = app.run_command("thread.next", tx),
        _ => {}
    }
}

#[derive(PartialEq)]
struct Place {
    project: Id,
    group: Option<t3_store::ThreadGroup>,
    workspace: Workspace,
    choice: Choice,
}

fn launch_place(app: &App, thread: &ThreadRef) -> Result<Place, String> {
    let store = app.get::<Store>();
    let drafted = t3_branch::draft(app, thread).map(|draft| draft.project.clone());
    let project = drafted.or_else(|| store.thread(thread).map(|it| it.project_id.clone()));
    let Some(project) = project else {
        return Err(t(app, "Choose a project above to start a thread", &[]));
    };
    let choice = t3_model_picker::choice(app, thread);
    let workspace = t3_branch::workspace(app, thread)?;
    let workspace = match workspace {
        // Several agents in one folder would undo each other's work.
        Workspace::Root { branch } if choice.several.len() > 1 => match branch {
            Some(base_ref) => Workspace::Worktree {
                base_ref: Some(base_ref),
                branch: None,
                start_from_origin: None,
                repositories: None,
            },
            None => {
                let words = "Select a base branch before sending in New worktree mode.";
                return Err(t(app, words, &[]));
            }
        },
        workspace => workspace,
    };
    let group = app
        .get::<Composer>()
        .homes
        .iter()
        .find(|home| home.thread_ref() == *thread)
        .and_then(|home| home.group.clone());
    Ok(Place { project, group, workspace, choice })
}

fn launch(app: &mut App, tx: &mut Tx, thread: &ThreadRef, sent: Sent, place: Place, how: How) {
    if place.choice.several.len() > 1 {
        return launch_several(app, tx, thread, sent, place);
    }
    let Place { project, group, workspace, choice } = place;
    let new = NewThread {
        project: project.clone(),
        group: group.clone(),
        title: sent.title(),
        generate_title: true,
        model_selection: choice.model.clone(),
        runtime_mode: choice.runtime_mode,
        interaction_mode: choice.interaction_mode,
        workspace,
        message: Some(sent.message()),
        id: Some(thread.thread.clone()),
        reuse_existing: app.get::<Store>().thread(thread).is_some(),
    };
    let is_new = !new.reuse_existing;
    let (from, in_tab) = (thread.clone(), home::is_in_tab(app, thread));
    t3_store::launch_thread(
        app,
        tx,
        &thread.environment,
        new,
        move |app, tx, result| match result {
            Ok(()) => t3_model_picker::sent(app, &from, &choice),
            Err(error) if is_new => {
                let to = home::reopen(app, tx, &from, &project, group, in_tab);
                sent.give_back(app, tx, &to, words(&error));
                if app.route == Route::Thread(from) {
                    app.emit(tx, intent::Navigate(Route::Home));
                } else if app.route == Route::Home {
                    app.emit(tx, crate::NewThreadShown);
                }
            }
            Err(error) => sent.give_back(app, tx, &from, words(&error)),
        },
    );
    if is_new {
        home::finish(app, tx, thread);
    }
    if t3_core::ChatPane::is_side(app, thread) {
        // The conversation takes the place of the empty page, and the cursor stays in it.
        return crate::focus(app, tx, thread);
    }
    match how {
        How::Background | How::AndNew if app.route == Route::Home || how == How::Background => {
            let title = t(app, "Started in background", &[]);
            let to = thread.clone();
            let open = move |app: &mut App, tx: &mut Tx| {
                app.emit(tx, intent::Navigate(Route::Thread(to.clone())));
            };
            let label = t(app, "Open", &[]);
            toast(app, tx, Toast::success(title).action(label, open));
            app.emit(tx, crate::NewThreadShown);
        }
        _ => app.emit(tx, intent::Navigate(Route::Thread(thread.clone()))),
    }
}

/// One thread per model, each in a worktree of its own, without leaving the page.
fn launch_several(app: &mut App, tx: &mut Tx, thread: &ThreadRef, sent: Sent, place: Place) {
    let Place { project, group, workspace, choice } = place;
    let count = choice.several.len();
    for model in &choice.several {
        let new = NewThread {
            project: project.clone(),
            group: group.clone(),
            title: sent.title(),
            generate_title: true,
            model_selection: model.clone(),
            runtime_mode: choice.runtime_mode,
            interaction_mode: choice.interaction_mode,
            workspace: workspace.clone(),
            message: Some(sent.message()),
            id: Some(new_id()),
            ..NewThread::default()
        };
        let (from, sent) = (thread.clone(), sent.clone());
        t3_store::launch_thread(app, tx, &thread.environment, new, move |app, tx, result| {
            let Err(error) = result else { return };
            // The first failure brings the prompt back; the others would only repeat it.
            if crate::text(app, &from).trim() == sent.prompt {
                fail(app, tx, &from, words(&error));
            } else {
                sent.give_back(app, tx, &from, words(&error));
            }
        });
    }
    let started = [("count", count.to_string().into())];
    let title = t(app, "Started {count} threads in background", &started);
    toast(app, tx, Toast::success(title));
}

/// `/clear`, `/fork`, `/usage` and `/side`, which are not messages. True when it was one.
fn run_command(app: &mut App, tx: &mut Tx, thread: &ThreadRef, prompt: &str) -> bool {
    if prompt.eq_ignore_ascii_case("/wrapped")
        && t3_prefs::server::any_capability(app, "wrappedHistory")
    {
        crate::set_text(app, tx, thread, "");
        app.emit(tx, intent::Navigate(Route::Page("wrapped")));
        return true;
    }
    if prompt.eq_ignore_ascii_case("/usage-limits") && limits::meter(app, thread).is_some() {
        crate::set_text(app, tx, thread, "");
        limits::open(app, tx, thread);
        return true;
    }
    if app.get::<Store>().thread(thread).is_none() {
        return false;
    }
    let (name, rest) = prompt.split_once(char::is_whitespace).unwrap_or((prompt, ""));
    let rest = rest.trim();
    let name = name.to_ascii_lowercase();
    match (&*name, rest) {
        ("/clear", "") if capability(app, &thread.environment, "freshContext") => {
            crate::set_text(app, tx, thread, "");
            app.get_mut::<Composer>().draft_mut(thread).fresh = true;
        }
        ("/fork", "") => {
            crate::set_text(app, tx, thread, "");
            fork(app, tx, thread);
        }
        ("/usage", "") => {
            crate::set_text(app, tx, thread, "");
            app.emit(tx, intent::Navigate(Route::Page("usage")));
        }
        ("/side" | "/btw", rest) => start_side_chat(app, tx, thread, Some(rest)),
        _ => return false,
    }
    true
}

/// The last finished run, which is where a fork starts.
pub(crate) fn fork_point(app: &App, thread: &ThreadRef) -> Option<Id> {
    if t3_core::ChatPane::is_side(app, thread)
        && app.get::<Store>().thread(thread).is_some_and(|it| !it.lineage.side_chat)
    {
        return None;
    }
    let run = app.get::<Store>().detail(thread)?.latest_run()?;
    (run.status == Status::Completed).then(|| run.id.clone())
}

pub(crate) fn fork(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let Some(run) = fork_point(app, thread) else {
        let title = t(app, "Cannot fork from the last response.", &[]);
        return toast(app, tx, Toast::error(title));
    };
    let target = std::rc::Rc::new(std::cell::OnceCell::new());
    let made = target.clone();
    let fork =
        t3_store::fork(
            app,
            tx,
            thread,
            Some(&run),
            false,
            None,
            move |app, tx, result| match result {
                Ok(()) => {
                    if let Some(fork) = made.get() {
                        app.emit(tx, intent::Navigate(Route::Thread(ThreadRef::clone(fork))));
                    }
                }
                Err(error) => {
                    let title = t(app, "Could not fork thread", &[]);
                    toast(app, tx, Toast::error(title).description(words(&error)));
                }
            },
        );
    _ = target.set(fork);
}

pub fn side_chat_blocked(app: &App, thread: &ThreadRef) -> Option<String> {
    let it = app.get::<Store>().thread(thread);
    let reason = match it {
        None => "Side chats start after the first message.",
        Some(it) if it.latest_run_id.is_none() => "Side chats start after the first message.",
        Some(it) if it.lineage.side_chat => "Side chats cannot start side chats.",
        Some(it) if it.is_provider_subagent() => "Subagent threads cannot start side chats.",
        _ if !capability(app, &thread.environment, "sideChats") => {
            "Update this environment's T3 Code server to use side chats."
        }
        _ => return None,
    };
    Some(t(app, reason, &[]))
}

/// Only a slash command owns the draft. Opening a blank side chat from the panel leaves it alone.
pub fn start_side_chat(app: &mut App, tx: &mut Tx, thread: &ThreadRef, command: Option<&str>) {
    if let Some(reason) = side_chat_blocked(app, thread) {
        let title = t(app, "Side chat not started", &[]);
        return toast(app, tx, Toast::error(title).description(reason));
    }
    let written = command.map(|_| Sent::take(app, tx, thread, Vec::new()));
    let first = command.filter(|prompt| !prompt.is_empty()).map(|prompt| NewMessage {
        model_selection: Some(t3_model_picker::choice(app, thread).model),
        title_seed: Some(truncated(&plain(prompt))),
        context: written.as_ref().and_then(|it| it.context.as_deref().cloned()),
        ..NewMessage::text(prompt)
    });
    let parent = thread.clone();
    let target = std::rc::Rc::new(std::cell::OnceCell::new());
    let made = target.clone();
    let title = Some("Side chat");
    let side = t3_store::fork(app, tx, thread, None, true, title, move |app, tx, result| {
        if let Err(error) = result {
            if let Some(written) = written {
                return written.give_back(app, tx, &parent, words(&error));
            }
            let title = t(app, "Side chat not started", &[]);
            return toast(app, tx, Toast::error(title).description(words(&error)));
        }
        let Some(side) = made.get().cloned() else { return };
        if let (Some(first), Some(written)) = (first, written) {
            let parent = parent.clone();
            t3_store::send_message(app, tx, &side, first, move |app, tx, result| {
                if let Err(error) = result {
                    written.give_back(app, tx, &parent, words(&error));
                }
            });
        }
        let panel = intent::Panel::Subagent(side);
        app.emit(tx, intent::OpenPanel { thread: parent, panel });
    });
    _ = target.set(side);
}

#[cfg(test)]
mod tests {
    use super::{App, Composer, Tx, home, launch_place, plain, truncated};

    #[test]
    fn file_notes_follow_the_draft_through_sending_and_failure() {
        use crate::notes;

        let app = &mut App::default();
        let tx = &mut Tx::default();
        let folder = std::env::temp_dir().join(&*t3_store::new_id());
        t3_prefs::register_in(app, &folder);
        t3_store::register(app);
        t3_branch::register(app);
        t3_model_picker::register(app);
        t3_composer_menus::register(app);
        app.insert(Composer::default());
        let thread = super::ThreadRef { environment: "local".into(), thread: "main".into() };
        let other = super::ThreadRef { thread: "side".into(), ..thread.clone() };
        app.get_mut::<Composer>().rich = true;
        crate::insert(app, tx, &thread, "Look here");
        app.get_mut::<Composer>().draft_mut(&thread).edit.set_selection(0, 9);
        let id = notes::add(app, tx, &thread, "[id].rs L1", "old");
        assert!(notes::contains(app, &thread, &id));
        notes::update(app, &thread, &id, "[id].rs L10", "new");
        assert!(notes::contains(app, &thread, &id));
        assert!(!notes::contains(app, &other, &id));

        let sent = super::Sent::take(app, tx, &thread, Vec::new());
        assert!(sent.prompt.starts_with("Look here [&#91;id&#93;.rs L10]"));
        assert_eq!(sent.context.as_ref().unwrap()["records"][0]["payload"]["text"], "new");
        assert!(!notes::contains(app, &thread, &id));
        assert!(notes::pending(app, &thread, &id));
        crate::insert(app, tx, &thread, "```\ncode\n```");
        sent.give_back(app, tx, &thread, "offline".into());
        assert!(notes::contains(app, &thread, &id));
        notes::remove(app, tx, &thread, &id);
        assert!(!notes::pending(app, &thread, &id));
        notes::update(app, &thread, &id, "a.rs L11", "gone");
        let restored = crate::text(app, &thread);
        assert!(restored.starts_with("Look here") && restored.ends_with("```\ncode\n```"));
        let second = notes::add(app, tx, &thread, "b.rs L1", "another");
        assert!(notes::contains(app, &thread, &second));
        notes::remove(app, tx, &thread, &second);
        assert!(app.get::<Composer>().drafts[&thread].context().is_none());
        t3_prefs::flush(app);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn a_message_for_a_machine_that_is_away_stays_as_written_until_it_changes() {
        use super::{How, Stuck, send, stuck};
        use rune::{Key, KeyEvent, Mods};

        let app = &mut App::default();
        let tx = &mut Tx::default();
        t3_store::register(app);
        t3_prefs::register_in(app, &std::env::temp_dir().join(&*t3_store::new_id()));
        t3_ui::register(app);
        t3_machines::register(app);
        t3_branch::register(app);
        t3_composer_menus::register(app);
        t3_model_picker::register(app);
        t3_attachments::register(app);
        t3_queue::register(app);
        t3_requests::register(app);
        crate::register(app);
        let thread = t3_store::fixtures::fill(app).long;
        let waits = |app: &App| matches!(stuck(app, &thread), Some(Stuck::Offline(_)));
        crate::set_text(app, tx, &thread, "Cover **sleep** too");
        send(app, tx, &thread, How::Default);
        assert!(waits(app));
        assert_eq!(t3_composer_layer::opened(app, &thread).as_deref(), Some("offline"));
        // News from a machine that is still away sends nothing.
        app.emit(tx, t3_store::ShellChanged(thread.environment.clone()));
        assert!(waits(app));
        assert_eq!(crate::text(app, &thread), "Cover **sleep** too");

        crate::insert(app, tx, &thread, "!");
        assert!(!waits(app));
        send(app, tx, &thread, How::Default);
        assert!(waits(app));
        let escape = KeyEvent { key: Key::Escape, mods: Mods::default() };
        assert!(crate::input::key(app, tx, &thread, &escape));
        assert!(!waits(app));
        assert!(!crate::is_empty(app, &thread));
    }

    #[test]
    fn a_failed_group_launch_keeps_the_groups_draft_separate() {
        let app = &mut App::default();
        let tx = &mut Tx::default();
        let folder = std::env::temp_dir().join(&*t3_store::new_id());
        t3_prefs::register_in(app, &folder);
        t3_store::register(app);
        t3_branch::register(app);
        t3_model_picker::register(app);
        app.insert(Composer::default());
        let (environment, project) = ("local".into(), "one".into());
        let group = t3_store::ThreadGroup { id: "g".into(), name: "Release".into(), icon: None };
        let plain = home::start(app, tx, &environment, &project, None, false);
        let draft = home::start(app, tx, &environment, &project, Some(&group), false);
        assert_ne!(draft, plain);
        app.get_mut::<Composer>().homes = home::load(app);
        let place = launch_place(app, &draft).unwrap();
        assert_eq!(place.group.as_ref(), Some(&group));
        home::finish(app, tx, &draft);
        assert_eq!(crate::current(app), Some(plain.clone()));
        let restored = home::reopen(app, tx, &draft, &project, place.group, false);
        assert_eq!(restored, draft);
        assert_eq!(home::start(app, tx, &environment, &project, Some(&group), false), draft);
        assert_eq!(home::start(app, tx, &environment, &project, None, false), plain);
        assert!(launch_place(app, &plain).unwrap().group.is_none());
        t3_prefs::flush(app);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn a_title_reads_as_the_composer_showed_it() {
        assert_eq!(plain("# Fix  it\n- see [a.rs](src/a.rs) **now**"), "Fix it see a.rs now");
        assert_eq!(truncated(&"é".repeat(51)), format!("{}...", "é".repeat(50)));
        assert_eq!(truncated("short"), "short");
    }
}

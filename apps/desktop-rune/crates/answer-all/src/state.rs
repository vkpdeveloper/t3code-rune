//! One pass through the waiting threads: which card is up, and the answers on their way.
//!
//! An answer is held for a moment so that it can be taken back. Until the server has it, it is also
//! kept on this device: the app can end at any time, and the next start sends what is left. That
//! cannot answer twice, because an answer only goes to a request that is still open.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rune::{TextEdit, Tx};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use t3_core::{App, Route, ThreadRef, intent};
use t3_prefs::{t, ui_state};
use t3_requests::{Asking, Step};
use t3_store::{Decision, Id, ItemBody, NewMessage, Question, Store, new_id, send_message};
use t3_ui::{Toast, after, toast};

use crate::queue::{self, Ask, Key, Target};
use crate::rows::Does;

const HOLD: Duration = Duration::from_secs(4);
/// A key pressed for the last card must not answer the next one.
const SETTLE: Duration = Duration::from_millis(300);
/// The same when a card changes without the person doing anything.
const SURPRISE: Duration = Duration::from_millis(900);
/// The threads after this one that are loaded ahead.
const AHEAD: usize = 2;
const SAVED: &str = "answerAll.unsent";
pub const PAGE: &str = "answer-all";
pub const FIELD: &str = "answer-all-field";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Reply {
    Decide {
        decision: String,
    },
    /// Declines, and tells the agent what to do instead.
    Redirect {
        words: String,
        message: String,
        declined: bool,
    },
    Answers {
        answers: Map<String, Value>,
    },
    Implement {
        markdown: String,
        message: String,
    },
    /// Words about a plan.
    Say {
        words: String,
        message: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Held,
    Sending,
    Sent,
}

#[derive(Clone, Debug)]
pub struct Answer {
    serial: u64,
    /// The pass it was given in. None for one from before the app started.
    pass: Option<u64>,
    pub target: Target,
    key: Key,
    pub label: String,
    /// What was typed, to have it back on undo.
    words: Option<String>,
    reply: Reply,
    at: Instant,
    phase: Phase,
}

impl Answer {
    /// Whole seconds until it is sent.
    pub fn left(&self) -> u64 {
        HOLD.saturating_sub(self.at.elapsed()).as_millis().div_ceil(1000) as u64
    }
}

/// What [`Answer`] leaves on this device.
#[derive(Serialize, Deserialize)]
struct Saved {
    environment: String,
    thread: String,
    request: String,
    reply: Reply,
}

#[derive(Clone, Default)]
pub struct Draft {
    pub text: TextEdit,
    pub asking: Asking,
}

#[derive(Clone, Debug)]
pub struct Card {
    pub target: Target,
    pub ask: Ask,
}

impl Card {
    pub fn key(&self) -> Key {
        (self.target.thread.clone(), self.ask.id())
    }
}

pub struct Pass {
    id: u64,
    began: Instant,
    /// When the last answer was given.
    last: Option<Instant>,
    pub card: Option<Card>,
    pub left: usize,
    pub skipped: Vec<(Key, Target)>,
    /// Requests that went away by themselves.
    gone: HashSet<Key>,
    changed: Instant,
    settle: Duration,
    /// The card came back by undo.
    pub backwards: bool,
    focus: Option<String>,
}

#[derive(Default)]
pub struct AnswerAll {
    pub pass: Option<Pass>,
    answers: Vec<Answer>,
    drafts: HashMap<Key, Draft>,
    followed: Vec<ThreadRef>,
    count: u64,
    quitting: bool,
}

impl AnswerAll {
    pub fn load(app: &App) -> Self {
        let saved: Vec<Saved> = ui_state::get(app, SAVED).unwrap_or_default();
        let mut state = Self::default();
        for it in saved {
            let thread = ThreadRef { environment: it.environment.into(), thread: it.thread.into() };
            let target = Target::of(thread.clone());
            let key = (thread, it.request.into());
            state.add(None, target, key, String::new(), None, it.reply);
        }
        state
    }

    fn add(
        &mut self,
        pass: Option<u64>,
        target: Target,
        key: Key,
        label: String,
        words: Option<String>,
        reply: Reply,
    ) -> u64 {
        self.count += 1;
        let (serial, at, phase) = (self.count, Instant::now(), Phase::Held);
        self.answers.push(Answer { serial, pass, target, key, label, words, reply, at, phase });
        serial
    }

    /// The answers of this pass, in the order they were given.
    pub fn given(&self) -> impl DoubleEndedIterator<Item = &Answer> {
        let pass = self.pass.as_ref().map(|pass| pass.id);
        self.answers.iter().filter(move |it| it.pass.is_some() && it.pass == pass)
    }

    /// The last answer that can still be taken back.
    pub fn held(&self) -> Option<&Answer> {
        self.given().rev().find(|answer| answer.phase == Phase::Held)
    }

    /// From opening the stack to the last answer.
    pub fn took(&self) -> Option<Duration> {
        let pass = self.pass.as_ref()?;
        Some(pass.last? - pass.began)
    }

    fn is_done(&self, thread: &ThreadRef, request: &str) -> bool {
        let is = |key: &Key| key.0 == *thread && &*key.1 == request;
        self.answers.iter().any(|answer| is(&answer.key))
            || self.pass.as_ref().is_some_and(|pass| {
                pass.gone.iter().any(is) || pass.skipped.iter().any(|(key, _)| is(key))
            })
    }

    pub fn draft(&self, key: &Key) -> Option<&Draft> {
        self.drafts.get(key)
    }

    pub fn draft_mut(&mut self, key: &Key) -> &mut Draft {
        self.drafts.entry(key.clone()).or_default()
    }

    fn take(&mut self, serial: u64) -> Option<Answer> {
        let at = self.answers.iter().position(|answer| answer.serial == serial)?;
        Some(self.answers.remove(at))
    }
}

pub fn is_open(app: &App) -> bool {
    app.window().is_none() && app.get::<AnswerAll>().pass.is_some()
}

pub fn toggle(app: &mut App, tx: &mut Tx) {
    if app.window().is_some() {
        // The stack is over the main window's page.
        let Some(handle) = app.handle.clone() else { return };
        handle.update(|app: &mut App, tx: &mut Tx| app.within(None, |app| toggle(app, tx)));
        return tx.focus_window("main");
    }
    if is_open(app) { close(app, tx) } else { open(app, tx) }
}

fn open(app: &mut App, tx: &mut Tx) {
    let focus = tx.focused().map(str::to_owned);
    let state = app.get_mut::<AnswerAll>();
    // The list can take a moment to see that an answer arrived.
    let fresh = Duration::from_secs(10);
    state.answers.retain(|it| it.phase != Phase::Sent || it.at.elapsed() < fresh);
    state.count += 1;
    let now = Instant::now();
    state.pass = Some(Pass {
        id: state.count,
        began: now,
        last: None,
        card: None,
        left: 0,
        skipped: Vec::new(),
        gone: HashSet::new(),
        changed: now,
        settle: SETTLE,
        backwards: false,
        focus,
    });
    refresh(app, tx, true);
    if app.get::<AnswerAll>().pass.as_ref().is_some_and(|pass| pass.card.is_none()) {
        app.get_mut::<AnswerAll>().pass = None;
        refresh(app, tx, true);
        let title = t(app, "No agent is waiting for you", &[]);
        return toast(app, tx, Toast::info(title).key("next-waiting"));
    }
    tx.animated();
    tx.focus_when_shown(PAGE, false);
}

/// Sends what is held and gives the page back.
pub fn close(app: &mut App, tx: &mut Tx) {
    send_held(app, tx);
    let Some(pass) = app.get_mut::<AnswerAll>().pass.take() else { return };
    refresh(app, tx, true);
    tx.animated();
    match pass.focus {
        Some(key) => tx.focus_when_shown(key, false),
        None => tx.blur(),
    }
}

pub fn open_thread(app: &mut App, tx: &mut Tx, target: &Target) {
    close(app, tx);
    app.emit(tx, intent::Navigate(Route::Thread(target.thread.clone())));
}

/// Another page opened under the stack.
pub fn navigated(app: &mut App, tx: &mut Tx) {
    if is_open(app) {
        app.get_mut::<AnswerAll>().pass.as_mut().expect("it is open").focus = None;
        close(app, tx);
    }
}

pub fn quit(app: &mut App, tx: &mut Tx) {
    app.get_mut::<AnswerAll>().quitting = true;
    send_held(app, tx);
}

/// Threads or their conversations changed. Cheap while nothing of them is on screen or unsent.
pub fn changed(app: &mut App, tx: &mut Tx, thread: Option<&ThreadRef>) {
    let state = app.get::<AnswerAll>();
    let idle = state.pass.is_none() && state.answers.iter().all(|it| it.phase == Phase::Sent);
    if (idle && state.followed.is_empty())
        || thread.is_some_and(|thread| !state.followed.contains(thread))
    {
        return;
    }
    refresh(app, tx, false);
}

/// Chooses the card, lets go of answers nobody needs any more, and follows the threads that matter.
fn refresh(app: &mut App, tx: &mut Tx, by_hand: bool) {
    let held: Vec<(u64, Key, bool)> = {
        let held = app.get::<AnswerAll>().answers.iter().filter(|it| it.phase == Phase::Held);
        held.map(|it| (it.serial, it.key.clone(), it.pass.is_none())).collect()
    };
    for (serial, key, is_old) in held {
        let connected = app.environments.contains_key(&key.0.environment);
        match queue::is_over(app, &key) {
            Some(true) if !redirects(app, serial) => {
                let state = app.get_mut::<AnswerAll>();
                state.take(serial);
                if let Some(pass) = &mut state.pass {
                    pass.gone.insert(key);
                }
                save(app);
                tx.animated();
            }
            Some(_) if is_old && connected => send(app, tx, serial),
            _ => {}
        }
    }

    let mut wanted = Vec::new();
    if app.get::<AnswerAll>().pass.is_some() {
        let state = app.get::<AnswerAll>();
        let before = state.pass.as_ref().and_then(|pass| pass.card.as_ref());
        let open = |target: Target| {
            let shown = before.filter(|card| card.target.thread == target.thread);
            let shown = shown.map(|card| card.ask.id());
            let is_done = |id: &str| state.is_done(&target.thread, id);
            let ask = queue::ask(app, &target, shown.as_deref(), is_done)?;
            Some(Card { target, ask })
        };
        let cards: Vec<Card> = queue::targets(app).into_iter().filter_map(open).collect();
        // The card that is up stays, whoever else starts to wait. Loading, it has no id yet.
        let stays = |card: &&Card| {
            before.is_some_and(|before| {
                card.target.thread == before.target.thread
                    && (card.ask.id() == before.ask.id() || matches!(before.ask, Ask::Loading))
            })
        };
        let card = cards.iter().find(stays).or(cards.first()).cloned();
        let others = cards
            .iter()
            .filter(|it| card.as_ref().is_none_or(|card| card.target.thread != it.target.thread));
        let next = card.iter().chain(others.take(AHEAD));
        wanted.extend(next.map(|card| card.target.thread.clone()));
        show(app, tx, card, cards.len(), by_hand);
    }
    let state = app.get::<AnswerAll>();
    for answer in state.answers.iter().filter(|it| it.phase != Phase::Sent) {
        if !wanted.contains(&answer.key.0) {
            wanted.push(answer.key.0.clone());
        }
    }
    let before = std::mem::replace(&mut app.get_mut::<AnswerAll>().followed, wanted.clone());
    queue::follow(app, &before, &wanted);
}

fn show(app: &mut App, tx: &mut Tx, card: Option<Card>, left: usize, by_hand: bool) {
    let state = app.get_mut::<AnswerAll>();
    let Some(pass) = &mut state.pass else { return };
    pass.left = left;
    let (old, new) = (pass.card.as_ref().map(Card::key), card.as_ref().map(Card::key));
    let answered = state.answers.iter().any(|it| Some(&it.key) == old.as_ref());
    if old != new {
        pass.changed = Instant::now();
        let was_loading = old.as_ref().is_some_and(|(_, id)| &**id == queue::ANY);
        pass.settle = if by_hand || was_loading { SETTLE } else { SURPRISE };
        // One that left by itself does not come back while the list catches up.
        let skipped = pass.skipped.iter().any(|(key, _)| Some(key) == old.as_ref());
        if !answered && !skipped && !by_hand && !was_loading {
            pass.gone.extend(old);
        }
        pass.backwards = false;
        tx.animated();
        // The field of the last card had the keyboard.
        tx.focus_when_shown(PAGE, false);
    }
    pass.card = card;
}

/// What is asked now and may be answered now.
fn ready(app: &App) -> Option<Card> {
    let pass = app.get::<AnswerAll>().pass.as_ref()?;
    pass.card.clone().filter(|_| pass.changed.elapsed() >= pass.settle)
}

/// Presses the answer with this number, from zero.
pub fn choose(app: &mut App, tx: &mut Tx, number: usize) {
    let Some(card) = ready(app) else { return };
    let rows = crate::rows::rows(app, &card);
    let Some(row) = rows.into_iter().nth(number) else { return };
    match row.does {
        Does::Write => tx.focus(FIELD, false),
        Does::Decide(decision) => {
            let reply = Reply::Decide { decision: decision.as_str().into() };
            let label = match decision {
                Decision::Accept => t(app, "Approved", &[]),
                Decision::Decline => t(app, "Declined", &[]),
                _ => row.label,
            };
            hold(app, tx, card, reply, label, None);
        }
        Does::Implement => {
            let Ask::Plan(item) = &card.ask else { return };
            let Some(plan) = queue::plan(item) else { return };
            let (markdown, message) = (plan.markdown.clone(), new_id().to_string());
            let label = t(app, "Plan accepted", &[]);
            hold(app, tx, card, Reply::Implement { markdown, message }, label, None);
        }
        Does::Pick(index) => {
            let Ask::Question(_, item) = &card.ask else { return };
            let questions = questions(&item.body).to_vec();
            let asking = &mut app.get_mut::<AnswerAll>().draft_mut(&card.key()).asking;
            let Some(question) = asking.current(&questions) else { return };
            let Some(option) = question.options.get(index) else { return };
            let settles = asking.pick(question, option).is_some_and(|picked| picked.settles);
            tx.animated();
            if settles {
                advance(app, tx, card, &questions, None);
            }
        }
    }
}

pub fn questions(body: &ItemBody) -> &[Question] {
    match body {
        ItemBody::UserInputRequest(request) => &request.questions,
        _ => &[],
    }
}

/// Goes to the next question of a set, or answers with all of them.
fn advance(app: &mut App, tx: &mut Tx, card: Card, all: &[Question], words: Option<String>) {
    let key = card.key();
    let asking = &mut app.get_mut::<AnswerAll>().draft_mut(&key).asking;
    match asking.advance(all, &|_| false) {
        Step::Stay => {}
        Step::Next => {
            if let Some(pass) = &mut app.get_mut::<AnswerAll>().pass {
                pass.changed = Instant::now();
                pass.settle = SETTLE;
            }
            tx.animated();
            tx.focus_when_shown(PAGE, false);
        }
        Step::Submit(answers) => {
            let said = |value: &Value| match value {
                Value::String(words) => words.clone(),
                Value::Array(all) => {
                    all.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
                }
                _ => String::new(),
            };
            let label = answers.values().map(said).filter(|it| !it.is_empty());
            let label = label.collect::<Vec<_>>().join(", ");
            hold(app, tx, card, Reply::Answers { answers }, label, words);
        }
    }
}

/// Sends what is typed, or the options that are checked where several can be. Never an approval.
pub fn submit(app: &mut App, tx: &mut Tx) {
    let Some(card) = ready(app) else { return };
    let key = card.key();
    if let Ask::Question(_, item) = &card.ask {
        let questions = questions(&item.body).to_vec();
        let asking = &app.get::<AnswerAll>().drafts.get(&key).cloned().unwrap_or_default().asking;
        let Some(question) = asking.current(&questions) else { return };
        let typed = asking.draft(question).has_text();
        let checked = question.options.iter().any(|option| asking.is_selected(question, option));
        if typed || checked {
            let words = typed.then(|| asking.draft(question).text.text.to_string());
            advance(app, tx, card, &questions, words);
        }
        return;
    }
    let draft = app.get::<AnswerAll>().draft(&key);
    let words = draft.map(|draft| draft.text.text.trim().to_owned()).unwrap_or_default();
    if words.is_empty() {
        return;
    }
    let message = new_id().to_string();
    let reply = match &card.ask {
        Ask::Approval(..) => Reply::Redirect { words: words.clone(), message, declined: false },
        Ask::Plan(_) => Reply::Say { words: words.clone(), message },
        _ => return,
    };
    hold(app, tx, card, reply, words.clone(), Some(words));
}

fn hold(
    app: &mut App,
    tx: &mut Tx,
    card: Card,
    reply: Reply,
    label: String,
    words: Option<String>,
) {
    let key = card.key();
    let state = app.get_mut::<AnswerAll>();
    let Some(pass) = &mut state.pass else { return };
    pass.last = Some(Instant::now());
    let pass = Some(pass.id);
    let serial = state.add(pass, card.target, key, label, words, reply);
    save(app);
    refresh(app, tx, true);
    tx.animated();
    after(app, HOLD, move |app, tx| send(app, tx, serial));
    // The seconds that are left count down.
    for second in 1..HOLD.as_secs() {
        after(app, Duration::from_secs(second), |_, _| {});
    }
}

/// Takes the last answer back and shows its card again.
pub fn undo(app: &mut App, tx: &mut Tx) {
    let state = app.get_mut::<AnswerAll>();
    let Some(serial) = state.held().map(|answer| answer.serial) else { return };
    let Some(answer) = state.take(serial) else { return };
    let last = state.given().next_back().map(|answer| answer.at);
    if let Some(pass) = &mut state.pass {
        pass.last = last;
        // `refresh` keeps the card of the thread that is up.
        pass.card = Some(Card { target: answer.target.clone(), ask: Ask::Loading });
    }
    let fits = matches!(answer.reply, Reply::Redirect { .. } | Reply::Say { .. });
    if let Some(words) = answer.words.filter(|_| fits) {
        state.draft_mut(&answer.key).text = TextEdit::new(words);
    }
    save(app);
    refresh(app, tx, true);
    if let Some(pass) = &mut app.get_mut::<AnswerAll>().pass {
        pass.backwards = true;
    }
    tx.animated();
    tx.focus_when_shown(PAGE, false);
}

pub fn skip(app: &mut App, tx: &mut Tx) {
    let state = app.get_mut::<AnswerAll>();
    let Some(pass) = &mut state.pass else { return };
    let Some(card) = &pass.card else { return };
    pass.skipped.push((card.key(), card.target.clone()));
    refresh(app, tx, true);
}

/// Shows the skipped ones again.
pub fn again(app: &mut App, tx: &mut Tx) {
    let Some(pass) = &mut app.get_mut::<AnswerAll>().pass else { return };
    pass.skipped.clear();
    refresh(app, tx, true);
}

fn send_held(app: &mut App, tx: &mut Tx) {
    let held = app.get::<AnswerAll>().answers.iter().filter(|it| it.phase == Phase::Held);
    let held: Vec<u64> = held.filter(|it| it.pass.is_some()).map(|it| it.serial).collect();
    for serial in held {
        send(app, tx, serial);
    }
}

/// Whether the request is declined already and only the words are left to send.
fn redirects(app: &App, serial: u64) -> bool {
    let answer = app.get::<AnswerAll>().answers.iter().find(|answer| answer.serial == serial);
    answer.is_some_and(|it| matches!(it.reply, Reply::Redirect { declined: true, .. }))
}

fn send(app: &mut App, tx: &mut Tx, serial: u64) {
    let answers = &mut app.get_mut::<AnswerAll>().answers;
    let answer = answers.iter_mut().find(|it| it.serial == serial && it.phase == Phase::Held);
    let Some(answer) = answer else { return };
    answer.phase = Phase::Sending;
    let Answer { key, reply, .. } = answer.clone();
    let (thread, request) = &key;
    let settle = move |app: &mut App, tx: &mut Tx, taken: bool| settled(app, tx, serial, taken);
    let sent = match reply {
        Reply::Decide { decision } => {
            let reply = t3_requests::Answer::Decide(Decision::parse(&decision), None);
            t3_requests::answer(app, tx, thread, request, reply, settle)
        }
        Reply::Answers { answers } => {
            let reply = t3_requests::Answer::Answers(answers);
            t3_requests::answer(app, tx, thread, request, reply, settle)
        }
        Reply::Redirect { words, message, declined: true } => {
            say(app, tx, serial, thread, NewMessage::text(words), message);
            true
        }
        Reply::Redirect { words, message, declined: false } => {
            let detail = app.get::<Store>().detail(thread);
            let request_now = detail.and_then(|detail| detail.request(request));
            let takes_words = request_now
                .is_some_and(|it| it.response_capability.supports_feedback == Some(true));
            let to = thread.clone();
            let reply =
                t3_requests::Answer::Decide(Decision::Decline, takes_words.then(|| words.clone()));
            t3_requests::answer(app, tx, thread, request, reply, move |app, tx, taken| {
                if !taken || takes_words {
                    return settled(app, tx, serial, taken);
                }
                let answers = &mut app.get_mut::<AnswerAll>().answers;
                let answer = answers.iter_mut().find(|answer| answer.serial == serial);
                if let Some(Answer { reply: Reply::Redirect { declined, .. }, .. }) = answer {
                    *declined = true;
                }
                save(app);
                say(app, tx, serial, &to, NewMessage::text(words), message);
            })
        }
        Reply::Implement { markdown, message } => {
            let plan: Id = queue::plan_id(request).unwrap_or_default().into();
            let source = (thread.thread.clone(), plan);
            let words = t3_timeline_cards::implement_message(&markdown, &source);
            say(app, tx, serial, thread, words, message);
            true
        }
        Reply::Say { words, message } => {
            say(app, tx, serial, thread, NewMessage::text(words), message);
            true
        }
    };
    if !sent {
        // Answered on the thread's own card meanwhile.
        app.get_mut::<AnswerAll>().take(serial);
        save(app);
    }
}

/// Sends a message under an id that was chosen with the answer, so a second try is the same one.
fn say(
    app: &mut App,
    tx: &mut Tx,
    serial: u64,
    thread: &ThreadRef,
    words: NewMessage,
    message: String,
) {
    let there = app.get::<Store>().detail(thread).and_then(|it| it.message(&message)).is_some();
    if there {
        return settled(app, tx, serial, true);
    }
    let words = NewMessage { id: Some(message.into()), ..words };
    send_message(app, tx, thread, words, move |app, tx, result| {
        settled(app, tx, serial, result.is_ok());
    });
}

fn settled(app: &mut App, tx: &mut Tx, serial: u64, taken: bool) {
    let state = app.get_mut::<AnswerAll>();
    if taken {
        if let Some(answer) = state.answers.iter_mut().find(|answer| answer.serial == serial) {
            answer.phase = Phase::Sent;
        }
        return save(app);
    }
    // The connection goes down with the app. The next start tries again.
    if state.quitting {
        return;
    }
    let Some(answer) = state.take(serial) else { return };
    if let Some(words) = answer.words {
        state.draft_mut(&answer.key).text = TextEdit::new(words);
    }
    save(app);
    let store = app.get::<Store>();
    let title = store.thread(&answer.key.0).map(|thread| thread.title.clone()).unwrap_or_default();
    let words = t(app, "Could not send your answer to {title}", &[("title", title.into())]);
    toast(app, tx, Toast::error(words).thread(answer.key.0));
    refresh(app, tx, false);
}

fn save(app: &mut App) {
    let answers = &app.get::<AnswerAll>().answers;
    let unsent = answers.iter().filter(|answer| answer.phase != Phase::Sent);
    let unsent = unsent.map(|answer| Saved {
        environment: answer.key.0.environment.to_string(),
        thread: answer.key.0.thread.to_string(),
        request: answer.key.1.to_string(),
        reply: answer.reply.clone(),
    });
    let unsent: Vec<Saved> = unsent.collect();
    if unsent.is_empty() {
        ui_state::remove(app, SAVED);
    } else {
        ui_state::set(app, SAVED, &unsent);
    }
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;

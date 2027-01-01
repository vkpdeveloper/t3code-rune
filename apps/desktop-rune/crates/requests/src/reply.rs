//! What the message box writes while a request has it: an answer, or what to do instead of something
//! that waits for approval. It is another text than the message, which stays as it was and shows
//! again once the request is answered or folded. So nothing written as a message can ever answer a
//! question or decline a request.

use std::sync::Arc;
use std::time::Duration;

use rune::{ClipboardContent, El, Key, KeyEvent, TextEdit, TextStyle, Tx, text_input};
use t3_core::{App, ThreadRef};
use t3_prefs::client::{self, SendShortcut};
use t3_prefs::t;
use t3_store::{Question, Store};
use t3_ui::{Button, ButtonSize};

use crate::state::{Key as RequestKey, Requests};
use crate::{approval, question, send, words};

/// The second half of a double press must not reach what takes the reply's place.
const GUARD: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    /// The answer to a question, by its place.
    Answer(ThreadRef),
    /// What to do instead. Sending it declines the request.
    Decline(RequestKey),
}

/// What the message box of a thread writes now. None while it writes a message.
pub fn replying(app: &App, thread: &ThreadRef) -> Option<Reply> {
    let open = t3_composer_layer::opened(app, thread)?;
    if let Some(place) = words::answering(app, thread) {
        return Some(Reply::Answer(place));
    }
    let asks = approval::asks(app, thread);
    if approval::row_key(&asks)? != open {
        return None;
    }
    let ask = asks.get(approval::on_show(app, thread, &asks))?;
    ask.takes_words(app).then(|| Reply::Decline(ask.key()))
}

/// Whether a reply went out a moment ago, so that one more press is not about the message that
/// stands in the box now.
pub fn just_replied(app: &App, thread: &ThreadRef) -> bool {
    let last = app.get::<Requests>().replied.as_ref();
    last.is_some_and(|(at, when)| at == thread && when.elapsed() < GUARD)
}

/// What a folded request says about the message under it, while that waits for the agent.
pub(crate) fn folded_words(app: &App, thread: &ThreadRef, words: &str) -> String {
    let works = app.get::<Store>().thread(thread).is_some_and(|it| it.is_working());
    if works { t(app, words, &[]) } else { String::new() }
}

pub(crate) fn answer_key(question: &Question) -> String {
    format!("answer-{}", question.id)
}

fn instead_key(key: &RequestKey) -> String {
    format!("instead-{}", key.1)
}

/// The field of the reply, to give it the focus.
pub fn reply_key(app: &App, thread: &ThreadRef) -> Option<String> {
    match replying(app, thread)? {
        Reply::Answer(_) => question::writable(app, thread).map(|(_, it)| answer_key(&it)),
        Reply::Decline(key) => Some(instead_key(&key)),
    }
}

fn with_text<T>(
    app: &App,
    thread: &ThreadRef,
    reply: &Reply,
    read: impl FnOnce(&TextEdit) -> T,
) -> Option<T> {
    let state = app.get::<Requests>();
    match reply {
        Reply::Answer(_) => {
            let (ask, question) = question::writable(app, thread)?;
            match state.answered.get(&ask.key) {
                Some(answered) => Some(read(&answered.asking.draft(&question).text)),
                None => Some(read(&TextEdit::new(question.initial_answer.unwrap_or_default()))),
            }
        }
        Reply::Decline(key) => state.feedback.get(key).map(read),
    }
}

/// Whether nothing is written in the reply, which leaves the number keys to the request.
pub fn is_blank(app: &App, thread: &ThreadRef, reply: &Reply) -> bool {
    with_text(app, thread, reply, |edit| edit.text.is_empty()).unwrap_or(true)
}

fn has_words(app: &App, thread: &ThreadRef, reply: &Reply) -> bool {
    with_text(app, thread, reply, |edit| !edit.text.trim().is_empty()).unwrap_or(false)
}

/// Sends the reply, as Return and the shortcuts for sending do. True while there is one, whether it
/// could go or not: the message is never sent in its place.
pub fn send_reply(app: &mut App, tx: &mut Tx, thread: &ThreadRef) -> bool {
    let Some(reply) = replying(app, thread) else { return false };
    if tx.key_repeat() || app.get_mut::<Requests>().still_typing() || just_replied(app, thread) {
        return true;
    }
    match &reply {
        Reply::Answer(place) => {
            let Some((ask, question)) = question::writable(app, thread) else { return true };
            let given = ask.state(app).asking.has_answer(&question);
            // Return on an empty box says nothing, although "none of these" could be an answer.
            if given || t3_attachments::count(app, place) > 0 {
                question::advance(app, tx, &ask);
            }
        }
        Reply::Decline(key) => send::decline_with_words(app, tx, key),
    }
    tx.animated();
    true
}

/// The button in the place of Send, which says what it does. None while there is nothing to send.
pub fn reply_button(app: &App, thread: &ThreadRef, reply: &Reply) -> Option<El> {
    let (label, held_back) = match reply {
        Reply::Answer(_) => {
            let (ask, _) = question::writable(app, thread)?;
            (question::forward_label(app, &ask), question::held_back(app, &ask))
        }
        Reply::Decline(key) => {
            if !has_words(app, thread, reply) {
                return None;
            }
            let label = match send::declined_with(app, key) {
                0 | 1 => t(app, "Decline and send", &[]),
                count => t!(app, "Decline all {count} and send", count = count),
            };
            (label, None)
        }
    };
    let (of, reply) = (thread.clone(), reply.clone());
    let mut button = Button::new(label)
        .key("reply")
        .primary()
        .size(ButtonSize::Md)
        .pill()
        .disabled(held_back.is_some())
        .on_press(move |app, tx| {
            // It may have changed under the pointer.
            if just_replied(app, &of) || replying(app, &of).as_ref() != Some(&reply) {
                return;
            }
            match &reply {
                Reply::Answer(_) => {
                    if let Some((ask, _)) = question::writable(app, &of) {
                        question::advance(app, tx, &ask);
                    }
                }
                Reply::Decline(key) => send::decline_with_words(app, tx, key),
            }
            tx.animated();
        });
    if let Some(reason) = held_back.filter(|reason| !reason.is_empty()) {
        button = button.tooltip(reason);
    }
    Some(button.build(app))
}

/// The keys someone pasted into an answer, which wait beside it.
pub fn reply_keys(app: &App, thread: &ThreadRef) -> Option<El> {
    let (ask, question) = question::writable(app, thread)?;
    let field = Field { key: ask.key, question: Arc::new(question) };
    Some(crate::pasted::row_of_keys(app, &field))
}

/// Whether the reply can be spoken. A prefilled answer goes back word for word.
pub fn takes_speech(app: &App, thread: &ThreadRef) -> bool {
    question::writable(app, thread).is_some_and(|(_, question)| question.initial_answer.is_none())
}

/// Adds what was typed while nothing had the focus. False while the box writes a message.
pub fn type_reply(app: &mut App, tx: &mut Tx, thread: &ThreadRef, typed: &str) -> bool {
    let Some(reply) = replying(app, thread) else { return false };
    append(app, tx, thread, &reply, typed);
    true
}

/// Pastes at the end of the reply. False while the box writes a message.
pub fn paste_reply(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    content: &ClipboardContent,
) -> bool {
    let Some(reply) = replying(app, thread) else { return false };
    let mut handled = false;
    if let Reply::Answer(place) = &reply
        && let Some((ask, question)) = question::writable(app, thread)
    {
        let edit = &mut ask.state(app).asking.draft_mut(&question).text;
        edit.set_caret(edit.text.len());
        handled = crate::pasted::holds_keys(app, thread)
            && ask.state(app).asking.paste(&question, content.text())
            || words::paste(app, tx, place, &question, content);
    }
    append(app, tx, thread, &reply, if handled { "" } else { content.text() });
    true
}

/// Names a folder at the end of the reply. `thread` can also be an answer's place. False while the
/// box writes a message.
pub fn name_folder(app: &mut App, tx: &mut Tx, thread: &ThreadRef, link: &str) -> bool {
    let thread = t3_attachments::asked_in(thread).unwrap_or_else(|| thread.clone());
    let Some(reply) = replying(app, &thread) else { return false };
    let joined =
        |edit: &TextEdit| !edit.text.is_empty() && !edit.text.ends_with(char::is_whitespace);
    let gap = if with_text(app, &thread, &reply, joined) == Some(true) { " " } else { "" };
    append(app, tx, &thread, &reply, &format!("{gap}{link} "));
    true
}

/// Adds words at the end of the reply, and puts the cursor after them.
fn append(app: &mut App, tx: &mut Tx, thread: &ThreadRef, reply: &Reply, words: &str) {
    match reply {
        Reply::Answer(_) => {
            let Some((ask, question)) = question::writable(app, thread) else { return };
            let asking = &mut ask.state(app).asking;
            let edit = &mut asking.draft_mut(&question).text;
            edit.set_caret(edit.text.len());
            if !words.is_empty() {
                edit.insert(words);
                asking.typed(&question);
            }
            tx.focus_when_shown(answer_key(&question), false);
        }
        Reply::Decline(key) => {
            let edit = app.get_mut::<Requests>().feedback.entry(key.clone()).or_default();
            edit.set_caret(edit.text.len());
            edit.insert(words);
            tx.focus_when_shown(instead_key(key), false);
        }
    }
    tx.animated();
}

/// Whether a key sends, by the same setting as a message.
fn sends(app: &App, event: &KeyEvent, written: &str) -> bool {
    let mods = event.mods;
    if event.key != Key::Enter || mods.shift || mods.alt {
        return false;
    }
    mods.cmd
        || written.is_empty()
        || match client::settings(app).send_shortcut {
            SendShortcut::Enter => true,
            SendShortcut::ModEnter => false,
            SendShortcut::ModEnterMultiline => !written.contains('\n'),
        }
}

/// The keys of both fields, after what each has of its own.
fn on_key(app: &mut App, tx: &mut Tx, thread: &ThreadRef, event: &KeyEvent) -> bool {
    // Each key of a sentence that began before the request came keeps Return from sending it.
    let typing_on = app.get_mut::<Requests>().still_typing();
    let Some(reply) = replying(app, thread) else { return false };
    let written = with_text(app, thread, &reply, |edit| edit.text.to_string()).unwrap_or_default();
    let mods = event.mods;
    if let Key::Text(typed) = &event.key
        && let Ok(number @ 1..=9) = typed.parse::<usize>()
        && !(mods.cmd || mods.ctrl || mods.logo)
    {
        // With Alt a number picks an option although something is written.
        let picks = mods.alt && matches!(reply, Reply::Answer(_)) || written.is_empty();
        let echoes = t3_composer_layer::echoes(app, thread, number);
        return echoes || picks && !typing_on && t3_composer_layer::press(app, tx, thread, number);
    }
    if event.key == Key::Escape && t3_composer_layer::fold(app, tx, thread) {
        return true;
    }
    sends(app, event, &written) && send_reply(app, tx, thread)
}

/// The text of the reply, for the message box to dress as its own.
pub fn reply_field(app: &App, thread: &ThreadRef, reply: &Reply, style: TextStyle) -> Option<El> {
    match reply {
        Reply::Answer(place) => answer_field(app, thread, place, style),
        Reply::Decline(key) => Some(instead_field(app, thread, key, style)),
    }
}

fn dressed(app: &App, edit: &TextEdit, style: TextStyle, key: String, placeholder: &str) -> El {
    let c = &app.colors;
    let words = t(app, placeholder, &[]);
    text_input(edit, style)
        .key(key)
        .landmark_entry()
        .w_full()
        .label(words.clone())
        .color(c.text)
        .caret(c.text, c.selection)
        .placeholder(words, c.text_faint)
        .spellcheck(true)
}

fn answer_field(app: &App, thread: &ThreadRef, place: &ThreadRef, style: TextStyle) -> Option<El> {
    let (ask, question) = question::writable(app, thread)?;
    let blank = TextEdit::new(question.initial_answer.clone().unwrap_or_default());
    let answered = app.get::<Requests>().answered.get(&ask.key);
    let draft = answered.and_then(|it| it.asking.existing(&question));
    let edit = draft.map_or(&blank, |draft| &draft.text);
    let placeholder = match (question.options.is_empty(), question.multi_select) {
        (true, _) => "Type your answer",
        (_, true) => "Pick any, or type your own answer",
        _ => "Or type your own answer",
    };
    let question = Arc::new(question);
    let [edited, typed, pasted, shown] = std::array::from_fn(|_| (ask.clone(), question.clone()));
    let [listed, changed, into] = std::array::from_fn(|_| place.clone());
    let of = thread.clone();
    let field = dressed(app, edit, style, answer_key(&question), placeholder)
        .on_edit(move |app: &mut App| {
            let (ask, question) = &edited;
            &mut ask.state(app).asking.draft_mut(question).text
        })
        .on_input_change(move |app: &mut App, tx: &mut Tx| {
            let (ask, question) = &typed;
            ask.state(app).asking.typed(question);
            words::list(app, tx, &changed, question);
        })
        .on_input_key(move |app: &mut App, event: &KeyEvent, tx: &mut Tx| {
            words::key(app, tx, &listed, event) || on_key(app, tx, &of, event)
        })
        .on_input_paste(move |app: &mut App, content: &ClipboardContent, tx: &mut Tx| {
            let (ask, question) = &pasted;
            let hidden = crate::pasted::holds_keys(app, &ask.key.0)
                && ask.state(app).asking.paste(question, content.text());
            if hidden {
                tx.animated();
            }
            hidden || words::paste(app, tx, &into, question, content)
        })
        .on_mount(move |app: &mut App, tx: &mut Tx| {
            // Speech and files that arrive later look for it.
            let (ask, question) = &shown;
            ask.state(app).asking.draft_mut(question);
            tx.live_only();
        });
    Some(field)
}

fn instead_field(app: &App, thread: &ThreadRef, key: &RequestKey, style: TextStyle) -> El {
    let blank = TextEdit::default();
    let edit = app.get::<Requests>().feedback.get(key).unwrap_or(&blank);
    let (mine, of) = (key.clone(), thread.clone());
    dressed(app, edit, style, instead_key(key), "Or say what to do instead")
        .on_edit(move |app: &mut App| {
            app.get_mut::<Requests>().feedback.entry(mine.clone()).or_default()
        })
        .on_input_key(move |app: &mut App, event: &KeyEvent, tx: &mut Tx| {
            on_key(app, tx, &of, event)
        })
}

/// An answer, as the holder of pasted keys.
#[derive(Clone)]
pub(crate) struct Field {
    pub key: RequestKey,
    pub question: Arc<Question>,
}

impl crate::pasted::Target for Field {
    fn thread(&self) -> &ThreadRef {
        &self.key.0
    }

    fn draft<'a>(&self, app: &'a App) -> Option<(&'a crate::pasted::Keys, &'a rune::TextEdit)> {
        let answered = app.get::<Requests>().answered.get(&self.key)?;
        let draft = answered.asking.existing(&self.question)?;
        Some((&draft.keys, &draft.text))
    }

    fn keys_mut<'a>(&self, app: &'a mut App) -> Option<&'a mut crate::pasted::Keys> {
        let answered = app.get_mut::<Requests>().answered.get_mut(&self.key)?;
        Some(&mut answered.asking.draft_mut(&self.question).keys)
    }

    fn replace(&self, app: &mut App, tx: &mut Tx, range: std::ops::Range<usize>, text: &str) {
        let Some(answered) = app.get_mut::<Requests>().answered.get_mut(&self.key) else { return };
        let edit = &mut answered.asking.draft_mut(&self.question).text;
        edit.set_selection(range.start, range.end);
        edit.insert(text);
        answered.asking.typed(&self.question);
        tx.animated();
    }
}

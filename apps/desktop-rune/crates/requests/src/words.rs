//! What the answer field shares with the composer: files, the `@` list and speech. All of them
//! know an answer by its place, see [`t3_attachments::answer_place`].

use std::ops::Range;

use rune::{ClipboardContent, El, KeyEvent, TextEdit, Tx};
use t3_composer_menus::{Accepted, Context, Kind, Pill};
use t3_core::{App, ThreadRef};
use t3_store::{Question, Store};

use crate::state::{Answered, Key, Requests};

/// Speaking an answer. The composer has the microphone and lends it out.
#[derive(Clone, Copy)]
pub struct Voice {
    pub button: fn(&App, &ThreadRef) -> Option<El>,
    /// Escape. False when there is nothing to discard.
    pub cancel: fn(&mut App, &mut Tx, &ThreadRef) -> bool,
    pub is_busy: fn(&App, &ThreadRef) -> bool,
}

pub fn lend_voice(app: &mut App, voice: Voice) {
    app.get_mut::<Requests>().voice = Some(voice);
}

pub(crate) fn voice(app: &App) -> Option<Voice> {
    app.get::<Requests>().voice
}

pub(crate) fn place(key: &Key, question: &Question) -> ThreadRef {
    t3_attachments::answer_place(&key.0, &key.1, &question.id)
}

pub(crate) fn has_files(app: &App, key: &Key, question: &Question) -> bool {
    t3_attachments::count(app, &place(key, question)) > 0
}

/// Why these questions cannot be sent yet: files on their way, or someone still speaking.
pub(crate) fn unready(app: &App, key: &Key, questions: &[Question]) -> Option<String> {
    questions.iter().find_map(|question| {
        let place = place(key, question);
        let speaks = voice(app).is_some_and(|voice| (voice.is_busy)(app, &place));
        t3_attachments::block_reason(app, &place).or_else(|| speaks.then(String::new))
    })
}

/// The place of the answer the message box writes now. None while no question is open, only options
/// can answer, or the answer is out.
pub fn answering(app: &App, thread: &ThreadRef) -> Option<ThreadRef> {
    let (ask, question) = crate::question::writable(app, thread)?;
    Some(place(&ask.key, &question))
}

/// The question an answer's place belongs to, while it is open.
fn find(app: &App, place: &ThreadRef) -> Option<(Key, Question)> {
    let thread = t3_attachments::asked_in(place)?;
    let of = |(key, answered): (&Key, &Answered)| {
        let mut questions = answered.questions().iter();
        let question = questions.find(|question| self::place(key, question) == *place)?;
        Some((key.clone(), question.clone()))
    };
    let answered = &app.get::<Requests>().answered;
    answered.iter().filter(|(key, _)| key.0 == thread).find_map(of)
}

/// What is written in an answer. None once its question is gone.
pub fn answer_text<'a>(app: &'a App, place: &ThreadRef) -> Option<&'a TextEdit> {
    let (key, question) = find(app, place)?;
    let answered = app.get::<Requests>().answered.get(&key)?;
    answered.asking.existing(&question).map(|draft| &draft.text)
}

/// Puts words in place of `range` of an answer, with the caret after them.
pub fn write_answer(
    app: &mut App,
    tx: &mut Tx,
    place: &ThreadRef,
    range: Range<usize>,
    words: &str,
) {
    let Some((key, question)) = find(app, place) else { return };
    let Some(answered) = app.get_mut::<Requests>().answered.get_mut(&key) else { return };
    let edit = &mut answered.asking.draft_mut(&question).text;
    if range.end > edit.text.len() {
        return;
    }
    edit.set_selection(range.start, range.end);
    edit.insert(words);
    answered.asking.typed(&question);
    list(app, tx, place, &question);
    tx.animated();
}

pub fn focus_answer(app: &App, tx: &mut Tx, place: &ThreadRef) {
    if let Some((_, question)) = find(app, place) {
        tx.focus_when_shown(crate::reply::answer_key(&question), false);
    }
}

/// Follows what is typed with the list of files and threads an `@` can name.
pub(crate) fn list(app: &mut App, tx: &mut Tx, place: &ThreadRef, question: &Question) {
    // A prefilled answer goes back word for word.
    if question.initial_answer.is_some() {
        return;
    }
    let Some(edit) = answer_text(app, place) else { return };
    let (text, caret) = (edit.text.to_string(), edit.range().1);
    let is_open = t3_composer_menus::active_kind(app, place).is_some();
    let names = t3_composer_menus::detect(&text, caret).is_some_and(|it| it.kind == Kind::Mention);
    if !names && !is_open {
        return;
    }
    let thread = t3_attachments::asked_in(place);
    let shell = thread.as_ref().and_then(|thread| app.get::<Store>().thread(thread));
    let context = Context {
        cwd: shell.and_then(|it| it.worktree_path.clone()),
        project: shell.map(|it| it.project_id.to_string()),
        provider: shell.map(|it| it.model_selection.instance_id.to_string()),
        answering: true,
        ..Context::default()
    };
    t3_composer_menus::set_context(app, place, context);
    t3_composer_menus::update(app, tx, place, &text, caret, true);
    if !names {
        t3_composer_menus::dismiss(app, place);
    }
}

pub(crate) fn accepted(app: &mut App, tx: &mut Tx, Accepted { thread: place, edit }: &Accepted) {
    let Some(written) = answer_text(app, place) else { return };
    if written.text.get(edit.range.clone()) != Some(&*edit.replaces) {
        return;
    }
    // An answer has no context beside its words, so a thread is named by its link.
    let link = match &edit.pill {
        Some(Pill::Context { record }) if record["kind"] == "thread" => {
            let [label, home, thread] =
                ["label", "environmentId", "threadId"].map(|it| record[it].as_str().unwrap_or(""));
            format!("[{label}](t3-thread://v2/{home}/{thread}) ")
        }
        _ => edit.text.clone(),
    };
    write_answer(app, tx, place, edit.range.clone(), &link);
    focus_answer(app, tx, place);
}

/// Keys the list and the microphone use before the field.
pub(crate) fn key(app: &mut App, tx: &mut Tx, place: &ThreadRef, event: &KeyEvent) -> bool {
    if answer_text(app, place).is_some_and(TextEdit::is_composing) {
        return false;
    }
    t3_composer_menus::on_key(app, tx, place, event)
        || event.key == rune::Key::Escape
            && voice(app).is_some_and(|voice| (voice.cancel)(app, tx, place))
}

/// Pasted files, pictures and very long text become files. False leaves the words to the field.
pub(crate) fn paste(
    app: &mut App,
    tx: &mut Tx,
    place: &ThreadRef,
    question: &Question,
    content: &ClipboardContent,
) -> bool {
    let text_chars = answer_text(app, place).map_or(0, |edit| {
        let (start, end) = edit.range();
        edit.text.encode_utf16().count() - edit.text[start..end].encode_utf16().count()
    });
    let as_text = question.initial_answer.is_some();
    let how = t3_attachments::Paste { text_chars, as_text };
    t3_attachments::paste(app, tx, place, content, how)
}

/// Files of questions that are gone went with the answer, or go to the thread's next message.
pub(crate) fn settle_files(app: &mut App, tx: &mut Tx, key: &Key, answered: &Answered) {
    for question in answered.questions() {
        let place = place(key, question);
        if answered.is_sent() {
            t3_attachments::answer_sent(app, &place);
        } else {
            t3_attachments::set_aside(app, tx, &place);
        }
    }
}

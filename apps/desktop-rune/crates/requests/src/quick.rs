//! Answering from a thread's row, for a request that one press can answer. Everything goes the way
//! the card's own buttons go, so whichever comes first is the only answer sent.

use rune::Tx;
use t3_core::{App, ThreadRef};
use t3_prefs::t_in;
use t3_store::{Decision, Id, ItemBody, PendingRequestItem, Question, QuestionOption, Store};

use crate::state::Requests;
use crate::{approval, question, risk};

/// More options do not fit on a row.
const OPTIONS: usize = 3;
/// The room for them in a sidebar of the usual width, and about what a letter and the edges of a
/// button take of it.
const ROOM: usize = 180;
const LETTER: usize = 7;
const EDGES: usize = 20;

/// A longer command does not fit beside the row, and nobody should approve what they cannot read.
const READABLE: usize = 300;
const LINES: usize = 8;

/// What a thread waits for.
pub struct Asked {
    pub words: String,
    /// The command or path an approval is about.
    pub about: Option<String>,
    /// Empty when the answer takes more than a press.
    pub answers: Vec<Quick>,
    /// An answer is on its way.
    pub sent: bool,
    /// Why the last answer did not arrive.
    pub problem: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Quick {
    pub request: Id,
    answer: Answer,
    pub label: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Answer {
    Approve,
    Decline,
    Option(usize),
}

impl Quick {
    /// The one that lets the agent go on.
    pub fn is_main(&self) -> bool {
        self.answer == Answer::Approve
    }
}

/// The request the thread's card shows first. None while nothing waits or the thread is not open.
pub fn asked(app: &App, thread: &ThreadRef) -> Option<Asked> {
    let detail = app.get::<Store>().detail(thread)?;
    let state = app.get::<Requests>();
    let finish = |id: &Id, words, about, answers: Vec<Quick>| {
        let key = (thread.clone(), id.clone());
        let (sent, problem) = (state.outbox.contains(&key), state.errors.get(&key).cloned());
        Asked { words, about, answers, sent, problem }
    };
    if let Some(pending) = detail.pending_requests().first() {
        let request = approval::body(pending)?;
        let filled = |words: &Option<String>| words.clone().filter(|it| !it.trim().is_empty());
        let words = filled(&request.reason).unwrap_or_else(|| approval::title(app, request));
        return Some(finish(&pending.id, words, filled(&request.prompt), decisions(app, pending)));
    }
    let ask = question::first(app, thread)?;
    let ItemBody::UserInputRequest(request) = &ask.item.body else { return None };
    let words = request.questions.first()?.question.clone();
    let can = question::is_answerable(app, &ask.key);
    let answers = if can { options(&ask.key.1, &request.questions) } else { Vec::new() };
    Some(finish(&ask.key.1, words, None, answers))
}

/// Decline and Approve, where the provider offers both plainly. A decision with a warning, or about
/// a long command or something risky, needs the message box, which shows it all.
fn decisions(app: &App, pending: &PendingRequestItem) -> Vec<Quick> {
    let Some(request) = approval::body(pending) else { return Vec::new() };
    let readable = request.prompt.as_deref().is_none_or(is_readable);
    if !approval::is_live(pending) || risk::is_risky(request) || !readable {
        return Vec::new();
    }
    let choices = approval::choices(app, request);
    let plain = |decision| {
        choices.iter().any(|choice| choice.decision == decision && choice.warning.is_none())
    };
    if !plain(Decision::Decline) || !plain(Decision::Accept) {
        return Vec::new();
    }
    let quick = |answer, label| Quick {
        request: pending.id.clone(),
        answer,
        label: t_in(app, approval::VERB, label, &[]),
    };
    vec![quick(Answer::Decline, "Decline"), quick(Answer::Approve, "Approve")]
}

fn is_readable(words: &str) -> bool {
    words.chars().count() <= READABLE && words.lines().count() <= LINES
}

/// The options of a single question, when one of them is the whole answer.
fn options(request: &Id, questions: &[Question]) -> Vec<Quick> {
    let [question] = questions else { return Vec::new() };
    let wide = |option: &QuestionOption| short(&option.label).chars().count() * LETTER + EDGES;
    let fits = question.options.iter().map(wide).sum::<usize>() <= ROOM;
    if question.multi_select || question.options.len() > OPTIONS || !fits {
        return Vec::new();
    }
    let quick = |(index, option): (usize, &QuestionOption)| Quick {
        request: request.clone(),
        answer: Answer::Option(index),
        label: short(&option.label).to_owned(),
    };
    question.options.iter().enumerate().map(quick).collect()
}

/// Agents mark their own favourite in its name, which a row has no room for.
fn short(label: &str) -> &str {
    label.trim().trim_end_matches("(Recommended)").trim_end()
}

/// Sends an answer, unless the thread has moved on to another request since it was drawn.
pub fn press(app: &mut App, tx: &mut Tx, thread: &ThreadRef, quick: &Quick) {
    let open = asked(app, thread).filter(|asked| !asked.sent);
    if !open.is_some_and(|asked| asked.answers.contains(quick)) {
        return;
    }
    let key = (thread.clone(), quick.request.clone());
    match quick.answer {
        Answer::Approve => {
            approval::decide(app, tx, &key, Decision::Accept);
        }
        Answer::Decline => {
            approval::decide(app, tx, &key, Decision::Decline);
        }
        Answer::Option(index) => {
            if let Some(ask) = question::first(app, thread) {
                question::pick(app, tx, &ask.elsewhere(), index);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question(labels: &[&str]) -> Question {
        let option = |label: &&str| QuestionOption { label: (*label).into(), ..Default::default() };
        Question { options: labels.iter().map(option).collect(), ..Question::default() }
    }

    fn labels(questions: &[Question]) -> Vec<String> {
        options(&"r".into(), questions).into_iter().map(|it| it.label).collect()
    }

    #[test]
    fn only_a_short_single_question_is_answered_on_a_row() {
        let short = question(&["CSV (Recommended)", " JSON "]);
        assert_eq!(labels(std::slice::from_ref(&short)), ["CSV", "JSON"]);
        assert!(labels(&[question(&["A", "B", "C", "D"])]).is_empty(), "too many");
        assert!(labels(&[question(&["Keep the old timer for now", "No"])]).is_empty(), "too long");
        assert!(labels(&[short.clone(), short.clone()]).is_empty(), "two questions");
        assert!(labels(&[Question { multi_select: true, ..short }]).is_empty(), "several answers");
    }

    #[test]
    fn a_command_that_does_not_fit_is_not_approved_on_a_row() {
        assert!(is_readable("cargo test"));
        assert!(!is_readable(&"rm -r a ".repeat(50)));
        assert!(!is_readable(&"ls\n".repeat(9)));
    }

    #[test]
    fn a_press_answers_only_the_request_it_was_drawn_for() {
        let mut app = App::default();
        t3_store::register(&mut app);
        t3_prefs::register(&mut app);
        app.insert(Requests::default());
        let mut tx = Tx::default();
        let thread = t3_store::fixtures::fill(&mut app).asking;
        assert!(asked(&app, &thread).unwrap().answers.is_empty(), "it touches production");
        t3_store::fixtures::ask_to_run(&mut app, &mut tx, &thread, "bun test sessions");
        let first = asked(&app, &thread).unwrap();
        let approve = first.answers.iter().find(|it| it.is_main()).expect("a plain approval");
        let stale = Quick { request: "another".into(), ..approve.clone() };
        press(&mut app, &mut tx, &thread, &stale);
        assert!(!app.get::<Requests>().outbox.contains(&(thread.clone(), stale.request)));

        assert!(!first.sent);
        press(&mut app, &mut tx, &thread, approve);
        // Without a server it fails at once, and the row says so and offers it again.
        let after = asked(&app, &thread).unwrap();
        assert!(after.sent || after.problem.is_some() && after.answers.contains(approve));
    }
}

//! The numbered answers of a card. Every kind of request has the same shape: what can be pressed,
//! and a line for the person's own words.

use t3_core::App;
use t3_prefs::{t, t_in};
use t3_requests::takes_text;
use t3_store::{ApprovalRequest, Decision, ItemBody};

use crate::judge::{looks_dangerous, safe_first};
use crate::queue::{Ask, plan};
use crate::state::{AnswerAll, Card, questions};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Does {
    Decide(Decision),
    /// Picks an option of the question, by its place there.
    Pick(usize),
    Implement,
    /// Goes to the field.
    Write,
}

pub struct Row {
    pub does: Does,
    pub label: String,
    pub detail: Option<String>,
    /// None where only one can be picked.
    pub checked: Option<bool>,
    dangerous: bool,
}

impl Row {
    fn new(does: Does, label: String) -> Self {
        Self { does, label, detail: None, checked: None, dangerous: false }
    }
}

pub fn rows(app: &App, card: &Card) -> Vec<Row> {
    let mut rows = match &card.ask {
        Ask::Approval(_, item) => {
            let ItemBody::ApprovalRequest(request) = &item.body else { return Vec::new() };
            approval(app, request)
        }
        Ask::Question(_, item) => question(app, card, &item.body),
        Ask::Plan(item) => {
            let markdown = plan(item).map(|plan| &*plan.markdown).unwrap_or_default();
            let title = markdown.lines().find(|line| !line.trim().is_empty()).unwrap_or_default();
            let mut implement = Row::new(Does::Implement, t(app, "Implement", &[]));
            implement.dangerous = looks_dangerous(title);
            vec![implement, Row::new(Does::Write, t(app, "Ask for changes to the plan", &[]))]
        }
        Ask::Elsewhere(..) | Ask::Loading => Vec::new(),
    };
    safe_first(&mut rows, |row| row.dangerous);
    rows
}

fn approval(app: &App, request: &ApprovalRequest) -> Vec<Row> {
    let risky = request.full_access_override.as_deref() == Some("provider_check")
        || request.push_hooks.is_some()
        || request.prompt.as_deref().is_some_and(looks_dangerous);
    let mut choices = t3_requests::choices(app, request);
    // Approve, decline, then what reaches further than this one request.
    choices.sort_by_key(|choice| match choice.decision {
        Decision::Accept => 0,
        Decision::Decline => 1,
        Decision::Cancel => 3,
        _ => 2,
    });
    let rows = choices.into_iter().map(|choice| {
        let allows_once = choice.decision == Decision::Accept;
        let refuses = matches!(choice.decision, Decision::Decline | Decision::Cancel);
        let label = match choice.decision {
            Decision::Cancel => t(app, "Decline and stop the agent", &[]),
            _ => choice.label,
        };
        let dangerous = !refuses && (!allows_once || risky || choice.warning.is_some());
        let detail = choice.warning;
        Row { detail, dangerous, ..Row::new(Does::Decide(choice.decision), label) }
    });
    let words = t(app, "Decline and say what to do instead", &[]);
    rows.chain([Row::new(Does::Write, words)]).collect()
}

fn question(app: &App, card: &Card, body: &ItemBody) -> Vec<Row> {
    let fresh = t3_requests::Asking::default();
    let draft = app.get::<AnswerAll>().draft(&card.key());
    let asking = draft.map_or(&fresh, |draft| &draft.asking);
    let Some(question) = asking.current(questions(body)) else { return Vec::new() };
    let options = question.options.iter().enumerate().map(|(index, option)| {
        let detail = option.description.trim();
        let detail = (!detail.is_empty() && detail != option.label.trim()).then(|| detail.into());
        let checked = question.multi_select.then(|| asking.is_selected(question, option));
        let dangerous = looks_dangerous(&option.label);
        Row { detail, checked, dangerous, ..Row::new(Does::Pick(index), option.label.clone()) }
    });
    let words = takes_text(question).then(|| {
        let label = t_in(app, "answer to an agent's question", "Type your own answer", &[]);
        Row::new(Does::Write, label)
    });
    options.chain(words).collect()
}

//! Approvals: what the agent wants to do, and every decision the provider offers on it. All that
//! wait are one row on the message box, looked at one by one.

use std::time::{Duration, Instant};

use rune::{El, Tx, col, row, text};
use t3_composer_layer::{Action, Item as Row, Order};
use t3_core::{App, ThreadRef};
use t3_prefs::{t, t_in};
use t3_store::{
    ApprovalOption, ApprovalRequest, Decision, ItemBody, PendingRequestItem, PushHooks,
    RequestKind, Store, interrupt, quiet,
};
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, MenuItem, Placement, Tone, font, menu, notice};

use crate::state::{self, Requests};
use crate::{approval_text, helpers, risk, send};

pub const VERB: &str = "verb, response to an approval request";
/// The second click of a double click must not allow the request that takes this one's place.
const GUARD: Duration = Duration::from_millis(600);

pub struct Choice {
    pub decision: Decision,
    pub label: String,
    pub warning: Option<String>,
}

/// Every decision the provider offers on a request.
pub fn choices(app: &App, request: &ApprovalRequest) -> Vec<Choice> {
    let offered = |option: &ApprovalOption| {
        let decision = Decision::parse(&option.decision);
        let label = if option.scope.as_deref() == Some("project") {
            t(app, "Always allow in this project", &[])
        } else {
            option.label.clone()
        };
        let warning = option.warning.clone();
        (decision != Decision::Unknown).then_some(Choice { decision, label, warning })
    };
    if let Some(options) = &request.options {
        return options.iter().filter_map(offered).collect();
    }
    let make = |decision, label| Choice { decision, label, warning: None };
    vec![
        make(Decision::Cancel, t_in(app, VERB, "Cancel", &[])),
        make(Decision::Decline, t_in(app, VERB, "Decline", &[])),
        make(Decision::AcceptForSession, t(app, "Always allow this session", &[])),
        make(Decision::Accept, t_in(app, VERB, "Approve", &[])),
    ]
}

/// Whether an answer can still reach the agent that asks.
pub fn is_live(pending: &PendingRequestItem) -> bool {
    &*pending.request.response_capability.kind == "live"
}

/// An approval, and the thread that answers it: the open one, or a subagent of it.
pub struct Ask {
    pub thread: ThreadRef,
    pub pending: PendingRequestItem,
    /// The subagent's name.
    from: Option<String>,
}

impl Ask {
    pub fn key(&self) -> state::Key {
        (self.thread.clone(), self.pending.id.clone())
    }

    fn is_sent(&self, app: &App) -> bool {
        app.get::<Requests>().outbox.contains(&self.key())
    }

    fn is_live(&self) -> bool {
        is_live(&self.pending)
    }

    /// Whether the message box can say what to do instead. A subagent's own thread has its box.
    pub fn takes_words(&self, app: &App) -> bool {
        self.from.is_none() && self.is_live() && !self.is_sent(app)
    }
}

/// What waits for approval: the thread's own first, then what its subagents ask.
pub fn asks(app: &App, thread: &ThreadRef) -> Vec<Ask> {
    let store = app.get::<Store>();
    let of = |thread: &ThreadRef, from: Option<String>| {
        let pending = store.detail(thread).map(|it| it.pending_requests()).unwrap_or_default();
        let asks = pending.into_iter().filter(|it| body(it).is_some());
        let asks = asks.map(|pending| Ask { thread: thread.clone(), pending, from: from.clone() });
        asks.collect::<Vec<_>>()
    };
    let children = state::asking_children(app, thread).into_iter().flat_map(|child| {
        let name = store.thread(&child).map(|it| it.title.clone()).unwrap_or_default();
        of(&child, Some(name))
    });
    of(thread, None).into_iter().chain(children).collect()
}

/// The one on show: what was stepped to, else the first that is not answered yet.
pub fn on_show(app: &App, thread: &ThreadRef, asks: &[Ask]) -> usize {
    let chosen = app.get::<Requests>().on_show.get(thread);
    let chosen = asks.iter().position(|ask| Some(&ask.pending.id) == chosen && !ask.is_sent(app));
    chosen.or_else(|| asks.iter().position(|ask| !ask.is_sent(app))).unwrap_or(0)
}

/// The same while the oldest one waits, so that answering it counts as something new to look at.
pub fn row_key(asks: &[Ask]) -> Option<String> {
    asks.first().map(|ask| format!("approval-{}", ask.pending.id))
}

pub fn title(app: &App, request: &ApprovalRequest) -> String {
    let words = match request.request_kind {
        _ if request.push_hooks.is_some() => "Run this repository's push hooks?",
        RequestKind::FileRead => "Read this file?",
        RequestKind::FileChange => "Change this file?",
        RequestKind::McpElicitation | RequestKind::Permission => match &request.app_name {
            Some(name) => return t!(app, "Allow {app}?", app = name.as_str()),
            None => "Allow this?",
        },
        _ => "Run this command?",
    };
    t(app, words, &[])
}

fn override_words(app: &App, why: &str) -> String {
    let words = if why == "ask_rule" {
        "Full access skips approvals, but an ask rule in the agent's own settings matches this \
         action, so it still asks. Remove or narrow that rule to stop these prompts."
    } else {
        "Full access skips approvals, but the agent still stops for a few safety checks of its own \
         that no setting can skip, such as a delete whose path it can't verify. T3 Code can't turn \
         these off, so check the request and approve it if it's what you expect."
    };
    t(app, words, &[])
}

pub fn body(pending: &PendingRequestItem) -> Option<&ApprovalRequest> {
    match &pending.item.body {
        ItemBody::ApprovalRequest(request) => Some(request),
        _ => None,
    }
}

pub fn item(app: &App, thread: &ThreadRef) -> Option<Row> {
    let asks = asks(app, thread);
    let at = on_show(app, thread, &asks);
    let ask = asks.get(at)?;
    let request = body(&ask.pending)?;
    let risky = risk::is_risky(request);
    let what = request.prompt.as_deref().unwrap_or_default();
    let what = what.split_whitespace().collect::<Vec<_>>().join(" ");
    let what = approval_text::spelled_out(&what);
    // A message to this thread does not wait for what a subagent asks.
    let folded = match ask.from {
        Some(_) => what.clone(),
        None => crate::reply::folded_words(app, thread, "Your message waits until you decide"),
    };
    let short = match asks.len() {
        1 => t(app, "an approval", &[]),
        count => t!(app, "{count} approvals", count = count),
    };
    let (glyph, tone) = match risky {
        true => (Icon::TriangleAlert, Tone::Error),
        false => (Icon::ShieldQuestion, Tone::Warning),
    };
    let mut row = Row::new(row_key(&asks)?, Order::Asks, glyph, title(app, request))
        .tone(tone)
        .short(short)
        .closed(what)
        .folds(folded)
        .writes(ask.takes_words(app))
        .steps(at, asks.len())
        .body(details(app, thread, ask, request));
    let step = |to: usize| {
        let (thread, to) = (thread.clone(), asks[to].pending.id.clone());
        move |app: &mut App, _: &mut Tx| {
            app.get_mut::<Requests>().on_show.insert(thread.clone(), to.clone());
        }
    };
    if at > 0 {
        row = row.step_back(step(at - 1));
    }
    if at + 1 < asks.len() {
        row = row.step_on(step(at + 1));
    }
    if risky {
        // Out of habit, these would allow it. They say so and do nothing.
        for number in [1, 2] {
            let id = ask.pending.id.clone();
            row = row.key(number, move |app, _| {
                app.get_mut::<Requests>().nudged = Some(id.clone());
            });
        }
    }
    Some(actions(app, ask, request, risky).into_iter().fold(row, Row::action))
}

/// Every decision the provider offers, the best one last. For a risky one that is Decline: it
/// stands where Approve would, so a press too many allows nothing.
fn actions(app: &App, ask: &Ask, request: &ApprovalRequest, risky: bool) -> Vec<Action> {
    let off = ask.is_sent(app) || !ask.is_live();
    let mut choices = choices(app, request);
    choices.sort_by_key(|choice| match choice.decision {
        Decision::AcceptForSession | Decision::AcceptAlways => 2,
        Decision::Accept if risky => 1,
        Decision::Accept => 3,
        Decision::Decline if risky => 3,
        Decision::Decline => 1,
        _ => 0,
    });
    let make = |choice: Choice| {
        let (key, decision) = (ask.key(), choice.decision);
        let action = Action::new(choice.label, move |app, tx| decide(app, tx, &key, decision))
            .warning(choice.warning)
            .disabled(off);
        match decision {
            Decision::Accept if risky => action.no_number(),
            Decision::Accept => action.main().number(1),
            Decision::AcceptForSession | Decision::AcceptAlways if risky => action.in_menu(),
            Decision::AcceptForSession => action.number(2),
            Decision::Decline => action.number(3),
            Decision::AcceptAlways => action.no_number(),
            _ => action.in_menu(),
        }
    };
    choices.into_iter().map(make).collect()
}

/// What a button of an approval does, wherever it stands.
pub fn decide(app: &mut App, tx: &mut Tx, key: &state::Key, decision: Decision) {
    let allows = !matches!(decision, Decision::Decline | Decision::Cancel);
    let state = app.get_mut::<Requests>();
    if allows && state.decided.is_some_and(|before| before.elapsed() < GUARD) {
        return;
    }
    let words = state.feedback.get(key).is_some_and(|edit| !edit.text.trim().is_empty());
    state.decided = Some(Instant::now());
    // Words in the message box are the reason for declining, so they go along.
    if decision == Decision::Decline && words {
        send::decline_with_words(app, tx, key);
    } else {
        send::decide(app, tx, &key.0, &key.1, decision);
    }
}

/// What it wants in full, and what else there is to know before deciding.
fn details(app: &App, thread: &ThreadRef, ask: &Ask, request: &ApprovalRequest) -> El {
    let c = &app.colors;
    let quiet = |words: String| text(words).font(font::ROW).color(c.text_muted).wrap();
    let from = ask.from.as_ref().map(|name| {
        let (owner, to) = (thread.clone(), ask.thread.clone());
        let words = t!(app, "Asked by {title}", title = name.as_str());
        row().w_full().child(t3_ui::text_button(app, "open", words, move |app, tx| {
            helpers::open(app, tx, &owner, &to);
        }))
    });
    let reason = request.reason.as_deref().map(str::trim).filter(|words| !words.is_empty());
    let why = request.full_access_override.as_deref().map(|why| override_words(app, why));
    let gone = (!ask.is_live()).then(|| match ask.from {
        None => {
            let words = "Provider process is gone. Interrupt or restart the run to respond.";
            notice(app, Tone::Warning, t(app, words, &[]), stop_button(app, &ask.thread))
        }
        Some(_) => {
            let words =
                "Provider process is gone. Interrupt or restart the child thread to respond.";
            notice(app, Tone::Warning, t(app, words, &[]), None)
        }
    });
    let nudged = app.get::<Requests>().nudged.as_ref() == Some(&ask.pending.id);
    let nudge = nudged.then(|| {
        let words = "Number keys do not allow this one. Click the button if you mean it.";
        text(t(app, words, &[])).key("nudge").font(font::ROW).color(c.attention).wrap()
    });
    col()
        .key(format!("approval-{}", ask.pending.id))
        .w_full()
        .gap(8.0)
        .children(from)
        .child(detail(app, &ask.pending.id, request))
        .children(reason.map(|words| quiet(words.to_owned()).selectable(true)))
        .children(why.map(quiet))
        .children(gone)
        .children(nudge)
        .children(problem(app, &ask.key()))
}

/// What went wrong with the last answer to a request.
pub fn problem(app: &App, key: &crate::state::Key) -> Option<El> {
    let words = app.get::<Requests>().errors.get(key)?;
    let line = text(words).key("error").font(font::ROW).color(app.colors.error).wrap();
    Some(line.role("alert").transition(rune::Transition::opacity()))
}

/// Stops the run, for a request that nothing can answer any more.
pub fn stop_button(app: &App, thread: &ThreadRef) -> Option<Button> {
    let run = app.get::<Store>().detail(thread)?.active_run()?.id.clone();
    let thread = thread.clone();
    let button = Button::icon(Icon::CircleStop, t(app, "Stop generation", &[])).key("stop");
    Some(button.on_press(move |app, tx| interrupt(app, tx, &thread, Some(&run), quiet)))
}

/// What a request asks to do, word for word.
pub fn detail(app: &App, id: &str, request: &ApprovalRequest) -> El {
    let c = &app.colors;
    let frame = col().w_full().gap(6.0).px(12.0).py(10.0).radius(8.0).fill(c.text.alpha(0.05));
    if let Some(hooks) = &request.push_hooks {
        return push_hooks(app, frame, hooks);
    }
    let label = title(app, request);
    let prompt = request.prompt.as_deref().filter(|prompt| !prompt.trim().is_empty());
    let mono = request.request_kind == RequestKind::Command && prompt.is_some();
    let shown = prompt.unwrap_or(&label);
    frame.children(approval_text::view(app, id, &label, shown, mono))
}

fn push_hooks(app: &App, frame: El, hooks: &PushHooks) -> El {
    let c = &app.colors;
    let line = |name: String, value: &str, note: Option<&str>| {
        col()
            .w_full()
            .gap(2.0)
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(text(name).font(font::SMALL).color(c.text_muted))
                    .children(note.map(|note| {
                        text(note).font(font::SMALL_MEDIUM).color(c.text).truncate().shrink()
                    })),
            )
            .children(approval_text::view(app, value, value, value, true))
    };
    let configured = "a hook Git's configuration defines";
    let configured = t_in(app, configured, "Configured hook", &[]);
    frame
        .child(line(t_in(app, "field label", "Branch", &[]), &hooks.branch, None))
        .children(hooks.files.iter().map(|file| line(t(app, "Hook file", &[]), file, None)))
        .children(
            hooks
                .commands
                .iter()
                .map(|hook| line(configured.clone(), &hook.command, Some(&hook.name))),
        )
}

/// The decisions as buttons, for where there is no message box.
fn buttons(
    app: &App,
    thread: &ThreadRef,
    pending: &PendingRequestItem,
    request: &ApprovalRequest,
) -> El {
    let key = (thread.clone(), pending.id.clone());
    let off = app.get::<Requests>().outbox.contains(&key) || !is_live(pending);
    let answer = |decision: Decision| {
        let key = key.clone();
        move |app: &mut App, tx: &mut Tx| decide(app, tx, &key, decision)
    };
    // As on the message box, a risky one has Decline where Approve would stand.
    let best = if risk::is_risky(request) { Decision::Decline } else { Decision::Accept };
    let (mut main, mut more) = (Vec::new(), Vec::new());
    for choice in choices(app, request) {
        match choice.decision {
            Decision::Decline | Decision::Accept => main.push(choice),
            _ => more.push(choice),
        }
    }
    main.sort_by_key(|choice| choice.decision == best);
    let rest = (!more.is_empty()).then(|| {
        let label = t(app, "More approval options", &[]);
        let trigger = Button::icon(Icon::Ellipsis, label).key("more").ghost().size(ButtonSize::Sm);
        let items = more.into_iter().map(|choice| {
            let mut item = MenuItem::new(choice.label)
                .key(choice.decision.as_str())
                .on_select(answer(choice.decision));
            if let Some(warning) = choice.warning {
                item = item.icon(Icon::TriangleAlert).detail(warning);
            }
            item
        });
        menu(app, &format!("more-brief-{}", pending.id), trigger.disabled(off).build(app), |menu| {
            menu.items(items).placement(Placement::TopEnd)
        })
    });
    let main = main.into_iter().map(|choice| {
        let is_best = choice.decision == best;
        let kind = if is_best { ButtonKind::Primary } else { ButtonKind::Secondary };
        let mut button = Button::new(choice.label)
            .key(choice.decision.as_str())
            .kind(kind)
            .size(ButtonSize::Sm)
            .disabled(off)
            .on_press(answer(choice.decision));
        if let Some(warning) = choice.warning {
            button = button.lead(Icon::TriangleAlert).tooltip(warning);
        }
        button.build(app)
    });
    row().gap(8.0).items_center().children(rest).children(main)
}

/// What a helper wants to do and the decisions on it, for a list that names the helper itself.
pub fn brief(app: &App, thread: &ThreadRef, pending: &PendingRequestItem) -> Option<El> {
    let request = body(pending)?;
    let c = &app.colors;
    let reason = request.reason.as_deref().map(str::trim).filter(|words| !words.is_empty());
    let gone = (!is_live(pending)).then(|| {
        let words = "Provider process is gone. Interrupt or restart the child thread to respond.";
        notice(app, Tone::Warning, t(app, words, &[]), None)
    });
    let why = request
        .full_access_override
        .as_deref()
        .map(|why| text(override_words(app, why)).font(font::SMALL).color(c.text_muted).wrap());
    let label = title(app, request);
    let view =
        col()
            .key(format!("brief-{}", pending.id))
            .role("group")
            .label(label)
            .w_full()
            .px(16.0)
            .gap(8.0)
            .children(reason.map(|words| {
                text(words).font(font::ROW).color(c.text_muted).wrap().selectable(true)
            }))
            .child(detail(app, &format!("brief-{}", pending.id), request))
            .children(gone)
            .children(why)
            .children(problem(app, &(thread.clone(), pending.id.clone())))
            .child(buttons(app, thread, pending, request).self_end());
    Some(view)
}

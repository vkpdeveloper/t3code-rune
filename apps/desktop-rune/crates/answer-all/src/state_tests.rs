use std::net::TcpListener;

use t3_core::Environment;
use t3_store::fixtures;

use super::*;

/// A thread that waits for an approval and a set of questions. The machine never answers.
struct Scene {
    app: App,
    tx: Tx,
    thread: ThreadRef,
}

fn scene() -> Scene {
    let folder = std::env::temp_dir().join(format!("t3-answer-all-{}", new_id()));
    let (mut app, mut tx) = (App::default(), Tx::default());
    t3_store::register(&mut app);
    t3_prefs::register_in(&mut app, &folder);
    t3_ui::register(&mut app);
    t3_bots::register(&mut app);
    t3_requests::register(&mut app);
    let thread = fixtures::fill(&mut app).asking;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut socket = tungstenite::accept(listener.accept().unwrap().0).unwrap();
        while socket.read().is_ok() {}
    });
    let client = t3_rpc::Client::connect(&url, |_| {}).unwrap();
    let (http_base, access_token) = (String::new(), String::new());
    let machine = Environment { label: "Test".into(), http_base, access_token, client };
    app.environments.insert(fixtures::ENVIRONMENT.into(), machine);
    let quiet = serde_json::json!({
        "pendingRuntimeRequest": null, "pendingGuestMessageCount": 0,
        "pendingBackgroundTasks": [], "hasActionableProposedPlan": false,
    });
    let all: Vec<_> = app.get::<Store>().threads().map(|(_, it)| it.id.clone()).collect();
    for id in all.iter().filter(|id| **id != thread.thread) {
        fixtures::patch(&mut app, &mut tx, id, quiet.clone());
    }
    // The fixtures' list names a request that their conversation does not have.
    let request = app.get::<Store>().thread(&thread).unwrap().pending_runtime_request.clone();
    let created = serde_json::to_value(request.unwrap().created_at).unwrap();
    let request = serde_json::json!({ "id": "approval", "kind": "command", "createdAt": created });
    let request = serde_json::json!({ "pendingRuntimeRequest": request });
    fixtures::patch(&mut app, &mut tx, "asking", request);
    let state = AnswerAll::load(&app);
    app.insert(state);
    app.on::<t3_store::DetailChanged>(|app, tx, it| changed(app, tx, Some(&it.0)));
    Scene { app, tx, thread }
}

impl Scene {
    fn open(&mut self) {
        toggle(&mut self.app, &mut self.tx);
        self.wait();
    }

    /// As if the person had looked at the card.
    fn wait(&mut self) {
        let pass = self.app.get_mut::<AnswerAll>().pass.as_mut().unwrap();
        pass.changed -= SURPRISE;
    }

    fn choose(&mut self, number: usize) {
        choose(&mut self.app, &mut self.tx, number - 1);
    }

    fn card(&self) -> Option<String> {
        let card = self.app.get::<AnswerAll>().pass.as_ref()?.card.as_ref()?;
        Some(card.ask.id().to_string())
    }

    fn given(&self) -> Vec<String> {
        self.app.get::<AnswerAll>().given().map(|answer| answer.label.clone()).collect()
    }

    fn saved(&self) -> usize {
        ui_state::get::<Vec<Saved>>(&self.app, SAVED).map_or(0, |saved| saved.len())
    }

    fn write(&mut self, words: &str) {
        let pass = self.app.get::<AnswerAll>().pass.as_ref().unwrap();
        let key = pass.card.as_ref().unwrap().key();
        self.app.get_mut::<AnswerAll>().draft_mut(&key).text = TextEdit::new(words);
    }

    fn resolve(&mut self, request: &str) {
        fixtures::resolve(&mut self.app, &mut self.tx, &self.thread, request);
    }
}

#[test]
fn an_answer_is_held_and_undo_takes_it_back_whole() {
    let mut it = scene();
    it.open();
    assert_eq!(it.card().as_deref(), Some("approval"));
    // The command names production, so approving it is not the first number.
    it.choose(1);
    assert_eq!(it.given(), ["Declined"]);
    assert_eq!((it.card().as_deref(), it.saved()), (Some("questions"), 1));
    assert_eq!(it.app.get::<AnswerAll>().held().unwrap().left(), 4);
    // The same key again, pressed before the next card was seen.
    it.choose(1);
    assert_eq!((it.given().len(), it.app.get::<AnswerAll>().drafts.len()), (1, 0));

    undo(&mut it.app, &mut it.tx);
    assert_eq!((it.card().as_deref(), it.saved()), (Some("approval"), 0));
    assert!(it.given().is_empty() && it.app.get::<AnswerAll>().took().is_none());
    it.wait();
    it.choose(2);
    assert_eq!(it.given(), ["Approved"]);
}

#[test]
fn return_sends_words_and_never_approves() {
    let mut it = scene();
    it.open();
    submit(&mut it.app, &mut it.tx);
    it.write("  ");
    submit(&mut it.app, &mut it.tx);
    assert!(it.given().is_empty());
    it.write("Use staging first");
    submit(&mut it.app, &mut it.tx);
    assert_eq!(it.given(), ["Use staging first"]);
    let reply = it.app.get::<AnswerAll>().held().unwrap().reply.clone();
    assert!(matches!(reply, Reply::Redirect { declined: false, .. }));

    undo(&mut it.app, &mut it.tx);
    let state = it.app.get::<AnswerAll>();
    let key = state.pass.as_ref().unwrap().card.as_ref().unwrap().key();
    assert_eq!(state.draft(&key).unwrap().text.text.as_str(), "Use staging first");
}

#[test]
fn a_set_of_questions_is_answered_on_one_card() {
    let mut it = scene();
    it.resolve("approval");
    it.open();
    assert_eq!(it.card().as_deref(), Some("questions"));
    it.choose(1);
    assert!(it.given().is_empty(), "there is a second question");
    for number in [1, 3, 2, 3] {
        it.wait();
        it.choose(number);
    }
    it.wait();
    it.choose(3);
    submit(&mut it.app, &mut it.tx);
    assert_eq!(it.given(), ["7 days, Web, Admin, Docs"]);
    assert_eq!(it.card(), None);
}

#[test]
fn what_was_answered_elsewhere_leaves_and_does_not_count() {
    let mut it = scene();
    it.open();
    it.resolve("approval");
    assert_eq!(it.card().as_deref(), Some("questions"));
    // Just now there was another card under the finger.
    it.choose(1);
    assert!(it.app.get::<AnswerAll>().drafts.is_empty());

    let mut it = scene();
    it.open();
    it.choose(1);
    it.resolve("approval");
    assert_eq!((it.given().len(), it.saved()), (0, 0));
    assert_eq!(it.card().as_deref(), Some("questions"));
}

#[test]
fn skipping_changes_nothing_and_can_be_made_up_for() {
    let mut it = scene();
    it.open();
    skip(&mut it.app, &mut it.tx);
    skip(&mut it.app, &mut it.tx);
    assert_eq!((it.card(), it.saved()), (None, 0));
    again(&mut it.app, &mut it.tx);
    assert_eq!(it.card().as_deref(), Some("approval"));
    close(&mut it.app, &mut it.tx);
    assert!(!is_open(&it.app) && it.app.get::<AnswerAll>().answers.is_empty());
}

#[test]
fn an_answer_that_fails_comes_back() {
    let mut it = scene();
    it.open();
    it.choose(1);
    let serial = it.app.get::<AnswerAll>().held().unwrap().serial;
    // The test has no connection to send on.
    send(&mut it.app, &mut it.tx, serial);
    assert_eq!((it.given().len(), it.saved()), (0, 0));
    assert_eq!(it.card().as_deref(), Some("questions"), "what is being read stays");
    skip(&mut it.app, &mut it.tx);
    assert_eq!(it.card().as_deref(), Some("approval"));
}

#[test]
fn helpers_and_side_chats_wait_in_the_same_line() {
    let mut it = scene();
    let asks = |lineage: serde_json::Value| {
        serde_json::json!({
            "lineage": lineage,
            "pendingRuntimeRequest":
                { "id": "r", "kind": "command", "createdAt": "2026-12-25T01:36:03.127Z" },
        })
    };
    let helper = serde_json::json!({
        "parentThreadId": "long", "relationshipToParent": "subagent", "rootThreadId": "long",
    });
    let side = serde_json::json!({
        "parentThreadId": "long", "sideChat": true, "rootThreadId": "long",
    });
    fixtures::patch(&mut it.app, &mut it.tx, "agent", asks(helper));
    fixtures::patch(&mut it.app, &mut it.tx, "issue", asks(side));
    let targets = queue::targets(&it.app);
    let names = |target: &Target| {
        let above = target.above.as_ref().map(|above| above.thread.to_string());
        (target.thread.thread.to_string(), above, target.side_chat)
    };
    let found: Vec<_> = targets.iter().map(names).collect();
    assert!(found.contains(&("agent".into(), Some("long".into()), false)), "{found:?}");
    assert!(found.contains(&("issue".into(), Some("long".into()), true)), "{found:?}");
    assert!(found.contains(&("asking".into(), None, false)), "{found:?}");
    assert_eq!(found.len(), 3, "the thread above them asks nothing itself");
}

#[test]
fn quitting_neither_loses_nor_doubles_an_answer() {
    let mut it = scene();
    it.open();
    it.choose(1);
    quit(&mut it.app, &mut it.tx);
    assert_eq!(it.saved(), 1, "the connection went down first");

    // The next start, with the request still open.
    let next = AnswerAll::load(&it.app);
    assert_eq!(next.answers.len(), 1);
    assert!(next.given().next().is_none(), "it belongs to no pass");
    // And with the answer there after all.
    it.app.insert(next);
    it.app.get_mut::<AnswerAll>().followed = vec![it.thread.clone()];
    it.resolve("approval");
    assert_eq!((it.app.get::<AnswerAll>().answers.len(), it.saved()), (0, 0));
}

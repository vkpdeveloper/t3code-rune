//! The subagents panel with a helper that is stuck, which the free agent's helpers never are.

use rune::{AppSpec, Cx, Env, Key, KeyEvent, Mods, Runtime, el};
use serde_json::{Value, json};
use t3_core::{App, ThreadRef};
use t3_store::fixtures;

const ASKS: &str = "subagent-thread:asking";
const WORKS: &str = "subagent-thread:agent";

fn place(thread: &str) -> ThreadRef {
    ThreadRef { environment: fixtures::ENVIRONMENT.into(), thread: thread.into() }
}

fn panel(app: &App, cx: &mut Cx<App>) -> rune::El {
    let panel = t3_timeline_cards::subagents_panel(app, cx, &place("long"), &[]);
    el().w(380.0).h_full().child(panel)
}

fn settle(rt: &mut Runtime<App>) {
    (0..60).for_each(|_| _ = rt.frame(1.0 / 60.0));
}

fn shows(rt: &Runtime<App>, key: &str) -> bool {
    rt.elements().into_iter().any(|it| it.key.as_deref() == Some(key))
}

fn press(rt: &mut Runtime<App>, key: Key) {
    rt.key(KeyEvent { key, mods: Mods::default() });
    settle(rt);
}

fn patch(rt: &mut Runtime<App>, thread: &'static str, patch: Value) {
    rt.update(move |app, tx| fixtures::patch(app, tx, thread, patch));
    settle(rt);
}

/// The thread `long` with two helpers: `agent` works, and `asking` waits for an approval.
fn open(name: &str) -> Runtime<App> {
    let size = (900.0, 900.0);
    let mut rt = rune::App::new(AppSpec::new("Panel", size, App::default, panel))
        .headless_runtime(size, Env::new(true, 1.0));
    let settings = std::env::temp_dir().join(format!("t3-{name}-{}", std::process::id()));
    rt.update(move |app, _| {
        t3_store::register(app);
        t3_prefs::register_in(app, &settings);
        t3_ui::register(app);
        t3_markdown::register(app);
        t3_attachments::register(app);
        t3_composer_menus::register(app);
        t3_timeline_work::register(app);
        t3_timeline_user::register(app);
        t3_requests::register(app);
        t3_timeline_cards::register(app);
        fixtures::fill(app);
    });
    patch(
        &mut rt,
        "asking",
        json!({
            "lineage": { "parentThreadId": "long", "relationshipToParent": "subagent", "rootThreadId": "long" },
            "pendingRuntimeRequest": { "id": "approval", "kind": "command", "createdAt": "2026-12-31T00:00:00Z" },
        }),
    );
    rt
}

#[test]
fn a_stuck_helper_stands_on_top_with_its_request_until_it_is_answered() {
    let mut rt = open("stuck-helper");
    assert!(shows(&rt, &format!("stuck-{ASKS}")));
    assert!(!shows(&rt, &format!("stuck-{WORKS}")));
    for part in ["brief-approval", "accept", "decline"] {
        assert!(shows(&rt, part), "{part} answers it without opening the helper");
    }
    rt.update(|app, tx| fixtures::resolve(app, tx, &place("asking"), "approval"));
    patch(&mut rt, "asking", json!({ "pendingRuntimeRequest": null }));
    assert!(!shows(&rt, "subagents-stuck"));
}

#[test]
fn a_peek_goes_from_helper_to_helper_and_back_to_the_tree() {
    let mut rt = open("peek");
    assert!(!shows(&rt, "subagents-peek"));
    rt.click(&format!("{ASKS}-trigger"));
    settle(&mut rt);
    assert!(shows(&rt, &format!("peek-scroll-{ASKS}")));
    assert!(shows(&rt, "peek-answer"), "it can be answered here too");

    // `agent` is the newer of the two, or the older: one of the arrows leads to it.
    press(&mut rt, Key::Down);
    if !shows(&rt, &format!("peek-scroll-{WORKS}")) {
        press(&mut rt, Key::Up);
    }
    assert!(shows(&rt, &format!("peek-scroll-{WORKS}")));
    assert!(!shows(&rt, "peek-answer"));
    press(&mut rt, Key::Escape);
    assert!(!shows(&rt, "subagents-peek"));
    assert!(shows(&rt, "subagents-list"));
}

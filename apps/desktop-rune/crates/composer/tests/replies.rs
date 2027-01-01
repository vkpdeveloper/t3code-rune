//! A question or an approval on the message box, and the message that is being written there.

use rune::{Cx, El, Env, Ime, Key, KeyEvent, Mods, Runtime, Tx, col, el};
use t3_core::{App, Route, Slot, ThreadRef};
use t3_requests::Reply;
use t3_store::fixtures;

fn view(app: &App, cx: &mut Cx<App>) -> El {
    let composer = app.slot(&Slot::Composer, cx).unwrap_or_else(el);
    let page = col().w_full().h_full().child(el().grow(1.0)).child(composer);
    app.compose(page, cx)
}

/// The thread waits for an approval and for the answers to two questions.
fn start(name: &str) -> (Runtime<App>, ThreadRef) {
    let mut app = App::default();
    let folder = format!("composer-replies-{name}-{}", std::process::id());
    t3_store::register(&mut app);
    t3_prefs::register_in(&mut app, &std::env::temp_dir().join(folder));
    t3_ui::register(&mut app);
    t3_machines::register(&mut app);
    t3_branch::register(&mut app);
    t3_composer_menus::register(&mut app);
    t3_model_picker::register(&mut app);
    t3_attachments::register(&mut app);
    t3_queue::register(&mut app);
    t3_requests::register(&mut app);
    t3_composer::register(&mut app);
    let thread = fixtures::fill(&mut app).asking;
    app.route = Route::Thread(thread.clone());
    (Runtime::new(app, view, (900.0, 900.0), Env::default()), thread)
}

fn frames(rt: &mut Runtime<App>) {
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
}

fn press(rt: &mut Runtime<App>, key: Key) {
    rt.key(KeyEvent { key, mods: Mods::default() });
    frames(rt);
}

fn write(rt: &mut Runtime<App>, words: &str) {
    rt.ime(Ime::Commit(words.into()));
    frames(rt);
}

fn resolve(rt: &mut Runtime<App>, thread: &ThreadRef, request: &'static str) {
    let thread = thread.clone();
    rt.update(move |app: &mut App, tx: &mut Tx| fixtures::resolve(app, tx, &thread, request));
    frames(rt);
}

fn focused(rt: &mut Runtime<App>) -> Option<String> {
    let found = std::rc::Rc::new(std::cell::RefCell::new(None));
    let to = found.clone();
    rt.update(move |_, tx| *to.borrow_mut() = tx.focused().map(str::to_owned));
    found.take()
}

#[test]
fn a_message_written_before_can_neither_decline_nor_answer() {
    let (mut rt, thread) = start("draft");
    let to = thread.clone();
    rt.update(move |app: &mut App, tx: &mut Tx| t3_composer::set_text(app, tx, &to, "add a test"));
    frames(&mut rt);
    let message = |rt: &Runtime<App>| t3_composer::text(&rt.state, &thread);
    let reply = t3_requests::replying(&rt.state, &thread).expect("the approval is open");
    assert!(matches!(reply, Reply::Decline(_)));
    assert!(t3_requests::is_blank(&rt.state, &thread, &reply), "the message is not in it");
    press(&mut rt, Key::Enter);
    assert_eq!(t3_requests::replying(&rt.state, &thread), Some(reply), "nothing was declined");
    assert_eq!(message(&rt), "add a test");

    // What is typed now is the reason. Escape brings the message back, and keeps the reason.
    write(&mut rt, "use the copy");
    assert_eq!(message(&rt), "add a test");
    press(&mut rt, Key::Escape);
    assert_eq!(t3_requests::replying(&rt.state, &thread), None);
    write(&mut rt, "!");
    assert!(message(&rt).contains('!'), "the cursor went along: {}", message(&rt));
}

#[test]
fn the_cursor_follows_what_the_box_writes() {
    let (mut rt, thread) = start("cursor");
    frames(&mut rt);
    assert_eq!(focused(&mut rt).as_deref(), Some("instead-approval"));
    resolve(&mut rt, &thread, "approval");
    assert_eq!(focused(&mut rt).as_deref(), Some("answer-lifetime"));
    write(&mut rt, "a month");
    press(&mut rt, Key::Enter);
    assert_eq!(focused(&mut rt).as_deref(), Some("answer-places"), "to the next page");
    rt.click_by_role("button", "Previous");
    frames(&mut rt);
    assert_eq!(focused(&mut rt).as_deref(), Some("answer-lifetime"), "and back");
    press(&mut rt, Key::Escape);
    resolve(&mut rt, &thread, "questions");
    let message = format!("composer-input-{}-{}", thread.environment, thread.thread);
    assert_eq!(focused(&mut rt), Some(message));
}

#[test]
fn a_request_does_not_take_the_box_from_someone_who_types() {
    let (mut rt, thread) = start("typing");
    frames(&mut rt);
    press(&mut rt, Key::Escape);
    write(&mut rt, "and then");
    // The approval is gone and the question is what comes now.
    resolve(&mut rt, &thread, "approval");
    assert_eq!(t3_requests::replying(&rt.state, &thread), None);
    write(&mut rt, " this");
    assert_eq!(t3_composer::text(&rt.state, &thread), "and then this");
    // Sent, and the next message may follow at once.
    let to = thread.clone();
    rt.update(move |app: &mut App, tx: &mut Tx| t3_composer::set_text(app, tx, &to, ""));
    frames(&mut rt);
    assert_eq!(t3_requests::replying(&rt.state, &thread), None);
}

#[test]
fn a_number_never_allows_what_touches_production() {
    let (mut rt, thread) = start("risky");
    frames(&mut rt);
    press(&mut rt, Key::Text("1".into()));
    let reply = t3_requests::replying(&rt.state, &thread).expect("still waiting");
    assert!(t3_requests::is_blank(&rt.state, &thread, &reply));
    assert!(rt.elements().iter().any(|it| it.key.as_deref() == Some("nudge")), "it says why");
}

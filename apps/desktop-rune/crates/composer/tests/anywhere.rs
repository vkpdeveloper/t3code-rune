//! Keys and pastes while nothing has focus.

use rune::{ClipboardContent, Cx, El, Env, Ime, Key, KeyEvent, Mods, Runtime, Tx, col, el, row};
use t3_core::{App, Route, Slot, ThreadRef};
use t3_store::fixtures;

fn view(app: &App, cx: &mut Cx<App>) -> El {
    let composer = app.slot(&Slot::Composer, cx).unwrap_or_else(el);
    let button = row().key("button").size(40.0, 20.0).role("button").label("Other").focusable(true);
    let page = col().w_full().h_full().child(el().key("chat").w_full().grow(1.0)).child(button);
    app.compose(page.child(composer), cx).on_paste_content(t3_composer::paste_anywhere)
}

fn start(name: &str, pick: impl Fn(&fixtures::Fixtures) -> ThreadRef) -> (Runtime<App>, ThreadRef) {
    let spec = rune::AppSpec::new("Anywhere", (900.0, 900.0), App::default, view);
    let app = rune::App::new(spec).on_key_capture(|app: &mut App, key: &KeyEvent, tx: &mut Tx| {
        t3_prefs::keys::on_key(app, key, tx) || t3_composer::type_anywhere(app, key, tx)
    });
    let mut rt = app.headless_runtime((900.0, 900.0), Env::default());
    let state = &mut rt.state;
    let folder = format!("composer-anywhere-{name}-{}", std::process::id());
    t3_store::register(state);
    t3_prefs::register_in(state, &std::env::temp_dir().join(folder));
    t3_ui::register(state);
    t3_machines::register(state);
    t3_branch::register(state);
    t3_composer_menus::register(state);
    t3_model_picker::register(state);
    t3_attachments::register(state);
    t3_queue::register(state);
    t3_requests::register(state);
    t3_composer::register(state);
    let thread = pick(&fixtures::fill(state));
    state.route = Route::Thread(thread.clone());
    frames(&mut rt);
    leave(&mut rt);
    (rt, thread)
}

fn frames(rt: &mut Runtime<App>) {
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
}

/// Takes the focus away, as a click in the conversation does.
fn leave(rt: &mut Runtime<App>) {
    rt.update(|_, tx| tx.blur());
    frames(rt);
}

fn press(rt: &mut Runtime<App>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    frames(rt);
}

fn letter(rt: &mut Runtime<App>, letter: &str) {
    press(rt, Key::Text(letter.into()), Mods::default());
}

fn paste(rt: &mut Runtime<App>, words: &str, shift: bool) {
    press(rt, Key::Command('v'), Mods { ctrl: true, shift, ..Mods::default() });
    let requests = rt.take_paste_requests();
    assert_eq!(requests.len(), 1, "shift {shift}");
    rt.complete_paste(requests[0].id, Some(ClipboardContent::new(words)));
    frames(rt);
}

#[test]
fn letters_go_to_the_end_of_the_message_and_bring_the_cursor() {
    let (mut rt, thread) = start("letters", |it| it.long.clone());
    let to = thread.clone();
    rt.update(move |app: &mut App, tx: &mut Tx| t3_composer::set_text(app, tx, &to, "fix"));
    letter(&mut rt, " ");
    rt.ime(Ime::Commit("it".into()));
    frames(&mut rt);
    assert_eq!(t3_composer::text(&rt.state, &thread), "fix it");
}

#[test]
fn keys_that_mean_something_else_are_left_alone() {
    let (mut rt, thread) = start("others", |it| it.long.clone());
    let written = |rt: &Runtime<App>| t3_composer::text(&rt.state, &thread);
    press(&mut rt, Key::Text("x".into()), Mods { ctrl: true, ..Mods::default() });
    press(&mut rt, Key::Text("x".into()), Mods { alt: true, ..Mods::default() });
    press(&mut rt, Key::Down, Mods::default());
    rt.update(|_, tx| tx.focus("button", false));
    letter(&mut rt, "x");
    leave(&mut rt);
    rt.update(|app: &mut App, tx: &mut Tx| t3_ui::open(app, tx, "some-menu"));
    letter(&mut rt, "x");
    rt.update(|app: &mut App, tx: &mut Tx| t3_ui::close(app, tx, "some-menu"));
    rt.state.modal = Some(Route::Settings("general"));
    letter(&mut rt, "x");
    rt.state.modal = None;
    rt.set_system_screen_reader(true);
    letter(&mut rt, "x");
    rt.set_system_screen_reader(false);
    assert_eq!(written(&rt), "");
    letter(&mut rt, "x");
    assert_eq!(written(&rt), "x");
}

#[test]
fn a_paste_lands_in_the_message() {
    let (mut rt, thread) = start("paste", |it| it.long.clone());
    let to = thread.clone();
    rt.update(move |app: &mut App, tx: &mut Tx| t3_composer::set_text(app, tx, &to, "see "));
    let long = "word ".repeat(8 * 1024);
    for (shift, words) in [(false, "this"), (true, &*long)] {
        leave(&mut rt);
        paste(&mut rt, words, shift);
    }
    // Shift keeps even a long paste as text.
    assert_eq!(t3_attachments::count(&rt.state, &thread), 0);
    assert_eq!(t3_composer::text(&rt.state, &thread).trim(), format!("see this{}", long.trim()));
}

#[test]
fn an_open_question_gets_the_words_and_keeps_its_numbers() {
    let (mut rt, thread) = start("question", |it| it.asking.clone());
    let to = thread.clone();
    rt.update(move |app: &mut App, tx: &mut Tx| fixtures::resolve(app, tx, &to, "approval"));
    frames(&mut rt);
    leave(&mut rt);
    // For a moment a number still belongs to what was being typed when the question came.
    std::thread::sleep(std::time::Duration::from_millis(550));
    // A number picks an option while nothing is written. After that it is part of the words.
    letter(&mut rt, "1");
    leave(&mut rt);
    letter(&mut rt, "n");
    leave(&mut rt);
    paste(&mut rt, "ever, ", false);
    leave(&mut rt);
    letter(&mut rt, "2");
    let place = t3_requests::answering(&rt.state, &thread).unwrap();
    let answer = t3_requests::answer_text(&rt.state, &place).map(|edit| edit.text.to_string());
    assert_eq!(answer.as_deref(), Some("never, 2"));
    assert_eq!(t3_composer::text(&rt.state, &thread), "");
    // Nobody got the words, so they come back once the question is gone.
    let to = thread.clone();
    rt.update(move |app: &mut App, tx: &mut Tx| fixtures::resolve(app, tx, &to, "questions"));
    frames(&mut rt);
    assert_eq!(t3_composer::text(&rt.state, &thread), "never, 2");
}

#[test]
fn a_message_box_behind_the_panel_takes_nothing() {
    let (mut rt, thread) = start("covered", |it| it.long.clone());
    t3_composer::covered_when(&mut rt.state, |_, _| true);
    letter(&mut rt, "a");
    assert_eq!(t3_composer::text(&rt.state, &thread), "");
}

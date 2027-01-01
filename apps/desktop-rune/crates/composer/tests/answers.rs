//! Files and mentions in the answer to an agent's question.

use rune::{ClipboardContent, ClipboardImage, Cx, El, Env, Runtime, Tx, col, el};
use serde_json::json;
use t3_composer_menus::{Accepted, Edit, Pill};
use t3_core::{App, Route, Slot, ThreadRef};
use t3_store::{Attachment, fixtures};

/// The smallest picture there is.
const DOT: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0,
    0, 0, 31, 21, 196, 137, 0, 0, 0, 11, 73, 68, 65, 84, 120, 156, 99, 96, 0, 2, 0, 0, 5, 0, 1,
    122, 94, 171, 63, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

fn view(app: &App, cx: &mut Cx<App>) -> El {
    let composer = app.slot(&Slot::Composer, cx).unwrap_or_else(el);
    let page = col().w_full().h_full().child(el().grow(1.0)).child(composer);
    app.compose(page, cx)
}

/// A thread that waits on a question, and the place of its answer.
fn start(name: &str) -> (Runtime<App>, ThreadRef, ThreadRef) {
    let mut app = App::default();
    let folder = format!("composer-answers-{name}-{}", std::process::id());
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
    let mut rt = Runtime::new(app, view, (900.0, 900.0), Env::default());
    resolve(&mut rt, &thread, "approval");
    let place = t3_requests::answering(&rt.state, &thread).expect("the question takes words");
    (rt, thread, place)
}

fn frames(rt: &mut Runtime<App>) {
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
}

fn resolve(rt: &mut Runtime<App>, thread: &ThreadRef, request: &'static str) {
    let thread = thread.clone();
    rt.update(move |app: &mut App, tx: &mut Tx| fixtures::resolve(app, tx, &thread, request));
    frames(rt);
}

/// Gives the answer a file that is on the server already.
fn attach(rt: &mut Runtime<App>, place: &ThreadRef) {
    let place = place.clone();
    let file = json!({
        "type": "file", "id": "f1", "name": "log.txt", "mimeType": "text/plain", "sizeBytes": 4,
    });
    let file: Attachment = serde_json::from_value(file).unwrap();
    rt.update(move |app: &mut App, tx: &mut Tx| {
        t3_attachments::put_back(app, tx, &place, vec![file]);
    });
    frames(rt);
}

fn files(rt: &Runtime<App>, [first, second]: [&ThreadRef; 2]) -> [usize; 2] {
    [first, second].map(|place| t3_attachments::count(&rt.state, place))
}

#[test]
fn a_file_alone_answers_a_question_and_comes_back_when_it_is_closed() {
    let (mut rt, thread, place) = start("alone");
    attach(&mut rt, &place);
    rt.click_by_role("button", "Answer");
    frames(&mut rt);
    let next = t3_requests::answering(&rt.state, &thread).unwrap();
    assert_ne!(next, place, "the file was enough to go on");
    assert_eq!(files(&rt, [&place, &thread]), [1, 0]);
    resolve(&mut rt, &thread, "questions");
    assert_eq!(files(&rt, [&place, &thread]), [0, 1], "nobody got it, so the message has it");
}

#[test]
fn an_option_does_not_take_the_files_with_it() {
    let (mut rt, thread, place) = start("option");
    attach(&mut rt, &place);
    rt.click_by_role("radio", "30 days");
    frames(&mut rt);
    assert_eq!(files(&rt, [&place, &thread]), [0, 1]);
}

#[test]
fn a_thread_is_named_by_its_link() {
    let (mut rt, thread, place) = start("mention");
    let written = |rt: &Runtime<App>| {
        t3_requests::answer_text(&rt.state, &place).map(|edit| edit.text.to_string())
    };
    let (to, at) = (place.clone(), place.clone());
    let record =
        json!({ "kind": "thread", "label": "Old work", "environmentId": "e", "threadId": "t" });
    let edit = Edit {
        range: 4..6,
        replaces: "@o".into(),
        text: "[Old work](t3-context://v1/thread/x) ".into(),
        pill: Some(Pill::Context { record }),
        action: None,
    };
    rt.update(move |app: &mut App, tx: &mut Tx| {
        t3_requests::write_answer(app, tx, &to, 0..0, "see @o");
        app.emit(tx, Accepted { thread: at, edit });
    });
    frames(&mut rt);
    assert_eq!(written(&rt).as_deref(), Some("see [Old work](t3-thread://v2/e/t) "));
    assert_eq!(t3_composer::text(&rt.state, &thread), "");
}

#[test]
fn what_no_field_took_goes_into_the_answer() {
    let (mut rt, thread, place) = start("elsewhere");
    let asked = thread.clone();
    rt.update(move |app: &mut App, tx: &mut Tx| {
        let image = ClipboardImage::from_png(DOT.to_vec()).unwrap();
        let picture = ClipboardContent::default().with_image(image);
        assert!(t3_requests::paste_reply(app, tx, &asked, &picture));
    });
    frames(&mut rt);
    assert_eq!(files(&rt, [&place, &thread]), [1, 0]);

    // A folder is dropped on the page, or pasted into the answer itself.
    for to in [&thread, &place] {
        let link = "[docs](/home/me/docs)".into();
        let added = t3_attachments::FolderAdded { thread: to.clone(), link };
        rt.update(move |app: &mut App, tx: &mut Tx| app.emit(tx, added));
        frames(&mut rt);
    }
    let answer = t3_requests::answer_text(&rt.state, &place).unwrap();
    assert_eq!(&*answer.text, "[docs](/home/me/docs) [docs](/home/me/docs) ");
    assert_eq!(t3_composer::text(&rt.state, &thread), "");
}

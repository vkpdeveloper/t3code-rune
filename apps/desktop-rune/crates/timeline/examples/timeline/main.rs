//! The timeline with made-up threads.
//!
//! `cargo run -p t3-timeline --example timeline -- --realtime --at 2 --snap out.png`
//! `SHOW` picks the thread: `long` (the default), `asking`, `empty`, `home`, `setup`
//! (a new worktree, see `setup.rs`), or `bulk`, which a stand-in server sends with 5000 items and
//! then writes to 60 times a second. `command`, `works`, `you` and `asked` are the long thread after
//! its turn, with work and children that go on (see `after.rs`). `missing`, `signed-out`,
//! `signed-out-cli`, `failed`, `unsupported` and `broken` are what is wrong with its agent.
//! `snoozed`, `settled` and `woke` leave the thread like that, which only the message box says.
//! With `bulk`, `OLDER=1` leaves the history to load page by page, and `GROW=1` adds a message a
//! second instead of writing. `BACK=1` leaves the thread for another after 4 s and returns.
//! `MEASURE=1` opens no window and prints how long frames take.
//! `SHOW=bulk MEASURE=append` times streamed text updates separately from drawing frames.
//! `T3_MODE=light` draws it on the light theme.
//! `loading` and `syncing` leave the message stream pending, without and with cached messages.
//! `sync-error` keeps saved messages visible after the stream fails.
//! `REVEAL=<item id>` jumps to an item, and `STREAM=1` writes to the long thread.

mod after;
mod agent;
mod measure;
mod server;
mod setup;

use std::time::Duration;

use rune::{Cx, El, Tx};
use t3_core::intent::{AddContext, Connected, Navigate, RevealItem};
use t3_core::{App, Environment, Route, Slot, ThreadRef};
use t3_store::fixtures;

fn main() {
    if std::env::var_os("MEASURE").is_some() {
        return measure::run((1000.0, 860.0), setup, view);
    }
    t3_core::demo::run("Timeline", (1000.0, 860.0), setup, view);
}

fn view(app: &App, cx: &mut Cx<App>) -> El {
    let slot = match app.modal.as_ref().unwrap_or(&app.route) {
        Route::Page("welcome") => Slot::Page("welcome"),
        Route::Settings("providers") => Slot::Settings("providers"),
        _ => Slot::Timeline,
    };
    let page = app.slot(&slot, cx).expect("the scene registers the page");
    if app.has_command("sidebar.toggle") && slot != Slot::Page("welcome") {
        rune::col().w_full().h_full().pt(t3_sidebar_chrome::TOP_BAR_HEIGHT).child(page)
    } else {
        page
    }
}

fn register(app: &mut App) {
    t3_store::register(app);
    let state = std::env::temp_dir().join(format!("t3-timeline-{}", std::process::id()));
    t3_prefs::register_in(app, &state);
    t3_ui::register(app);
    t3_markdown::register(app);
    t3_model_picker::register(app);
    t3_timeline_work::register(app);
    t3_timeline_user::register(app);
    t3_timeline_cards::register(app);
    t3_timeline::register(app);
    t3_thread_find::register(app);
    if std::env::var("T3_MODE").is_ok_and(|mode| mode == "light") {
        use t3_settings_appearance::library::{Mode, set_mode};
        t3_settings_appearance::register(app);
        set_mode(app, &mut Tx::default(), Mode::Light);
    }
    // The sidebar does this in the app.
    app.on::<Navigate>(|app, _, Navigate(route)| app.route = route.clone());

    app.on::<AddContext>(|_, _, added| println!("cited: {}", added.label));
}

fn setup(app: &mut App) {
    register(app);
    let shown = fixtures::fill(app);
    let other = shown.asking.clone();
    let show = std::env::var("SHOW").unwrap_or_default();
    let thread = match show.as_str() {
        "home" => return,
        "asking" => shown.asking,
        "loading" => ThreadRef { thread: "issue".into(), ..shown.long },
        "empty" | "setup" => ThreadRef { thread: "empty".into(), ..shown.long },
        _ => shown.long,
    };
    if matches!(&*show, "bulk" | "empty" | "setup") {
        let url = if show == "setup" { setup::start() } else { server::start(&thread.thread) };
        let client = t3_rpc::Client::connect(&url, |_| {}).expect("the server is up");
        let connected = Environment {
            label: "This computer".into(),
            http_base: server::start_history(&thread.thread),
            access_token: String::new(),
            client,
        };
        app.environments.insert(thread.environment.clone(), connected);
    }
    if after::shows(&show) || matches!(show.as_str(), "loading" | "syncing" | "sync-error") {
        after::connect(app, &thread);
    }
    if let Some(problem) = agent::problem(&show) {
        t3_sidebar_chrome::register(app);
        t3_settings_general::register(app);
        t3_settings_providers::register(app);
        t3_onboarding::register(app);
        t3_settings_connections::set_demo_permissions(
            app,
            &thread.environment,
            &["providers:manage", "orchestration:read"],
        );
        let client = t3_rpc::Client::connect(&agent::start(problem), |_| {});
        let connected = Environment {
            label: "This computer".into(),
            http_base: String::new(),
            access_token: String::new(),
            client: client.expect("the server is up"),
        };
        app.environments.insert(thread.environment.clone(), connected);
    }
    let reveal = std::env::var("REVEAL").ok();
    let handle = app.handle.clone().expect("the demo gives the app a handle");
    handle.update(move |app: &mut App, tx: &mut Tx| {
        if app.environments.contains_key(&thread.environment) {
            app.emit(tx, Connected(thread.environment.clone()));
        }
        app.emit(tx, Navigate(Route::Thread(thread.clone())));
        if after::shows(&show) {
            after::leave(app, tx, &thread, &show);
            after::register(app);
        }
        if let Some(item) = reveal {
            app.emit(tx, RevealItem { thread: thread.clone(), item: item.into() });
        }
        if std::env::var("BACK").is_ok() {
            for (wait, thread) in [(4000, other), (5500, thread.clone())] {
                t3_ui::after(app, Duration::from_millis(wait), move |app, tx| {
                    app.emit(tx, Navigate(Route::Thread(thread)));
                });
            }
        }
        if std::env::var("STREAM").is_ok() {
            write(app, thread, 0);
        }
    });
}

fn write(app: &mut App, thread: ThreadRef, at: usize) {
    t3_ui::after(app, Duration::from_millis(50), move |app, tx| {
        let word = server::WORDS[at % server::WORDS.len()];
        fixtures::stream_text(app, tx, &thread, word);
        write(app, thread, at + 1);
    });
}

#[test]
fn sending_follows_the_tail_before_the_server_replies() {
    use rune::{AppSpec, Env};
    use t3_store::{NewMessage, Store, quiet, send_message};

    let size = (900.0, 600.0);
    let scene = rune::App::new(AppSpec::new("Timeline", size, App::default, view));
    let handle = scene.handle();
    let mut rt = scene.headless_runtime(size, Env::default());
    rt.state.handle = Some(handle.clone());
    register(&mut rt.state);
    let thread = fixtures::fill(&mut rt.state).long;
    let viewport = t3_timeline::viewport_key(&thread);
    // Serving a different thread leaves this send pending while the view draws it.
    let client = t3_rpc::Client::connect(&server::start("other"), |_| {}).unwrap();
    let env = Environment {
        label: "Local".into(),
        http_base: String::new(),
        access_token: String::new(),
        client,
    };
    rt.state.environments.insert(thread.environment.clone(), env);
    let open = thread.clone();
    handle.update(move |app, tx| {
        app.emit(tx, Connected(open.environment.clone()));
        app.emit(tx, Navigate(Route::Thread(open)));
    });
    rt.frame(0.016);
    rt.wheel(450.0, 300.0, 1200.0);
    rt.frame(0.016);
    assert_eq!(rt.scroll_pinned(&viewport), Some(false));

    let to = thread.clone();
    handle.update(move |app, tx| {
        send_message(app, tx, &to, NewMessage::text("Follow up"), quiet);
    });
    for _ in 0..90 {
        rt.frame(0.016);
    }
    assert_eq!(rt.state.get::<Store>().sending(&thread).count(), 1);
    assert_eq!(rt.scroll_pinned(&viewport), Some(true));

    rt.wheel(450.0, 300.0, 400.0);
    rt.frame(0.016);
    handle.update(move |app, tx| fixtures::stream_text(app, tx, &thread, "more"));
    rt.frame(0.016);
    assert_eq!(rt.scroll_pinned(&viewport), Some(false));
}

#[test]
fn the_lines_at_the_end_stop_the_work_and_open_who_waits() {
    use rune::{AppSpec, Env};
    use t3_core::intent::{OpenPanel, Panel};

    let size = (900.0, 600.0);
    let scene = rune::App::new(AppSpec::new("Timeline", size, App::default, view));
    let handle = scene.handle();
    let mut rt = scene.headless_runtime(size, Env::default());
    rt.state.handle = Some(handle.clone());
    register(&mut rt.state);
    rt.state.insert(Vec::<ThreadRef>::new());
    rt.state.on::<OpenPanel>(|app, _, open| {
        if let Panel::Subagent(child) = &open.panel {
            app.get_mut::<Vec<ThreadRef>>().push(child.clone());
        }
    });
    let thread = fixtures::fill(&mut rt.state).long;
    let commands = after::connect(&mut rt.state, &thread);
    let open = thread.clone();
    handle.update(move |app, tx| {
        app.emit(tx, Connected(open.environment.clone()));
        after::leave(app, tx, &open, "works");
        app.emit(tx, Navigate(Route::Thread(open)));
    });
    for _ in 0..30 {
        rt.frame(0.016);
    }
    after::register(&mut rt.state);
    rt.click("now-open-child");
    rt.frame(0.016);
    let child = ThreadRef { thread: "agent".into(), ..thread.clone() };
    assert_eq!(rt.state.get::<Vec<ThreadRef>>(), &[child]);

    // A new turn starts after pointer down, before the line can be drawn again.
    let (x, y) = rt.find("now-stop").unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    let new_turn = serde_json::json!({ "activeRunId": "next", "status": "running" });
    rt.update(|app, tx| fixtures::patch(app, tx, "long", new_turn));
    rt.pointer_up(x, y);
    rt.frame(0.016);
    assert!(!t3_composer::is_stopping(&rt.state, &thread));
    assert!(rt.find("now-stop").is_none());

    let queued = serde_json::json!({ "activeRunId": null, "status": "queued" });
    rt.update(|app, tx| fixtures::patch(app, tx, "long", queued));
    rt.frame(0.016);
    assert!(rt.find("now-stop").is_none());

    rt.update(|app, tx| after::leave(app, tx, &thread, "asked"));
    rt.click("now-open-child");
    let side = ThreadRef { thread: "issue".into(), ..thread.clone() };
    assert_eq!(rt.state.get::<Vec<ThreadRef>>().last(), Some(&side));

    // A pull request watch can be the only work left, even without a run.
    let watch = serde_json::json!({
        "latestRunId": null,
        "pendingBackgroundTasks": [{
            "kind": "monitor", "taskId": "pull-request-watch:github.com/acme/atlas#218",
            "description": "Watching pull request #218",
        }],
        "pullRequests": [{
            "host": "github.com", "repository": "acme/atlas", "number": 218,
            "url": "https://github.com/acme/atlas/pull/218", "source": "created",
            "linkedAt": "2026-12-25T01:36:03.127Z", "watch": {},
        }],
    });
    rt.update(|app, tx| fixtures::patch(app, tx, "long", watch));
    rt.click("now-stop");
    let command = commands.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(command["type"], "thread.pull-request.watch");
    assert_eq!(command["number"], 218);
    assert_eq!(command["watching"], false);

    let run = serde_json::json!({ "latestRunId": "long-run" });
    rt.update(|app, tx| fixtures::patch(app, tx, "long", run));
    rt.update(|app, tx| after::leave(app, tx, &thread, "works"));
    rt.click("now-stop");
    rt.frame(0.016);
    assert!(t3_composer::is_stopping(&rt.state, &thread));
    // Dispatch waits for the previous command's reply on the UI thread.
    let command = (0..200)
        .find_map(|_| {
            rt.frame(0.016);
            commands.recv_timeout(Duration::from_millis(10)).ok()
        })
        .expect("Stop sent an interrupt");
    assert_eq!(command["type"], "run.interrupt");
    assert_eq!(command["runId"], "long-run");
    assert_eq!(command["holdQueue"], true);
}

#[test]
fn the_thread_status_action_targets_the_open_thread() {
    use rune::{AppSpec, Env};

    fn message_box(app: &App, cx: &mut Cx<App>) -> El {
        let Route::Thread(thread) = &app.route else { return rune::el() };
        t3_composer_layer::view(app, cx, thread, t3_composer_layer::Hands::default())
            .unwrap_or_else(rune::el)
    }
    for (show, command, button) in [
        ("snoozed", "thread.unsnooze", "layer-thread-status-1"),
        ("settled", "thread.unsettle", "layer-thread-status-0"),
        ("woke", "thread.visit", "layer-close-thread-status"),
    ] {
        let size = (390.0, 640.0);
        let scene = rune::App::new(AppSpec::new("Timeline", size, App::default, message_box));
        let handle = scene.handle();
        let mut rt = scene.headless_runtime(size, Env::default());
        rt.state.handle = Some(handle.clone());
        register(&mut rt.state);
        let thread = fixtures::fill(&mut rt.state).long;
        let commands = after::connect(&mut rt.state, &thread);
        handle.update(move |app, tx| {
            app.emit(tx, Connected(thread.environment.clone()));
            // Connecting marks the old list stale. The mock only handles commands,
            // so supply the fresh snapshot before testing the status actions.
            fixtures::fill(app);
            after::leave(app, tx, &thread, show);
            app.emit(tx, Navigate(Route::Thread(thread)));
        });
        for _ in 0..30 {
            rt.frame(0.016);
        }
        let set_access = |scope: &'static str| {
            handle.update(move |app, tx| {
                t3_settings_connections::set_demo_permissions(app, fixtures::ENVIRONMENT, &[scope]);
                app.emit(
                    tx,
                    t3_settings_connections::PermissionsChanged(fixtures::ENVIRONMENT.into()),
                );
                tx.instant();
            });
        };
        set_access("orchestration:read");
        rt.frame(0.016);
        // Without the permission the button is off, and there is nothing to close.
        if rt.find(button).is_some() {
            rt.click(button);
            rt.frame(0.016);
        }
        assert!(commands.recv_timeout(Duration::from_millis(100)).is_err(), "{show}");
        set_access("orchestration:operate");
        rt.frame(0.016);
        rt.click(button);
        rt.frame(0.016);
        let sent = commands.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(sent["type"], command);
        assert_eq!(sent["threadId"], "long");
        assert!(rt.find(button).is_none(), "{show}");
    }
}

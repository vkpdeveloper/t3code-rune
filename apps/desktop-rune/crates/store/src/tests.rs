use rune::Tx;
use serde_json::{Value, json};
use t3_core::{App, RpcError, ThreadRef};

use crate::shell::{Applied, ProgressKind, Shell, ShellEvent};
use crate::*;

fn shell(events: impl IntoIterator<Item = Value>) -> Shell {
    let mut shell = Shell::default();
    for event in events {
        assert_eq!(apply(&mut shell, event), Applied::Yes);
    }
    shell
}

fn apply(shell: &mut Shell, event: Value) -> Applied {
    shell.apply(ShellEvent::read(event))
}

// Captured from a server, with the folder renamed.
fn project_updated() -> Value {
    json!({"compactShell":true,"kind":"project.updated","sequence":1,"project":{"archivedAt":null,
        "autoPull":false,"createdAt":"2026-12-25T01:36:03.127Z","defaultThreadEnvMode":null,
        "faviconPath":null,"hasCustomTitle":false,"id":"p1","pinnedAt":null,"projectIcon":null,
        "repositoryIdentity":null,"title":"Demo","trackedFolders":[],"workspaceRoot":"/work/demo"}})
}

fn thread_updated() -> Value {
    json!({"compactShell":true,"kind":"thread.updated","location":"active","sequence":2,"thread":{
        "createdAt":"2026-12-25T01:36:03.816Z","id":"t1",
        "modelSelection":{"instanceId":"codex","model":"gpt-5"},"projectId":"p1",
        "pullRequests":[],"title":"First"}})
}

fn empty_snapshot() -> Value {
    json!({"compactShell":true,"kind":"snapshot","snapshot":{"eventLogId":"f4d8f026e9de7a41",
        "schemaVersion":2,"snapshotSequence":0}})
}

fn patched(sequence: u64, patch: Value) -> Value {
    json!({"kind":"thread.patched","location":"active","patch":patch,"sequence":sequence,"threadId":"t1"})
}

fn demo() -> Shell {
    shell([empty_snapshot(), project_updated(), thread_updated()])
}

#[test]
fn compact_rows_are_filled_in() {
    let shell = demo();
    let thread = shell.thread("t1").unwrap();
    assert_eq!(&*thread.provider_instance_id, "codex");
    assert_eq!(thread.updated_at, thread.created_at);
    assert_eq!(&*thread.lineage.root_thread_id, "t1");
    assert_eq!((thread.runtime_mode, thread.status), (RuntimeMode::FullAccess, Status::Idle));
    assert_eq!(shell.project("p1").unwrap().title, "Demo");
}

#[test]
fn background_work_is_stoppable_even_when_the_turn_failed() {
    let mut shell = demo();
    let failure =
        json!({"latestRunId": "a", "status": "failed", "lastErrorCode": "background_work_running"});
    apply(&mut shell, patched(3, failure));
    assert!(shell.thread("t1").unwrap().can_stop());
    let tasks = json!({"pendingBackgroundTasks":[{"kind":"command","taskId":"build"}]});
    apply(&mut shell, patched(4, tasks));
    let thread = shell.thread("t1").unwrap();
    assert!(thread.can_stop());
    assert!(!thread.is_working(), "failed turns cannot be steered");
    apply(&mut shell, patched(5, json!({"pendingBackgroundTasks":[]})));
    assert!(!shell.thread("t1").unwrap().can_stop());
}

#[test]
fn a_rejected_command_offers_stop_until_it_succeeds_or_a_new_run_starts() {
    let mut shell = demo();
    let refused = Err(RpcError::Failed(json!({"code":"background_work_running"})));
    let send = json!({"type":"message.dispatch"});
    let stop = json!({"type":"thread.stop"});
    shell.command_result("t1", &send, &refused);
    shell.command_result("t1", &stop, &Err(RpcError::Interrupted));
    assert!(shell.thread("t1").unwrap().can_stop());
    shell.command_result("t1", &stop, &Ok(json!({})));
    assert!(!shell.thread("t1").unwrap().can_stop());
    shell.command_result("t1", &send, &refused);
    apply(&mut shell, patched(3, json!({"latestRunId":"b","status":"completed"})));
    assert!(!shell.thread("t1").unwrap().can_stop());
}

#[test]
fn a_quiet_check_preserves_only_an_unseen_report() {
    let mut shell = demo();
    let check = json!({
        "status": "completed", "latestRunId": "check", "latestRunQuiet": true,
        "latestRunCompletedAt": Timestamp(300), "lastVisitedAt": Timestamp(100)
    });
    apply(&mut shell, patched(3, check));
    assert!(!shell.thread("t1").unwrap().is_unread(), "old server, no report time");
    apply(&mut shell, patched(4, json!({"lastResultAt": Timestamp(200)})));
    assert!(shell.thread("t1").unwrap().is_unread());
    apply(&mut shell, patched(5, json!({"lastVisitedAt": Timestamp(200)})));
    assert!(!shell.thread("t1").unwrap().is_unread());
    apply(&mut shell, patched(6, json!({"latestRunQuiet": false})));
    assert!(shell.thread("t1").unwrap().is_unread());
}

#[test]
fn patches_change_only_what_they_name() {
    let mut shell = demo();
    let before = shell.thread("t1").unwrap().revision;
    apply(
        &mut shell,
        patched(4, json!({"title":"Renamed","updatedAt":"2026-12-25T01:36:05.913Z"})),
    );
    let thread = shell.thread("t1").unwrap().clone();
    assert_eq!((&*thread.title, &*thread.model_selection.model), ("Renamed", "gpt-5"));
    assert_ne!(thread.revision, before);

    // Sent again after a reconnect, and one that changes nothing.
    apply(&mut shell, patched(3, json!({"title":"Old news"})));
    apply(&mut shell, patched(5, json!({"title":"Renamed"})));
    assert_eq!(shell.thread("t1").unwrap().revision, thread.revision);
    assert_eq!(shell.sequence(), 5);

    let unknown = json!({"kind":"thread.patched","location":"active","patch":{},"sequence":6,"threadId":"t9"});
    assert_eq!(apply(&mut shell, unknown), Applied::Resync);
}

#[test]
fn a_held_list_asks_only_for_what_changed() {
    let mut shell = Shell::default();
    let after = |shell: &mut Shell, build| shell.subscribe_payload(build)["afterSequence"].clone();
    assert!(after(&mut shell, Some("1 5")).is_null());
    for event in [empty_snapshot(), project_updated(), thread_updated()] {
        apply(&mut shell, event);
    }
    shell.set_stale();
    let ask = shell.subscribe_payload(Some("1 5"));
    assert_eq!(
        (&ask["afterSequence"], &ask["eventLogId"]),
        (&json!(2), &json!("f4d8f026e9de7a41"))
    );
    apply(&mut shell, patched(4, json!({"title":"Renamed"})));
    assert!(shell.is_stale(), "more may be on its way");
    apply(&mut shell, json!({"kind":"synchronized","throughSequence":9}));
    assert!(shell.synchronized && !shell.is_stale());
    assert_eq!((shell.sequence(), &*shell.thread("t1").unwrap().title), (9, "Renamed"));

    // Another build may have changed rows without a word, and an unknown one may have too.
    assert!(after(&mut shell, Some("1 6")).is_null());
    assert!(after(&mut shell, None).is_null());
    assert_eq!(after(&mut shell, Some("1 5")), 9);
    shell.forget_origin();
    assert!(after(&mut shell, Some("1 5")).is_null());
}

#[test]
fn replacing_a_live_subscription_waits_for_the_new_marker() {
    let mut shell = Shell::default();
    shell.subscribe_payload(Some("1 5"));
    apply(&mut shell, empty_snapshot());
    apply(&mut shell, json!({"kind":"synchronized"}));
    assert!(shell.is_synchronized());

    // A second connection to the same machine can replace the first without a disconnect.
    shell.subscribe_payload(Some("1 5"));
    apply(&mut shell, thread_updated());
    assert!(shell.is_stale());
    apply(&mut shell, json!({"kind":"synchronized","throughSequence":2}));
    assert!(shell.is_synchronized() && !shell.is_stale());
}

#[test]
fn a_resumed_list_preserves_server_discovered_folders() {
    let mut shell = Shell::default();
    shell.subscribe_payload(Some("1 5"));
    apply(&mut shell, empty_snapshot());
    let mut project = project_updated();
    project["project"]["trackedFolders"] = json!([{
        "path":"/work/demo/lib", "name":"lib", "discovered":true
    }]);
    apply(&mut shell, project);
    let bytes = serde_json::to_vec(&shell.to_saved()).unwrap();
    let saved: crate::shell::SavedShell = serde_json::from_slice(&bytes).unwrap();
    let mut restored = Shell::default();
    let origin = saved.origin();
    restored.restore(saved.into_event(), origin);
    assert_eq!(restored.subscribe_payload(Some("1 5"))["afterSequence"], 1);
    apply(&mut restored, json!({"kind":"synchronized"}));
    let folders = &restored.project("p1").unwrap().tracked_folders;
    assert!(folders[0].discovered);
    let change = ProjectChange { tracked_folders: Some(folders.clone()), ..Default::default() };
    assert!(json!(change)["trackedFolders"][0].get("discovered").is_none());
}

#[test]
fn a_repository_found_late_survives_the_next_update() {
    let mut shell = demo();
    let mut found = project_updated()["project"].clone();
    found["repositoryIdentity"] = json!({"canonicalKey":"github.com/acme/demo"});
    apply(
        &mut shell,
        json!({"compactShell":true,"kind":"snapshot",
        "resolvedRepositoryIdentityRoots":["/work/demo"],
        "snapshot":{"projects":[found],"schemaVersion":2,"snapshotSequence":1}}),
    );
    assert!(shell.thread("t1").is_some(), "a late report is not a new snapshot");

    let mut update = project_updated();
    (update["sequence"], update["project"]["title"]) = (json!(9), json!("Renamed"));
    apply(&mut shell, update);
    let project = shell.project("p1").unwrap();
    assert_eq!(project.title, "Renamed");
    assert_eq!(
        &*project.repository_identity.as_ref().unwrap().canonical_key,
        "github.com/acme/demo"
    );
}

#[test]
fn a_change_shows_until_the_stream_catches_up_or_it_fails() {
    let mut shell = demo();
    let rename = |thread: &mut Thread, _: Timestamp, _: bool| thread.title = "Mine".into();
    shell.show(1, "t1".into(), rename);
    assert_eq!(shell.thread("t1").unwrap().title, "Mine");
    let shown = shell.thread("t1").unwrap().revision;

    shell.settled(1, Some(4));
    assert_eq!(shell.thread("t1").unwrap().revision, shown);
    apply(&mut shell, patched(3, json!({"branch":"main"})));
    assert_eq!(shell.thread("t1").unwrap().title, "Mine", "event 4 is still to come");
    apply(&mut shell, patched(4, json!({"title":"Theirs"})));
    assert_eq!(shell.thread("t1").unwrap().title, "Theirs");

    shell.show(2, "t1".into(), rename);
    shell.settled(2, None);
    assert_eq!(shell.thread("t1").unwrap().title, "Theirs");
}

#[test]
fn unreadable_rows_do_not_take_the_snapshot_along() {
    let shell = shell([json!({"compactShell":true,"kind":"snapshot","snapshot":{
        "snapshotSequence":3,"threads":[{"id":"bad","createdAt":7},thread_updated()["thread"],
        {"id":"new","projectId":"p1","status":"levitating","shape":{"unknown":true}}]}})]);
    assert_eq!(shell.threads().len(), 2);
    assert_eq!(shell.thread("new").unwrap().status, Status::Unknown);
}

fn app() -> App {
    let mut app = App::default();
    register(&mut app);
    app
}

#[test]
fn commands_without_a_connection_fail_and_change_nothing() {
    let (mut app, mut tx) = (app(), Tx::default());
    let shown = fixtures::fill(&mut app);
    app.insert(Vec::<String>::new());
    let title = app.get::<Store>().thread(&shown.long).unwrap().title.clone();
    let failed = |app: &mut App, _: &mut Tx, result: Result<(), RpcError>| {
        app.get_mut::<Vec<String>>().push(result.unwrap_err().to_string());
    };
    rename(&mut app, &mut tx, &shown.long, "Other", failed);
    send_message(&mut app, &mut tx, &shown.long, NewMessage::text("Hello"), |app, _, result| {
        app.get_mut::<Vec<String>>().push(result.unwrap_err().to_string());
    });
    assert_eq!(app.get::<Vec<String>>().len(), 2);
    let store = app.get::<Store>();
    assert_eq!(store.thread(&shown.long).unwrap().title, title);
    assert_eq!(store.sending(&shown.long).count(), 0);
}

#[test]
fn rows_say_what_their_threads_do() {
    let mut app = app();
    fixtures::fill(&mut app);
    let store = app.get::<Store>();
    let status = |thread: &str| {
        let environment = fixtures::ENVIRONMENT.into();
        store.status(&ThreadRef { environment, thread: thread.into() })
    };
    for (thread, expected) in [
        ("long", ThreadStatus::Working),
        ("asking", ThreadStatus::Approval),
        ("question", ThreadStatus::Input),
        ("failed", ThreadStatus::Failed),
        ("limited", ThreadStatus::Limited),
        ("background", ThreadStatus::Waiting),
        ("preparing", ThreadStatus::Preparing),
        ("waiting", ThreadStatus::Waiting),
        ("unread", ThreadStatus::Ready),
        ("new", ThreadStatus::Ready),
    ] {
        assert_eq!(status(thread), expected, "{thread}");
    }
    let shell = store.shell(fixtures::ENVIRONMENT).unwrap();
    let now = Timestamp::now();
    assert!(shell.thread("unread").unwrap().is_unread());
    assert_eq!(
        shell.snooze_blocker(shell.thread("preparing").unwrap(), now),
        Some("Wait for the queued turn to start.")
    );
    assert!(shell.can_snooze(shell.thread("unread").unwrap(), now));
    assert!(shell.is_snoozed(shell.thread("snoozed").unwrap(), now));
    assert!(shell.woke_at(shell.thread("woke").unwrap(), now).is_some());
    let listed = store.threads_of(fixtures::ENVIRONMENT, "atlas");
    assert!(listed.iter().all(|thread| &*thread.id != "agent"), "subagents are not listed");
    assert!(listed.is_sorted_by_key(|thread| std::cmp::Reverse(thread.active_at())));
}

#[test]
fn message_modes_match_the_wire() {
    let sent = |mode| {
        let message = NewMessage { mode, ..NewMessage::text("Hi") };
        let fields = commands::message_fields(&"m".into(), &message);
        (fields["dispatchMode"]["type"].clone(), fields.get("deliveryIntent").cloned())
    };
    assert_eq!(sent(SendMode::Auto), (json!("start_immediately"), Some(json!("auto"))));
    assert_eq!(sent(SendMode::Queue), (json!("queue_after_active"), None));
    assert_eq!(sent(SendMode::Start), (json!("start_immediately"), None));
    let resumed = NewMessage { continues_run: Some("r".into()), ..NewMessage::default() };
    let fields = commands::message_fields(&"m".into(), &resumed);
    assert_eq!(fields["text"], "Continue where you left off.");
    assert!(fields.get("context").is_none(), "absent, as the server refuses null");
}

#[test]
fn opening_a_thread_whose_preload_failed_asks_again() {
    let mut app = App::default();
    register(&mut app);
    let thread = ThreadRef { environment: "local".into(), thread: "t1".into() };
    open_thread(&mut app, &thread);
    let open = app.get_mut::<Store>().details.get_mut(&thread).unwrap();
    open.detail.state = DetailState::Failed("busy".into());
    open_thread(&mut app, &thread);
    let state = &app.get::<Store>().detail(&thread).unwrap().state;
    assert!(!matches!(state, DetailState::Failed(_)));
}

#[test]
fn reconnect_reuses_unchanged_threads_and_honors_explicit_compact_fields() {
    let mut snapshot = empty_snapshot();
    snapshot["snapshot"]["threads"] = json!([{
        "id":"t1","createdAt": Timestamp(1),"settledAt": Timestamp(2),
        "lineage":{"rootThreadId":"root"},"itemCount":9,"visibleItemCount":0,
        "modelSelection":{"instanceId":"one"},"providerInstanceId":"two",
        "status":"failed","lastErrorCode":"background_work_running","pullRequests":[]
    }]);
    let mut shell = shell([snapshot.clone()]);
    let row = shell.thread("t1").unwrap().clone();
    assert_eq!(row.updated_at, Timestamp(2));
    assert_eq!(&*row.provider_instance_id, "two");
    assert_eq!(&*row.lineage.root_thread_id, "root");
    assert_eq!(row.visible_item_count, 0);
    assert!(row.can_stop());
    snapshot["snapshot"]["threads"][0].as_object_mut().unwrap().remove("pullRequests");
    apply(&mut shell, snapshot.clone());
    assert!(Arc::ptr_eq(&row, shell.thread("t1").unwrap()));
    snapshot["snapshot"]["threads"][0]["title"] = json!("New");
    apply(&mut shell, snapshot);
    assert_ne!(row.revision, shell.thread("t1").unwrap().revision);
}

#[test]
fn child_requests_follow_snapshots_patches_overlays_and_removal() {
    let mut snapshot = empty_snapshot();
    snapshot["snapshot"]["threads"] = json!([{
        "id":"t1","lineage":{"parentThreadId":"parent","sideChat":true},
        "pendingRuntimeRequest":{"kind":"command"}
    }]);
    let mut shell = shell([snapshot]);
    assert_eq!(shell.child_request("parent"), Some(ChildRequest::Approval));
    shell.show(1, "t1".into(), |row, _, _| row.pending_runtime_request = None);
    assert_eq!(shell.child_request("parent"), None);
    shell.settled(1, None);
    assert_eq!(shell.child_request("parent"), Some(ChildRequest::Approval));
    apply(&mut shell, patched(1, json!({"pendingRuntimeRequest":null})));
    assert_eq!(shell.child_request("parent"), None);
    let action = json!({"pendingBackgroundTasks":[{"needsUserAction":true}]});
    apply(&mut shell, patched(2, action));
    assert_eq!(shell.child_request("parent"), Some(ChildRequest::UserOnlyInput));
    apply(&mut shell, json!({"kind":"thread.removed","threadId":"t1","sequence":3}));
    assert_eq!(shell.child_request("parent"), None);
}

#[test]
fn closing_large_logs_preserves_viewed_threads_and_the_most_recent_cache_entry() {
    let mut app = app();
    let shown = fixtures::fill(&mut app);
    close_thread(&mut app, &shown.asking);
    let log = |id: &str| ThreadRef { environment: "local".into(), thread: id.into() };
    for thread in [log("first"), log("last")] {
        open_thread(&mut app, &thread);
        let open = app.get_mut::<Store>().details.get_mut(&thread).unwrap();
        let mut snapshot = json!({"kind":"snapshot","snapshotSequence":1,
            "projection":{"thread":{"id":thread.thread},
                "turnItems":[{"id":"log","type":"command_execution"}]}});
        snapshot["projection"]["turnItems"][0]["output"] = Value::String("x".repeat(4 << 20));
        open.detail.apply(detail::DetailEvent::read(snapshot).unwrap());
        close_thread(&mut app, &thread);
    }
    let store = app.get::<Store>();
    assert!(store.detail(&shown.long).is_some());
    assert!(store.is_in_memory(&shown.asking));
    assert!(!store.is_in_memory(&log("first")));
    assert!(store.is_in_memory(&log("last")));
}

// Run each benchmark separately under /usr/bin/time -v to compare peak RSS.
#[test]
#[ignore = "performance measurement"]
fn bench_shell() {
    let mut shell = Shell::default();
    let rows: Vec<_> = (0..10_000)
        .map(|i| {
            let mut row = thread_updated()["thread"].take();
            row["id"] = format!("thread-{i}").into();
            row
        })
        .collect();
    let mut snapshot = empty_snapshot();
    snapshot["snapshot"]["threads"] = Value::Array(rows);
    let start = std::time::Instant::now();
    let event = ShellEvent::read(snapshot).unwrap();
    let read_time = start.elapsed();
    shell.apply([event]);
    let total = start.elapsed();
    eprintln!(
        "thread {} bytes, decoded {:?} UI apply {:?} total {:?}",
        size_of::<Thread>(),
        read_time,
        total - read_time,
        total
    );
    assert_eq!(shell.threads().len(), 10_000);
}

#[test]
#[ignore = "performance measurement"]
fn bench_cache() {
    let mut app = app();
    for i in 0..32 {
        let thread =
            ThreadRef { environment: "local".into(), thread: format!("thread-{i}").into() };
        open_thread(&mut app, &thread);
        let open = app.get_mut::<Store>().details.get_mut(&thread).unwrap();
        let items = (0..128).map(|n| {
            json!({"item":{"id":n.to_string(),"threadId":thread.thread,"type":"command_execution",
                "input":"cargo test","output":"x".repeat(32 * 1024)}})
        }).collect();
        let mut payload = json!({"kind":"snapshot","snapshotSequence":1,
            "projection":{"thread":{"id":thread.thread}}});
        payload["projection"]["visibleTurnItems"] = Value::Array(items);
        open.detail.apply(detail::DetailEvent::read(payload).unwrap());
        close_thread(&mut app, &thread);
    }
    eprintln!("cached {} threads", app.get::<Store>().details.len());
}

#[test]
#[ignore = "performance measurement"]
fn bench_visibility() {
    let mut detail = ThreadDetail::default();
    let items = (0..12_000)
        .map(|n| {
            json!({"item":{"id":n.to_string(),"threadId":"t1","type":"reasoning",
            "runId":(n / 10).to_string(),"text":"hello"}})
        })
        .collect();
    let runs: Vec<_> =
        (0..1_200).map(|n| json!({"id":n.to_string(),"status":"completed"})).collect();
    let mut payload =
        json!({"kind":"snapshot","snapshotSequence":1,"projection":{"thread":{"id":"t1"}}});
    payload["projection"]["visibleTurnItems"] = Value::Array(items);
    payload["projection"]["runs"] = Value::Array(runs);
    detail.apply(detail::DetailEvent::read(payload).unwrap());
    let start = std::time::Instant::now();
    for sequence in 2..12 {
        let event = json!({"kind":"event","sequence":sequence,"event":{"type":"run.updated",
            "threadId":"t1","payload":{"id":"1199","status":"rolled_back"}}});
        detail.apply(detail::DetailEvent::read(event).unwrap());
    }
    eprintln!("refresh={:?}", start.elapsed());
    assert_eq!(detail.rows().len(), 11_990);
}

#[test]
#[ignore = "performance measurement"]
fn bench_child_lookups() {
    let mut snapshot = empty_snapshot();
    let threads = (0..10_000).map(|i| {
        let mut row = json!({"id":format!("thread-{i}")});
        if i % 100 == 0 {
            row["lineage"] = json!({"parentThreadId":format!("parent-{}",i/100)});
        }
        row
    });
    snapshot["snapshot"]["threads"] = Value::Array(threads.collect());
    let mut store = Store::default();
    store.environments.insert("local".into(), shell([snapshot]));
    let parents: Vec<_> = (0..200)
        .map(|i| ThreadRef { environment: "local".into(), thread: format!("parent-{i}").into() })
        .collect();
    let start = std::time::Instant::now();
    let mut total = 0;
    for _ in 0..5 {
        for parent in &parents {
            total += std::hint::black_box(store.children(parent)).len();
        }
    }
    eprintln!("1,000 queries including first lookup in {:?}", start.elapsed());
    assert_eq!(total, 500);
}

#[test]
fn children_follow_live_moves_and_optimistic_archives() {
    let mut snapshot = empty_snapshot();
    snapshot["snapshot"]["threads"] = json!([
        {"id":"t1","createdAt":"2026-12-24T09:00:00.000Z","lineage":{"parentThreadId":"p"}},
        {"id":"t2","createdAt":"2026-12-24T08:00:00.000Z","lineage":{"parentThreadId":"p"}},
        {"id":"t3","createdAt":"2026-12-24T08:00:00.000Z","lineage":{"parentThreadId":"p"}}
    ]);
    let mut shell = shell([snapshot]);
    let ids = |shell: &Shell| {
        shell.children("p").into_iter().map(|row| row.id.to_string()).collect::<Vec<_>>()
    };
    assert_eq!(ids(&shell), ["t2", "t3", "t1"]);
    shell.show(9, "t2".into(), |row, now, _| row.archived_at = Some(now));
    assert_eq!(ids(&shell), ["t3", "t1"]);
    shell.settled(9, None);
    assert_eq!(ids(&shell), ["t2", "t3", "t1"]);
    let mut moved = thread_updated();
    moved["thread"]["lineage"] = json!({"parentThreadId":"q"});
    apply(&mut shell, moved);
    assert_eq!(ids(&shell), ["t2", "t3"]);
    assert_eq!(&*shell.children("q")[0].id, "t1");
    apply(&mut shell, json!({"kind":"thread.removed","threadId":"t1","sequence":3}));
    assert!(shell.children("q").is_empty());
}

#[test]
fn progress_preserves_omitted_fields_and_clears_an_explicit_null() {
    let mut shell = demo();
    let previous = shell.thread("t1").unwrap().clone();
    let update = json!({
        "itemCount": 12, "visibleItemCount": 7, "updatedAt": Timestamp(500),
        "latestVisibleMessage": {"id":"m", "role":"assistant", "text":"Here", "updatedAt":Timestamp(500)}
    });
    let event = ShellEvent::read(patched(3, update.clone())).unwrap();
    assert_eq!(shell.progress_kind(std::slice::from_ref(&event)), Some(ProgressKind::Preview));
    assert_eq!(shell.apply([event]), Applied::Yes);
    assert_eq!(previous.item_count, 0);
    let row = shell.thread("t1").unwrap();
    assert_eq!((row.item_count, row.visible_item_count, row.updated_at), (12, 7, Timestamp(500)));
    assert_eq!(row.title, previous.title);
    let revision = row.revision;
    apply(&mut shell, patched(4, update));
    assert_eq!(shell.thread("t1").unwrap().revision, revision);

    let counts = ShellEvent::read(patched(5, json!({"itemCount":13}))).unwrap();
    assert_eq!(shell.progress_kind(std::slice::from_ref(&counts)), Some(ProgressKind::Counts));
    shell.apply([counts]);
    assert_eq!(shell.thread("t1").unwrap().latest_visible_message.as_ref().unwrap().text, "Here");
    apply(&mut shell, patched(6, json!({"latestVisibleMessage":null})));
    let row = shell.thread("t1").unwrap();
    assert!(row.latest_visible_message.is_none());
    assert_eq!((row.item_count, row.visible_item_count), (13, 7));
    assert_eq!(apply(&mut shell, patched(7, json!({"itemCount":null}))), Applied::Resync);
    assert_eq!(shell.sequence(), 6);
}

#[test]
fn run_changes_and_optimistic_edits_bypass_progress_batching() {
    let mut shell = demo();
    let run = ShellEvent::read(patched(3, json!({"status":"running","itemCount":2}))).unwrap();
    assert_eq!(shell.progress_kind(std::slice::from_ref(&run)), None);
    shell.apply([run]);
    shell.show(1, "t1".into(), |row, _, _| row.title = "Pending".into());
    shell.settled(1, Some(5));
    let count = ShellEvent::read(patched(4, json!({"itemCount":3}))).unwrap();
    assert_eq!(shell.progress_kind(std::slice::from_ref(&count)), None);
    shell.apply([count]);
    assert_eq!(shell.thread("t1").unwrap().title, "Pending");
    assert_eq!(shell.progress_kind(&[ShellEvent::Cursor(5)]), None);
    shell.apply([ShellEvent::Cursor(5)]);
    let row = shell.thread("t1").unwrap();
    assert_eq!((row.status, row.item_count, row.title.as_str()), (Status::Running, 3, "First"));
}

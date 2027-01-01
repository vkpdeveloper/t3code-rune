use super::*;

#[cfg(not(target_os = "macos"))]
fn app() -> App {
    let mut app = App::default();
    register(&mut app);
    app
}

/// Ctrl held as this platform's build reports it.
#[cfg(not(target_os = "macos"))]
fn ctrl(key: Key, shift: bool) -> KeyEvent {
    use rune::Mods;

    KeyEvent { key, mods: Mods { cmd: true, ctrl: true, shift, ..Mods::NONE } }
}

#[cfg(not(target_os = "macos"))]
fn command(app: &App, event: &KeyEvent) -> Option<String> {
    command_for(app, event, &Tx::default()).map(|command| command.to_string())
}

#[test]
#[cfg(not(target_os = "macos"))]
fn numbers_go_to_tabs_even_while_writing() {
    let mut app = app();
    let jump = ctrl(Key::Command('1'), false);
    let writing = Tx { text_focused: true, ..Tx::default() };
    let command = |app: &App| command_for(app, &jump, &writing).map(|it| it.to_string());
    // A window on one thread has no tabs.
    assert_eq!(command(&app), None);
    when(&mut app, "threadTabs", |_, _| true);
    assert_eq!(command(&app).as_deref(), Some("tabs.jump.1"));
    when(&mut app, "modelPickerOpen", |_, _| true);
    assert_eq!(command(&app).as_deref(), Some("modelPicker.jump.1"));
    when(&mut app, "modelPickerOpen", |_, _| false);
    // The shell has uses for Ctrl with a number.
    when(&mut app, "terminalFocus", |_, _| true);
    assert_eq!(command(&app), None);
}

#[test]
fn a_server_cannot_give_the_numbers_to_the_sidebar() {
    let rule = |command: &str| Binding {
        command: command.into(),
        chord: Chord::parse("mod+1").unwrap(),
        when: None,
    };
    let all = with_window_shortcuts(&[rule("thread.jump.1"), rule("thread.settle")]);
    assert!(all.iter().any(|rule| &*rule.command == "thread.settle"));
    assert!(!all.iter().any(|rule| rule.command.starts_with("thread.jump.")));
}

#[test]
#[cfg(not(target_os = "macos"))]
fn conditions_pick_between_rules_on_the_same_keys() {
    let mut app = app();
    let new = ctrl(Key::Command('n'), false);
    assert_eq!(command(&app, &new).as_deref(), Some("chat.new"));
    when(&mut app, "terminalFocus", |_, _| true);
    assert_eq!(command(&app, &ctrl(Key::Command('n'), true)).as_deref(), Some("terminal.new"));
}

/// Control+J stays with the app, or nothing on the keyboard would hide the terminal.
#[test]
#[cfg(not(target_os = "macos"))]
fn a_shell_gets_every_control_key_but_the_one_that_hides_it() {
    let mut app = app();
    for name in ["terminalFocus", "terminalOpen", "threadTabs", "rightPanelOpen", "isDesktop"] {
        when(&mut app, name, |_, _| true);
    }
    for key in ('a'..='z').chain("0123456789[]\\/-=;',.`".chars()).filter(|key| *key != 'j') {
        let found = command(&app, &ctrl(Key::Command(key), false));
        assert_eq!(found, None, "Control+{key}");
    }
    for (key, does) in [('o', "split"), ('d', "splitVertical"), ('n', "new"), ('w', "close")] {
        let found = command(&app, &ctrl(Key::Command(key), true));
        assert_eq!(found, Some(format!("terminal.{does}")), "Control+Shift+{key}");
    }
}

#[test]
fn a_shortcut_someone_chose_stays_even_where_a_shell_wants_the_key() {
    let own = parsed(&[("ctrl+d", "terminal.split", "terminalFocus")]).remove(0);
    assert_eq!(beside_shells(&own), [own]);
    let label = |platform| {
        chord_in(&defaults(), "terminal.close", platform).map(|chord| chord.label_on(platform))
    };
    assert_eq!(label(KeyPlatform::Mac).as_deref(), Some("⌘W"));
    assert_eq!(label(KeyPlatform::Linux).as_deref(), Some("Ctrl+Shift+W"));
}

#[test]
#[cfg(not(target_os = "macos"))]
fn mod_enter_needs_shift_where_it_is_the_send_key() {
    let mut app = app();
    when(&mut app, "composerFocus", |_, _| true);
    when(&mut app, "turnRunning", |_, _| true);
    let (plain, shifted) = (ctrl(Key::Enter, false), ctrl(Key::Enter, true));
    assert_eq!(command(&app, &plain).as_deref(), Some("composer.sendAlternate"));
    when(&mut app, "composerRequiresModifier", |_, _| true);
    assert_eq!(command(&app, &plain), None);
    assert_eq!(command(&app, &shifted).as_deref(), Some("composer.sendAlternate"));
}

#[test]
#[cfg(not(target_os = "macos"))]
fn guards_and_suspension_leave_the_key_alone() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static RUNS: AtomicUsize = AtomicUsize::new(0);
    let mut app = app();
    app.command("commandPalette.toggle", |_, _| {
        RUNS.fetch_add(1, Ordering::Relaxed);
    });
    let palette = ctrl(Key::Command('k'), false);
    assert!(on_key(&mut app, &palette, &mut Tx::default()));
    only_when(&mut app, "commandPalette.toggle", |_, _| false);
    assert!(!on_key(&mut app, &palette, &mut Tx::default()));
    only_when(&mut app, "commandPalette.toggle", |_, _| true);
    suspend(&mut app, |_, _| true);
    assert!(!on_key(&mut app, &palette, &mut Tx::default()));
    assert_eq!(RUNS.load(Ordering::Relaxed), 1);
}

#[test]
fn a_label_is_the_rule_that_can_apply_on_the_platform() {
    let on = |command, platform| {
        chord_in(&defaults(), command, platform).map(|chord| chord.label_on(platform))
    };
    assert_eq!(on("commandPalette.toggle", KeyPlatform::Mac).as_deref(), Some("⌘K"));
    assert_eq!(on("commandPalette.toggle", KeyPlatform::Linux).as_deref(), Some("Ctrl+K"));
    assert_ne!(on("terminal.next", KeyPlatform::Mac), on("terminal.next", KeyPlatform::Linux));
    assert_eq!(on("rightPanel.new", KeyPlatform::Linux).as_deref(), Some("Ctrl+T"));
    assert_eq!(on("chat.citeSelection", KeyPlatform::Linux), None);
}

#[test]
fn a_later_rule_takes_the_keys_from_an_earlier_label() {
    let rule = |keys, command: &str| Binding {
        command: command.into(),
        chord: Chord::parse(keys).unwrap(),
        when: None,
    };
    let rules = [rule("mod+k", "a"), rule("mod+l", "a"), rule("ctrl+l", "b")];
    let find = |platform| chord_in(&rules, "a", platform).and_then(|chord| wire_text(&chord));
    assert_eq!(find(KeyPlatform::Linux).as_deref(), Some("mod+k"));
    assert_eq!(find(KeyPlatform::Mac).as_deref(), Some("mod+l"));
}

#[test]
fn server_rules_read_except_unreadable_ones_and_escape_to_stop() {
    let shortcut = |key: &str| {
        json!({"key": key, "metaKey": false, "ctrlKey": false, "shiftKey": true,
            "altKey": false, "modKey": true})
    };
    let rules = json!([
        {"command": "a", "shortcut": shortcut("arrowup")},
        {"command": "b", "shortcut": shortcut("+")},
        {"command": "c", "shortcut": shortcut("k"), "whenAst": {"type": "from-the-future"}},
        {"command": "d", "shortcut": shortcut(" ")},
        {"command": "thread.stop", "shortcut": shortcut("escape")},
    ]);
    let texts: Vec<_> = bindings_from_wire(Some(&rules))
        .iter()
        .map(|rule| (rule.command.to_string(), wire_text(&rule.chord).unwrap()))
        .collect();
    let expected = [("a", "mod+shift+arrowup"), ("b", "mod+shift++"), ("d", "mod+shift+space")];
    assert_eq!(texts, expected.map(|(command, keys)| (command.to_owned(), keys.to_owned())));
}

#[test]
#[cfg(not(target_os = "macos"))]
fn a_recorded_key_is_the_shortcut_that_matches_it() {
    let tx = Tx::default();
    let event = ctrl(Key::Command('k'), true);
    let chord = recorded(&event, &tx).unwrap();
    assert_eq!(wire_text(&chord).as_deref(), Some("mod+shift+k"));
    assert!(chord.matches_tx(&event, &tx));
}

#[test]
fn assigned_recent_shortcuts_take_precedence_over_window_tabs() {
    let platform = KeyPlatform::current();
    let normal = with_window_shortcuts(&defaults());
    let recent = parsed(&[
        ("ctrl+tab", "thread.recent.next", ""),
        ("ctrl+shift+tab", "thread.recent.previous", ""),
    ]);
    let assigned = with_window_shortcuts(&recent);
    for (rule, tab) in recent.iter().zip(["tabs.next", "tabs.previous"]) {
        assert_eq!(chord_in(&normal, tab, platform), Some(rule.chord));
        assert_eq!(chord_in(&assigned, &rule.command, platform), Some(rule.chord));
        assert_eq!(chord_in(&assigned, tab, platform), None);
    }
}

/// An app with its own settings folder, holding `saved` as the shortcuts kept on this computer.
#[cfg(not(target_os = "macos"))]
fn app_with(name: &str, saved: Option<Value>) -> (App, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("t3-keys-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    if let Some(saved) = saved {
        let state = json!({ own::SAVED: saved }).to_string();
        std::fs::write(dir.join("rune-ui-state.json"), state).unwrap();
    }
    (open(&dir), dir)
}

#[cfg(not(target_os = "macos"))]
fn open(dir: &std::path::Path) -> App {
    let mut app = App::default();
    client::register(&mut app, dir);
    crate::ui_state::register(&mut app, dir);
    register(&mut app);
    when(&mut app, "threadTabs", |_, _| true);
    app
}

#[cfg(not(target_os = "macos"))]
fn rule(keys: &str, command: &str, when: &str) -> Binding {
    let when = (!when.is_empty()).then(|| When::parse(when).unwrap());
    Binding { command: command.into(), chord: Chord::parse(keys).unwrap(), when }
}

#[cfg(not(target_os = "macos"))]
fn of(app: &App, command: &str) -> Vec<Binding> {
    bindings(app).iter().filter(|rule| &*rule.command == command).cloned().collect()
}

#[test]
#[cfg(not(target_os = "macos"))]
fn a_change_kept_here_shows_at_once_survives_a_restart_and_resets() {
    let (mut app, dir) = app_with("change", None);
    let tx = &mut Tx::default();
    assert_eq!(label(&app, "tabs.focusLeft").as_deref(), Some("Ctrl+Alt+←"));
    let old = of(&app, "tabs.focusLeft").pop().unwrap();
    let new = rule("mod+alt+j", "tabs.focusLeft", "threadTabs");
    save(&mut app, tx, &new, Some(&old));
    assert_eq!(label(&app, "tabs.focusLeft").as_deref(), Some("Ctrl+Alt+J"));
    // Its other default stays.
    assert_eq!(of(&app, "tabs.focusLeft").len(), 2);
    crate::ui_state::flush(&app);
    drop(app);

    let mut app = open(&dir);
    assert_eq!(label(&app, "tabs.focusLeft").as_deref(), Some("Ctrl+Alt+J"));
    save(&mut app, tx, &old, Some(&new));
    assert_eq!(label(&app, "tabs.focusLeft").as_deref(), Some("Ctrl+Alt+←"));
    assert_eq!(crate::ui_state::get::<Value>(&app, own::SAVED), None);

    let extra = rule("f9", "agents.answerAll", "");
    save(&mut app, tx, &extra, None);
    assert_eq!(of(&app, "agents.answerAll").len(), 2);
    remove(&mut app, tx, &extra);
    assert_eq!(label(&app, "agents.answerAll").as_deref(), Some("Ctrl+Alt+I"));

    let off = rule("mod+alt+i", "agents.answerAll", "false");
    let on = of(&app, "agents.answerAll").pop();
    save(&mut app, tx, &off, on.as_ref());
    assert_eq!(label(&app, "agents.answerAll"), None);
    drop(app);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[cfg(not(target_os = "macos"))]
fn a_shortcut_kept_here_wins_over_the_servers_where_its_condition_holds() {
    let (mut app, dir) = app_with("clash", None);
    let palette = ctrl(Key::Command('k'), false);
    assert_eq!(command(&app, &palette).as_deref(), Some("commandPalette.toggle"));
    let old = of(&app, "tabs.pin").pop();
    let new = rule("mod+k", "tabs.pin", "rightPanelOpen");
    save(&mut app, &mut Tx::default(), &new, old.as_ref());
    assert_eq!(command(&app, &palette).as_deref(), Some("commandPalette.toggle"));
    when(&mut app, "rightPanelOpen", |_, _| true);
    assert_eq!(command(&app, &palette).as_deref(), Some("tabs.pin"));
    assert!(
        conflicts(&app, &new.chord, "tabs.pin").iter().any(|it| it.command.starts_with("comm"))
    );
    drop(app);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[cfg(not(target_os = "macos"))]
fn a_changed_shortcut_still_leaves_its_keys_to_a_shell() {
    let (mut app, dir) = app_with("shell", None);
    let old = of(&app, "tabs.new").pop().unwrap();
    let new = Binding { chord: Chord::parse("mod+r").unwrap(), ..old.clone() };
    save(&mut app, &mut Tx::default(), &new, Some(&old));
    let search = ctrl(Key::Command('r'), false);
    assert_eq!(command(&app, &search).as_deref(), Some("tabs.new"));
    when(&mut app, "terminalFocus", |_, _| true);
    assert_eq!(command(&app, &search), None);
    drop(app);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[cfg(not(target_os = "macos"))]
fn broken_saved_shortcuts_leave_the_defaults() {
    for (name, saved) in [("text", json!("nonsense")), ("map", json!({"tabs.new": 1}))] {
        let (app, dir) = app_with(name, Some(saved));
        assert_eq!(label(&app, "tabs.new").as_deref(), Some("Ctrl+T"));
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }
    let saved = json!([
        7,
        {"key": "mod+", "command": "tabs.new"},
        {"key": "mod+y", "command": "tabs.close", "when": "&&"},
        {"key": "mod+y", "command": "tabs.pin", "when": 3},
        // The server has this one.
        {"key": "mod+y", "command": "sidebar.toggle"},
        {"key": "mod+y", "command": "tabs.split"},
    ]);
    let (mut app, dir) = app_with("rules", Some(saved));
    for (command, keys) in [
        ("tabs.new", "Ctrl+T"),
        ("tabs.close", "Ctrl+W"),
        ("tabs.pin", "Ctrl+Alt+P"),
        ("sidebar.toggle", "Ctrl+B"),
        ("tabs.split", "Ctrl+Y"),
    ] {
        assert_eq!(label(&app, command).as_deref(), Some(keys), "{command}");
    }
    let old = of(&app, "tabs.new").pop();
    let new = rule("mod+alt+y", "tabs.new", "threadTabs");
    save(&mut app, &mut Tx::default(), &new, old.as_ref());
    assert_eq!(label(&app, "tabs.new").as_deref(), Some("Ctrl+Alt+Y"));
    assert_eq!(label(&app, "tabs.split").as_deref(), Some("Ctrl+Y"));
    drop(app);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[cfg(not(target_os = "macos"))]
fn a_labs_feature_that_is_off_holds_no_keys() {
    let saved = json!([{"key": "mod+k", "command": "agents.overview"}]);
    let (mut app, dir) = app_with("labs", Some(saved));
    let palette = ctrl(Key::Command('k'), false);
    assert_eq!(command(&app, &palette).as_deref(), Some("commandPalette.toggle"));
    assert_eq!(label(&app, "agents.overview"), None);
    assert_eq!(label(&app, "tabs.fillPane"), None);
    client::update(&mut app, &mut Tx::default(), |settings| {
        settings.overview_enabled = true;
        settings.thread_panes_enabled = true;
    });
    assert_eq!(command(&app, &palette).as_deref(), Some("agents.overview"));
    assert_eq!(label(&app, "agents.overview").as_deref(), Some("Ctrl+K"));
    assert_eq!(label(&app, "tabs.fillPane").as_deref(), Some("Ctrl+Alt+F"));
    drop(app);
    std::fs::remove_dir_all(dir).unwrap();
}

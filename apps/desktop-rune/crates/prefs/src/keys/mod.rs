//! Keyboard shortcuts: which command a key runs, and what to print beside that command.
//!
//! ```ignore
//! app.on_key = Some(keys::on_key);
//! keys::when(app, "terminalFocus", |app, tx| tx.focus_within("terminal"));
//! keys::only_when(app, "thread.stop", |app, _| app.get::<Chat>().running());
//! let hint = keys::label(app, "commandPalette.toggle"); // "⌘K" or "Ctrl+K"
//! ```
//!
//! Commands are the ones features add with `App::command`. Bindings come from the primary server
//! (see [`server::primary_environment`]), project scripts from the open thread's server. Those the
//! server does not know are kept on this computer (see [`is_kept_here`]).

mod defaults;
mod own;
mod when;
mod words;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use rune::{Chord, ChordKey, ChordMod, Key, KeyEvent, KeyPlatform, Tx};
use serde_json::{Value, json};
use t3_core::{App, EnvironmentId, Route};

pub use when::{When, WhenError, can_meet};
pub use words::{
    command_label, condition_names, knows_condition, plain_command, web_command_label, when_label,
};

use crate::types::KeyShortcut;
use crate::{SaveFailed, client, server};

/// The server keeps at most this many, dropping the oldest.
pub const MAX_BINDINGS: usize = 256;

/// The panel's focus scope, shared by the dock and the narrow-window overlay.
pub const RIGHT_PANEL: &str = "panel-contents";

/// A diff handles Mod+F locally. Other shortcuts for chat.find still follow the user's rules.
pub const OWN_FIND: &str = "own-find";
pub const FIND: Chord = Chord::new(ChordKey::Char('f')).with(ChordMod::Primary);

/// One rule. Where several match a key, the last one whose condition holds wins.
#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub command: Arc<str>,
    pub chord: Chord,
    pub when: Option<When>,
}

/// The rules changed, so labels may have too.
#[derive(Clone, Copy, Debug)]
pub struct KeybindingsChanged;

/// A shortcut asked for a project's script: `command` was `script.<id>.run`.
#[derive(Clone, Debug, PartialEq)]
pub struct RunScript {
    pub environment: EnvironmentId,
    pub script: String,
}

/// Answers whether something is so right now, such as whether the terminal has focus.
pub type Probe = fn(&App, &Tx) -> bool;

#[derive(Default)]
struct Keys {
    forwarding_focus: bool,
    conditions: HashMap<&'static str, Probe>,
    guards: HashMap<&'static str, Probe>,
    suspended: Vec<Probe>,
    chords: RefCell<HashMap<String, Option<Chord>>>,
    /// Your own rules for the commands of [`is_kept_here`].
    kept: Vec<Binding>,
}

pub(crate) fn register(app: &mut App) {
    let kept = own::load(app);
    app.insert(Keys { kept, ..Keys::default() });
    app.on::<KeybindingsChanged>(|app, _, _| app.get::<Keys>().chords.borrow_mut().clear());
    app.on::<t3_core::intent::Connected>(|app, tx, _| app.emit(tx, KeybindingsChanged));
    app.on::<t3_core::intent::Disconnected>(|app, tx, _| app.emit(tx, KeybindingsChanged));
    app.on::<client::ClientSettingsChanged>(|app, tx, changed| {
        if LABS.iter().any(|(_, is_on)| is_on(&changed.before) != is_on(client::settings(app))) {
            app.emit(tx, KeybindingsChanged);
        }
    });
}

/// Answers a name used in conditions. `isMac`, `isDesktop`, `isWeb` and `editableFocus` are built
/// in. The defaults also use `terminalFocus`, `previewFocus`, `composerFocus`, `composerEmpty`,
/// `turnRunning`, `draftThreadRoute`, `modelPickerOpen`, `rightPanelOpen` and `usagePageOpen`, and
/// custom rules may use `terminalOpen` and `previewOpen`. The composer also answers
/// `composerRequiresModifier`: Enter alone would not send, so Mod+Enter does, and the default
/// Mod+Enter shortcuts take Shift. A name nobody answers is false.
pub fn when(app: &mut App, name: &'static str, probe: Probe) {
    app.get_mut::<Keys>().conditions.insert(name, probe);
}

/// Lets a command take its key only while it has something to do. Otherwise the key goes on to
/// whatever has focus.
pub fn only_when(app: &mut App, command: &'static str, probe: Probe) {
    app.get_mut::<Keys>().guards.insert(command, probe);
}

/// Turns every shortcut off while `probe` holds: a confirmation is open, or a field is recording
/// a new shortcut.
pub fn suspend(app: &mut App, probe: Probe) {
    app.get_mut::<Keys>().suspended.push(probe);
}

/// The palette and remapped shortcuts use Rune's own landmark navigation. The
/// forwarded F6 must not trigger an unrelated action bound to that key.
pub fn cycle_area(app: &mut App, tx: &mut Tx, shift: bool) {
    app.get_mut::<Keys>().forwarding_focus = true;
    tx.send_key(KeyEvent { key: Key::Function(6), mods: rune::Mods { shift, ..rune::Mods::NONE } });
}

/// For `app.on_key`. Runs the command bound to the key, and returns whether there was one.
pub fn on_key(app: &mut App, event: &KeyEvent, tx: &mut Tx) -> bool {
    let f6 = event.key == Key::Function(6);
    if f6 && std::mem::take(&mut app.get_mut::<Keys>().forwarding_focus) {
        return false;
    }
    let Some(command) = command_for(app, event, tx) else {
        return false;
    };
    // Native landmark navigation accepts only F6 and Shift+F6. Send modified
    // shortcuts through cycle_area so Rune receives the plain key.
    let native = if event.mods.shift { "workspace.focusPrevious" } else { "workspace.focusNext" };
    let plain = matches!(event.mods, rune::Mods::NONE | rune::Mods::SHIFT);
    if f6 && plain && &*command == native {
        return false;
    }
    // Held down, this would open the editor again and again.
    if tx.key_repeat() && &*command == "editor.openFavorite" {
        return true;
    }
    run(app, tx, &command)
}

/// Runs a command by id, project scripts included. False when nothing provides it.
pub fn run(app: &mut App, tx: &mut Tx, command: &str) -> bool {
    let Some(script) = script_id(command).map(str::to_owned) else {
        return app.run_command(command, tx);
    };
    let Some(environment) = active_environment(app) else {
        return false;
    };
    app.emit(tx, RunScript { environment, script });
    true
}

/// The command a key would run now.
pub fn command_for(app: &App, event: &KeyEvent, tx: &Tx) -> Option<Arc<str>> {
    let keys = app.try_get::<Keys>()?;
    if FIND.matches_tx(event, tx) && tx.focus_within(OWN_FIND) {
        return None;
    }
    if keys.suspended.iter().any(|probe| probe(app, tx)) {
        return None;
    }
    let platform = tx.key_platform();
    let is = |name: &str| match name {
        "isMac" => platform == KeyPlatform::Mac,
        "isDesktop" => true,
        "editableFocus" => tx.text_focused(),
        name => keys.conditions.get(name).is_some_and(|probe| probe(app, tx)),
    };
    let matches = |binding: &Binding| {
        // A bare letter belongs to a text field that has focus, whatever the rule says.
        let types = matches!(binding.chord.key(), ChordKey::Char(_))
            && binding.chord.mods_on(platform).iter().all(|held| *held == ChordMod::Shift);
        let chord = composer_chord(binding, &is, platform);
        chord.matches_tx_on(event, tx, platform)
            && !(types && tx.text_focused())
            && binding.when.as_ref().is_none_or(|when| when.holds(&is))
    };
    let last = |bindings: &[Binding], scripts: Option<bool>| {
        let wanted = |b: &&Binding| scripts.is_none_or(|s| s == script_id(&b.command).is_some());
        let mut found = bindings.iter().rev().filter(wanted).filter(|b| matches(b));
        found.next().map(|binding| binding.command.clone())
    };
    // An app shortcut hides a script on the same keys.
    let mut command = last(&bindings(app), None).filter(|command| script_id(command).is_none());
    if command.is_none() {
        let scripts = active_environment(app).and_then(|id| server::bindings(app, &id))?;
        command = last(&scripts, Some(true));
    }
    let command = command?;
    // Custom bindings can omit the default editableFocus condition.
    if tx.text_focused()
        && !is("composerFocus")
        && matches!(
            &*command,
            "composer.increaseEffort"
                | "composer.decreaseEffort"
                | "composer.cycleHost"
                | "thread.toggleRead"
        )
    {
        return None;
    }
    // Ctrl+B is a key the shell uses.
    if &*command == "sidebar.toggle" && event.mods.ctrl && is("terminalFocus") {
        return None;
    }
    let wanted = keys.guards.get(&*command).is_none_or(|probe| probe(app, tx));
    wanted.then_some(command)
}

/// Where Mod+Enter is the send key, the shortcuts that have it by default need Shift as well.
fn composer_chord(binding: &Binding, is: &dyn Fn(&str) -> bool, platform: KeyPlatform) -> Chord {
    let moved = ["composer.sendAlternate", "composer.sendBackground", "composer.sendAndNextThread"]
        .contains(&&*binding.command)
        && binding.chord.same_keys(&MOD_ENTER, platform)
        && is("composerRequiresModifier");
    if moved { binding.chord.with(ChordMod::Shift) } else { binding.chord }
}

const MOD_ENTER: Chord = Chord::new(ChordKey::Enter).with(ChordMod::Primary);

fn script_id(command: &str) -> Option<&str> {
    command.strip_prefix("script.")?.strip_suffix(".run")
}

fn active_environment(app: &App) -> Option<EnvironmentId> {
    match &app.route {
        Route::Thread(thread) => Some(thread.environment.clone()),
        _ => server::primary_environment(app),
    }
}

/// Commands of features under Labs. Switched off, they have no shortcut and hold no key.
type IsOn = fn(&client::ClientSettings) -> bool;
const LABS: [(&str, IsOn); 2] = [
    ("agents.overview", |settings| settings.overview_enabled),
    ("tabs.fillPane", |settings| settings.thread_panes_enabled),
];

/// Every rule in effect, lowest priority first.
pub fn bindings(app: &App) -> Arc<[Binding]> {
    let kept = app.try_get::<Keys>().map_or(&[][..], |keys| &keys.kept);
    let kept: Vec<_> =
        kept.iter().filter(|rule| is_kept_here(app, &rule.command)).cloned().collect();
    let mut rules = own::merge(&with_window_shortcuts(&server_bindings(app)), &kept);
    let settings = client::settings(app);
    rules.retain(|rule| {
        LABS.iter().all(|(command, is_on)| *command != &*rule.command || is_on(settings))
    });
    rules.into()
}

static RUNE: LazyLock<Vec<Binding>> = LazyLock::new(|| parsed(defaults::RUNE));
static TABS: LazyLock<Vec<Binding>> = LazyLock::new(|| parsed(defaults::TABS));

fn with_window_shortcuts(server: &[Binding]) -> Arc<[Binding]> {
    // Recent-thread shortcuts have no defaults. An explicit assignment such as
    // Ctrl+Tab must win over the window's built-in tab navigation.
    // Numbers go to tabs. Servers also list them for the rows of the sidebar, which has none here.
    let numbered = |rule: &&Binding| rule.command.starts_with("thread.jump.");
    let recent =
        |rule: &&Binding| matches!(&*rule.command, "thread.recent.next" | "thread.recent.previous");
    RUNE.iter()
        .chain(server.iter().filter(|rule| !recent(rule) && !numbered(rule)))
        .chain(&*TABS)
        .chain(server.iter().filter(recent))
        .cloned()
        .collect()
}

fn server_bindings(app: &App) -> Arc<[Binding]> {
    let primary = server::primary_environment(app);
    let Some((known, id)) = primary.and_then(|id| Some((server::bindings(app, &id)?, id))) else {
        return defaults();
    };
    let needs_own = !knows_own(app, &id);
    let needs_close = !known.iter().any(|rule| &*rule.command == "rightPanel.close");
    if !needs_own && !needs_close {
        return known.iter().flat_map(beside_shells).collect();
    }
    // Some servers omit the panel shortcut. Keep explicit remaps and other server rules first
    // in priority by putting any missing defaults before them.
    let fallback = defaults();
    let fallback = fallback.iter().filter(|rule| {
        (needs_own && OWN.contains(&&*rule.command))
            || (needs_close && &*rule.command == "rightPanel.close")
    });
    fallback.cloned().chain(known.iter().flat_map(beside_shells)).collect()
}

/// The rule, or what stands in for it so that shells get their keys. One that someone chose is not
/// among the defaults, and stays.
fn beside_shells(rule: &Binding) -> Vec<Binding> {
    type Instead = (Binding, Vec<Binding>);
    static INSTEAD: LazyLock<Vec<Instead>> = LazyLock::new(|| {
        let rules = defaults::IN_SHELLS.iter().map(|(default, instead)| {
            let (_, command, _) = *default;
            let instead: Vec<_> =
                instead.iter().map(|(keys, when)| (*keys, command, *when)).collect();
            (parsed(&[*default]).remove(0), parsed(&instead))
        });
        rules.collect()
    });
    let instead = INSTEAD.iter().find(|(default, _)| default == rule);
    instead.map_or_else(|| vec![rule.clone()], |(_, instead)| instead.clone())
}

/// Commands T3 Code's own server does not know. It never lists them and refuses to save them.
const OWN: [&str; 2] = ["composer.attach", "composer.toggleWorktree"];

/// Whether a command's shortcuts are saved on this computer, because the primary server would
/// refuse them.
pub fn is_kept_here(app: &App, command: &str) -> bool {
    RUNE.iter().chain(&*TABS).any(|rule| &*rule.command == command)
        || OWN.contains(&command)
            && server::primary_environment(app).is_none_or(|id| !knows_own(app, &id))
}

fn knows_own(app: &App, environment: &str) -> bool {
    server::has_setting(app, environment, "botsEnabled")
}

pub fn defaults() -> Arc<[Binding]> {
    static DEFAULTS: LazyLock<Arc<[Binding]>> =
        LazyLock::new(|| parsed(defaults::DEFAULTS).iter().flat_map(beside_shells).collect());
    DEFAULTS.clone()
}

/// [`defaults`] with those of the commands only this app has.
pub fn all_defaults() -> Arc<[Binding]> {
    static ALL: LazyLock<Arc<[Binding]>> =
        LazyLock::new(|| RUNE.iter().chain(&*defaults()).chain(&*TABS).cloned().collect());
    ALL.clone()
}

fn parsed(rules: &[(&str, &str, &str)]) -> Vec<Binding> {
    let rules = rules.iter().map(|(keys, command, when)| Binding {
        command: (*command).into(),
        chord: Chord::parse(keys).expect("a default shortcut is valid"),
        when: (!when.is_empty()).then(|| When::parse(when).expect("a default condition is valid")),
    });
    rules.collect()
}

/// The keys that run a command, for the platform this runs on. A command whose rule needs some
/// focus or open panel is given as if that were so.
pub fn chord(app: &App, command: &str) -> Option<Chord> {
    let find = || chord_in(&bindings(app), command, KeyPlatform::current());
    let Some(keys) = app.try_get::<Keys>() else {
        return find();
    };
    if let Some(known) = keys.chords.borrow().get(command) {
        return *known;
    }
    let found = find();
    keys.chords.borrow_mut().insert(command.into(), found);
    found
}

/// [`chord`] as one string: `⇧⌘K`, `Ctrl+Shift+K`.
pub fn label(app: &App, command: &str) -> Option<String> {
    chord(app, command).map(|chord| chord.label_on(KeyPlatform::current()))
}

/// [`chord`] as one string per key, for drawing key caps.
pub fn keycaps(app: &App, command: &str) -> Vec<String> {
    let caps = chord(app, command).map(|chord| chord.keycaps_on(KeyPlatform::current()));
    caps.unwrap_or_default()
}

fn chord_in(bindings: &[Binding], command: &str, platform: KeyPlatform) -> Option<Chord> {
    for rule in bindings.iter().rev().filter(|rule| &*rule.command == command) {
        let mut wanted = Vec::new();
        if let Some(when) = &rule.when {
            when.wants(&mut wanted);
        }
        let is = |name: &str| match name {
            "isMac" => platform == KeyPlatform::Mac,
            "isDesktop" => true,
            "isWeb" => false,
            // Only a window on one thread has no tabs.
            "threadTabs" => true,
            // The thread strip yields the close shortcut while the panel has focus.
            "rightPanelFocus" if command == "rightPanel.close" => true,
            name => wanted.contains(&name),
        };
        // Skips keys a later rule takes first, and rules for another platform.
        let mut taken: Vec<Chord> = Vec::new();
        for binding in bindings.iter().rev() {
            if !binding.when.as_ref().is_none_or(|when| when.holds(&is))
                || taken.iter().any(|chord| chord.same_keys(&binding.chord, platform))
            {
                continue;
            }
            if &*binding.command == command {
                return Some(binding.chord);
            }
            taken.push(binding.chord);
        }
    }
    None
}

/// Rules for other commands on the same keys. They only clash where both conditions can hold.
pub fn conflicts(app: &App, chord: &Chord, command: &str) -> Vec<Binding> {
    let platform = KeyPlatform::current();
    let clash = |b: &&Binding| &*b.command != command && b.chord.same_keys(chord, platform);
    bindings(app).iter().filter(clash).cloned().collect()
}

/// The shortcut a key press stands for, for a field that records one. `None` for a lone modifier.
pub fn recorded(event: &KeyEvent, tx: &Tx) -> Option<Chord> {
    let named = |key| Some(Chord::new(key));
    let bare = match &event.key {
        Key::Text(typed) => {
            let typed = tx.key_base().or_else(|| typed.chars().next())?;
            named(ChordKey::Char(typed))
        }
        Key::Command(typed) => named(ChordKey::Char(tx.key_base().unwrap_or(*typed))),
        Key::Function(number) => named(ChordKey::Function(*number)),
        Key::Enter => named(ChordKey::Enter),
        Key::Tab => named(ChordKey::Tab),
        Key::Escape => named(ChordKey::Escape),
        Key::Backspace => named(ChordKey::Backspace),
        Key::Delete => named(ChordKey::Delete),
        Key::Insert => named(ChordKey::Insert),
        Key::Home => named(ChordKey::Home),
        Key::End => named(ChordKey::End),
        Key::PageUp => named(ChordKey::PageUp),
        Key::PageDown => named(ChordKey::PageDown),
        Key::Left => named(ChordKey::Left),
        Key::Right => named(ChordKey::Right),
        Key::Up => named(ChordKey::Up),
        Key::Down => named(ChordKey::Down),
        _ => None,
    }?;
    let mac = tx.key_platform() == KeyPlatform::Mac;
    let held = [
        (event.mods.cmd, ChordMod::Primary),
        // Off a Mac, Ctrl is the primary modifier and is reported as both.
        (event.mods.ctrl && (mac || !event.mods.cmd), ChordMod::Ctrl),
        (event.mods.alt, ChordMod::Alt),
        (event.mods.shift, ChordMod::Shift),
        (event.mods.logo && !mac, ChordMod::Super),
    ];
    let held = held.into_iter().filter(|(held, _)| *held);
    Some(held.fold(bare, |chord, (_, modifier)| chord.with(modifier)))
}

/// A chord as the server's keybindings file writes it: `mod+shift+arrowup`.
pub fn wire_text(chord: &Chord) -> Option<String> {
    let key = match chord.key() {
        ChordKey::Char(' ') => "space".into(),
        ChordKey::Char(typed) => typed.to_string(),
        ChordKey::Function(number) => format!("f{number}"),
        ChordKey::Left => "arrowleft".into(),
        ChordKey::Right => "arrowright".into(),
        ChordKey::Up => "arrowup".into(),
        ChordKey::Down => "arrowdown".into(),
        ChordKey::Enter => "enter".into(),
        ChordKey::Tab => "tab".into(),
        ChordKey::Escape => "escape".into(),
        ChordKey::Backspace => "backspace".into(),
        ChordKey::Delete => "delete".into(),
        ChordKey::Insert => "insert".into(),
        ChordKey::Home => "home".into(),
        ChordKey::End => "end".into(),
        ChordKey::PageUp => "pageup".into(),
        ChordKey::PageDown => "pagedown".into(),
        _ => return None,
    };
    let names = [
        (ChordMod::Primary, "mod"),
        (ChordMod::Ctrl, "ctrl"),
        (ChordMod::Alt, "alt"),
        (ChordMod::Shift, "shift"),
        (ChordMod::Super, "meta"),
    ];
    let held = names.into_iter().filter(|(held, _)| chord.has(*held));
    Some(held.map(|(_, name)| format!("{name}+")).collect::<String>() + &key)
}

pub(crate) fn bindings_from_wire(rules: Option<&Value>) -> Vec<Binding> {
    let rules = rules.and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    let binding = |rule: &Value| {
        let shortcut: KeyShortcut = serde_json::from_value(rule["shortcut"].clone()).ok()?;
        let when = match rule.get("whenAst") {
            None | Some(Value::Null) => None,
            Some(when) => Some(serde_json::from_value(when.clone()).ok()?),
        };
        let binding =
            Binding { command: rule["command"].as_str()?.into(), chord: shortcut.chord()?, when };
        // Escape closes things. Pressed once too often it must not stop the agent, though the
        // server's own defaults say so.
        let stops = &*binding.command == "thread.stop" && binding.chord.key() == ChordKey::Escape;
        (!stops).then_some(binding)
    };
    rules.iter().filter_map(binding).collect()
}

/// Saves a rule in place of `replace` if given, on the primary server or, where that would refuse
/// it, on this computer. The first rule of your own for a command replaces all of that command's
/// defaults.
pub fn save(app: &mut App, tx: &mut Tx, binding: &Binding, replace: Option<&Binding>) {
    let Some(mut rule) = wire_rule(binding) else {
        app.emit(tx, SaveFailed { message: "That key cannot be used in a shortcut.".into() });
        return;
    };
    if is_kept_here(app, &binding.command) {
        own::save(app, tx, binding, replace);
        return;
    }
    if let Some(replace) = replace.and_then(wire_rule) {
        rule["replace"] = replace;
    }
    send(app, tx, "server.upsertKeybinding", rule);
}

/// Removes a rule of your own where [`save`] put it; a command with none left has its defaults.
pub fn remove(app: &mut App, tx: &mut Tx, binding: &Binding) {
    if is_kept_here(app, &binding.command) {
        own::remove(app, tx, binding);
    } else if let Some(rule) = wire_rule(binding) {
        send(app, tx, "server.removeKeybinding", rule);
    }
}

fn wire_rule(binding: &Binding) -> Option<Value> {
    let mut rule = json!({"key": wire_text(&binding.chord)?, "command": &*binding.command});
    if let Some(when) = &binding.when {
        rule["when"] = when.to_string().into();
    }
    Some(rule)
}

fn send(app: &mut App, tx: &mut Tx, method: &str, rule: Value) {
    let Some(environment) = server::primary_environment(app) else {
        app.emit(tx, SaveFailed { message: "The server is not connected.".into() });
        return;
    };
    let to = environment.clone();
    app.call(&environment, method, rule, move |app, tx, result| match result {
        Ok(saved) => {
            server::set_bindings(app, &to, bindings_from_wire(saved.get("keybindings")).into());
            app.emit(tx, KeybindingsChanged);
        }
        Err(why) => {
            app.emit(tx, SaveFailed { message: format!("Could not save the shortcut: {why}") });
        }
    });
}

#[cfg(test)]
mod tests;

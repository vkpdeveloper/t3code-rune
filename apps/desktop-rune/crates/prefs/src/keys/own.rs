//! Shortcuts kept on this computer, for commands the server does not know and refuses to save. They
//! follow the server's rules: the first of your own for a command takes the place of its defaults,
//! and the defaults it did not change come along.

use rune::{Chord, Tx};
use serde_json::Value;
use t3_core::App;

use super::{Binding, KeybindingsChanged, Keys, When, all_defaults, wire_rule};
use crate::ui_state;

/// A list of rules as the server's keybindings file writes them, the last saved at the end.
pub(super) const SAVED: &str = "keys.own";

fn stored(app: &App) -> Vec<Value> {
    ui_state::get(app, SAVED).unwrap_or_default()
}

/// The rules that can be read. A command with none left has its defaults.
pub(super) fn load(app: &App) -> Vec<Binding> {
    stored(app).iter().filter_map(read).collect()
}

fn read(rule: &Value) -> Option<Binding> {
    let when = match rule.get("when") {
        None | Some(Value::Null) => None,
        Some(when) => Some(When::parse(when.as_str()?).ok()?),
    };
    let chord = Chord::parse(rule["key"].as_str()?).ok()?;
    Some(Binding { command: rule["command"].as_str()?.into(), chord, when })
}

/// Puts the rules kept here in place of the defaults of their commands. A default that was kept as
/// it is stays where it was, so it takes no keys it did not have before.
pub(super) fn merge(rules: &[Binding], kept: &[Binding]) -> Vec<Binding> {
    let defaults = all_defaults();
    let stands = |rule: &&Binding| {
        kept.contains(rule) || !kept.iter().any(|own| own.command == rule.command)
    };
    let changed = kept.iter().filter(|rule| !defaults.contains(rule));
    rules.iter().filter(stands).chain(changed).cloned().collect()
}

pub(super) fn save(app: &mut App, tx: &mut Tx, binding: &Binding, replace: Option<&Binding>) {
    let of_command = |rules: &[Binding]| -> Vec<_> {
        rules.iter().filter(|rule| rule.command == binding.command).cloned().collect()
    };
    let mut rules = of_command(&app.get::<Keys>().kept);
    if rules.is_empty() {
        rules = of_command(&all_defaults());
    }
    rules.retain(|rule| rule != binding && Some(rule) != replace);
    rules.push(binding.clone());
    write(app, tx, &binding.command, &rules);
}

pub(super) fn remove(app: &mut App, tx: &mut Tx, binding: &Binding) {
    let kept = &app.get::<Keys>().kept;
    let rules = kept.iter().filter(|rule| rule.command == binding.command && *rule != binding);
    let rules: Vec<_> = rules.cloned().collect();
    write(app, tx, &binding.command, &rules);
}

fn write(app: &mut App, tx: &mut Tx, command: &str, rules: &[Binding]) {
    let defaults = all_defaults();
    let defaults = || defaults.iter().filter(|rule| &*rule.command == command);
    // Back at its defaults, a command follows them again when they change.
    let is_default =
        rules.len() == defaults().count() && defaults().all(|rule| rules.contains(rule));
    // What cannot be read stays for the version that wrote it.
    let mut all = stored(app);
    all.retain(|rule| rule["command"] != *command);
    if !is_default {
        all.extend(rules.iter().filter_map(wire_rule));
    }
    if all.is_empty() {
        ui_state::remove(app, SAVED);
    } else {
        ui_state::set(app, SAVED, &all);
    }
    app.get_mut::<Keys>().kept = load(app);
    app.emit(tx, KeybindingsChanged);
}

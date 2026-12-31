//! The sources and actions behind the layers button on each server setting.

use crate::scope::{self, Target};
use rune::{El, Tx, col, row, text};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::rc::Rc;
use t3_core::{App, EnvironmentId};
use t3_prefs::{
    server::{self, PROJECT_SETTINGS, ServerSettings, ThreadEnvMode, WorktreeSubmodules},
    t, t_in,
};
use t3_store::{Id, Store};
use t3_ui::{Button, ButtonSize, Dialog, Icon, font};

#[derive(Default)]
struct File {
    mode: Option<ThreadEnvMode>,
    submodules: Option<WorktreeSubmodules>,
}

impl File {
    fn read(contents: &str) -> Self {
        let Some(value) = server::project_file(contents) else { return Self::default() };
        let mode = serde_json::from_value(value["defaultThreadEnvMode"].clone()).ok();
        let submodules = serde_json::from_value(value["worktreeSubmodules"].clone()).ok();
        Self { mode, submodules }
    }

    fn apply(&self, settings: &mut ServerSettings) {
        settings.default_thread_env_mode = settings.default_thread_env_mode.or(self.mode);
        settings.worktree_submodules = settings.worktree_submodules.or(self.submodules);
    }
}

#[derive(Default)]
pub(crate) struct Files {
    generation: u64,
    values: HashMap<(EnvironmentId, Id), File>,
}

// The same project can have a different checkout and file on every machine. Ignore
// replies for a selection the user has already left.
fn load(app: &mut App, targets: &[Target]) {
    let files = app.get_mut::<Files>();
    files.generation += 1;
    files.values.clear();
    let generation = files.generation;
    for target in targets {
        let Some(id) = &target.project else { continue };
        let Some(project) = app.get::<Store>().project(&target.environment, id) else { continue };
        let key = (target.environment.clone(), id.clone());
        let payload =
            json!({"cwd":project.workspace_root,"relativePath":"t3.json","allowMissing":true});
        app.call(&target.environment, "projects.readFile", payload, move |app, tx, result| {
            let files = app.get_mut::<Files>();
            if files.generation != generation {
                return;
            }
            // A missing optional file is a successful empty read. A failed read is
            // unknown, and must not let Apply to all copy a guessed default.
            if let Ok(reply) = result
                && reply["truncated"] != true
                && let Some(contents) = reply["contents"].as_str()
            {
                files.values.insert(key, File::read(contents));
            }
            tx.animated();
        });
    }
}

pub fn project_settings(app: &App, env: &EnvironmentId, project: &Id) -> ServerSettings {
    let mut settings = server::project_settings(app, env, project);
    if let Some(file) =
        app.try_get::<Files>().and_then(|files| files.values.get(&(env.clone(), project.clone())))
    {
        file.apply(&mut settings);
    }
    // Copy the effective value, even when the source checkout uses the built-in default.
    settings.default_thread_env_mode.get_or_insert(ThreadEnvMode::Local);
    settings.worktree_submodules.get_or_insert(WorktreeSubmodules::Recursive);
    settings
}

fn value(settings: &ServerSettings, wire: &str) -> Value {
    let mut value = serde_json::to_value(settings).unwrap_or_default();
    for key in wire.split('.') {
        value = value.get_mut(key).map(Value::take).unwrap_or_default();
    }
    value
}

fn display(app: &App, wire: &str, value: &Value) -> String {
    match value {
        Value::Null => t(
            app,
            match wire {
                "pullRequestMergeMethod" => "Last selected",
                "sidebarAutoSettleAfterDays" => "Never",
                "defaultModelSelection" => "Automatic",
                "sourceControlWriterModelSelection" => "Text generation model",
                "reviewGuideModelSelection" => "Source control writer model",
                _ => "Not set",
            },
            &[],
        ),
        Value::Bool(on) => t_in(app, "setting value", if *on { "On" } else { "Off" }, &[]),
        Value::Number(number) => number.to_string(),
        Value::String(word) => match (wire, word.as_str()) {
            ("defaultThreadEnvMode", "local") => t(app, "Current checkout", &[]),
            ("defaultThreadEnvMode", "worktree") => t(app, "New worktree", &[]),
            ("worktreeSubmodules", "recursive") => t(app, "Recursive", &[]),
            ("worktreeSubmodules", "top-level") => t(app, "Top level only", &[]),
            ("worktreeSubmodules", "none") => t(app, "Skip", &[]),
            ("defaultRuntimeMode", "approval-required") => t(app, "Supervised", &[]),
            ("defaultRuntimeMode", "auto-accept-edits") => t(app, "Auto-accept edits", &[]),
            ("defaultRuntimeMode", "full-access") => t(app, "Full access", &[]),
            ("defaultRuntimeMode", "auto") => t(app, "Auto", &[]),
            (_, "") => t(app, "Empty", &[]),
            _ => word.clone(),
        },
        Value::Array(values) => t(
            app,
            if values.len() == 1 { "{count} item" } else { "{count} items" },
            &[("count", values.len().to_string().into())],
        ),
        Value::Object(_) => ["model", "profile", "mode"]
            .iter()
            .find_map(|key| value[*key].as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| t(app, "Custom", &[])),
    }
}

fn layer(app: &App, label: &str, words: String, active: bool) -> El {
    let ink = if active { app.colors.text_strong } else { app.colors.text_muted };
    let label = text(label.to_owned()).font(font::BODY).color(ink).wrap().grow(1.0).min_w(0.0);
    let value = text(words).font(font::BODY_MEDIUM).color(ink).wrap_anywhere().shrink().min_w(0.0);
    row()
        .w_full()
        .gap(10.0)
        .items_center()
        .child(label)
        .child(value)
        .children(active.then(|| t3_ui::icon(Icon::Check, 14.0).color(app.colors.success)))
}

fn layers(app: &App, target: &Target, wire: &str) -> El {
    let env = &target.environment;
    let settings = server::settings(app, env);
    let machine = value(settings, wire);
    let mut default = value(&ServerSettings::default(), wire);
    let changed = machine != default;
    let file = match wire {
        "defaultThreadEnvMode" => Some("local"),
        "worktreeSubmodules" => Some("recursive"),
        _ => None,
    };
    if let Some(word) = file {
        default = word.into();
    }
    let mut body = col().w_full().gap(8.0);
    let mut overridden = false;
    let mut skip_environment = false;
    let mut from_file = None;
    let mut file_unknown = false;
    let inherit = || t(app, "Inherits", &[]);
    if let Some(id) = &target.project
        && PROJECT_SETTINGS.contains(&wire)
    {
        let project = app.get::<Store>().project(env, id);
        let label = project.map(|p| p.title.clone()).unwrap_or_else(|| t(app, "Project", &[]));
        let raw =
            settings.project_settings_overrides.get(&**id).and_then(|values| values.get(wire));
        // A file-backed override set to null explicitly asks for the repository default.
        skip_environment = file.is_some() && raw.is_some_and(Value::is_null);
        let raw = raw.filter(|_| !skip_environment);
        overridden = raw.is_some();
        let words = raw.map_or_else(inherit, |v| display(app, wire, v));
        body = body.child(layer(app, &label, words, overridden));
        if file.is_some() {
            let mut defaults = ServerSettings::default();
            if let Some(file) = app
                .try_get::<Files>()
                .and_then(|files| files.values.get(&(env.clone(), id.clone())))
            {
                file.apply(&mut defaults);
            } else {
                file_unknown = true;
            }
            let resolved = value(&defaults, wire);
            from_file = (!resolved.is_null()).then_some(resolved);
        }
    }
    let words = if changed { display(app, wire, &machine) } else { inherit() };
    let changed = changed && !skip_environment;
    body =
        body.child(layer(app, &scope::environment_label(app, env), words, changed && !overridden));
    let has_file = from_file.is_some();
    if file.is_some() && target.project.is_some() {
        let words = if file_unknown {
            t(app, "Unavailable", &[])
        } else {
            from_file.as_ref().map_or_else(inherit, |v| display(app, wire, v))
        };
        body = body.child(layer(app, "t3.json", words, has_file && !changed && !overridden));
    }
    body.child(layer(
        app,
        &t(app, "Default", &[]),
        display(app, wire, &default),
        !changed && !overridden && !has_file && !file_unknown,
    ))
}

fn reset_projects(settings: &mut ServerSettings, ids: &[String], wire: &str) {
    let overrides = &mut settings.project_settings_overrides;
    for id in ids {
        if let Some(values) = overrides.get_mut(id) {
            values.remove(wire);
            if values.is_empty() {
                overrides.remove(id);
            }
        }
    }
}

fn project_overrides(
    app: &App,
    mut chain: El,
    env: &EnvironmentId,
    wire: &'static str,
    locked: Option<&str>,
) -> El {
    let overrides = &server::settings(app, env).project_settings_overrides;
    let mut entries: Vec<_> = overrides
        .iter()
        .filter_map(|(id, values)| {
            let value = values.get(wire)?;
            let project = app.get::<Store>().project(env, id)?;
            Some((id, project, value))
        })
        .collect();
    entries.sort_by(|a, b| a.1.title.cmp(&b.1.title));
    if !entries.is_empty() {
        let label = text(t(app, "Project overrides", &[]))
            .font(font::SMALL_MEDIUM)
            .color(app.colors.text_muted)
            .grow(1.0);
        let mut header = row().w_full().items_center().gap(8.0).pt(8.0).child(label);
        if entries.len() > 1 && locked.is_none() {
            let env = env.clone();
            let ids: Vec<_> = entries.iter().map(|(id, _, _)| (*id).clone()).collect();
            let reset = Button::new(t(app, "Reset all", &[]))
                .key(format!("reset-all-{env}"))
                .size(ButtonSize::Xs)
                .on_press(move |app, tx| {
                    server::update(app, tx, &env, |settings| {
                        reset_projects(settings, &ids, wire);
                    })
                })
                .build(app);
            header = header.child(reset);
        }
        chain = chain.child(header);
    }
    for (id, project, raw) in entries {
        let words = display(app, wire, raw);
        let line = layer(app, &project.title, words, false).grow(1.0).min_w(0.0);
        let (env, id) = (env.clone(), id.clone());
        let reset = Button::new(t(app, "Reset", &[]))
            .key(format!("reset-{env}-{id}"))
            .size(ButtonSize::Xs)
            .disabled_because(locked.map(str::to_owned))
            .on_press(move |app, tx| server::clear_project_override(app, tx, &env, &id, wire))
            .build(app);
        chain = chain.child(row().w_full().gap(8.0).items_center().child(line).child(reset));
    }

    chain
}

fn ready(app: &App, targets: &[Target], wire: &str) -> bool {
    targets.iter().all(|target| {
        let env = &target.environment;
        if !scope::is_ready(app, env)
            || !server::is_fresh(app, env)
            || crate::rows::managed(app, env, wire).is_some()
        {
            return false;
        }
        let Some(id) = &target.project else { return true };
        if !matches!(wire, "defaultThreadEnvMode" | "worktreeSubmodules") {
            return true;
        }
        let resolved = server::project_settings(app, env, id);
        let explicit = if wire == "defaultThreadEnvMode" {
            resolved.default_thread_env_mode.is_some()
        } else {
            resolved.worktree_submodules.is_some()
        };
        explicit || app.get::<Files>().values.contains_key(&(env.clone(), id.clone()))
    })
}

pub struct Setting<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub wire: &'static str,
    pub targets: &'a Rc<[Target]>,
    pub locked: Option<&'a str>,
    pub mixed: bool,
    pub overrides: bool,
}

pub fn source<T: 'static>(
    app: &App,
    setting: Setting<'_>,
    get: fn(&ServerSettings) -> T,
    set: fn(&mut ServerSettings, T),
) -> El {
    let Setting { id, title, wire, targets, locked, mixed, overrides } = setting;
    let key = format!("setting-source-{id}");
    Dialog::new(&key, title).width(468.0).build(app, |mut dialog| {
        let locked = locked.map(str::to_owned).or_else(|| {
            (!ready(app, targets, wire))
                .then(|| t(app, "Wait for all environments to be ready.", &[]))
        });
        for (i, target) in targets.iter().enumerate() {
            let mut chain = layers(app, target, wire).key(format!("layers-{i}"));
            if locked.is_none() && mixed && targets.len() > 1 {
                let all = targets.clone();
                let from = target.clone();
                let apply = Button::new(t(app, "Apply to all", &[]))
                    .key(format!("apply-{i}"))
                    .size(ButtonSize::Xs)
                    .on_press(move |app, tx| {
                        if !ready(app, &all, wire) {
                            return;
                        }
                        let source = match &from.project {
                            Some(id) => project_settings(app, &from.environment, id),
                            None => server::settings(app, &from.environment).clone(),
                        };
                        for target in &*all {
                            if target == &from {
                                continue;
                            }
                            let change = |s: &mut ServerSettings| set(s, get(&source));
                            match &target.project {
                                Some(id) => {
                                    server::update_project(app, tx, &target.environment, id, change)
                                }
                                None => server::update(app, tx, &target.environment, change),
                            }
                        }
                        tx.animated();
                    })
                    .build(app);
                chain = chain.child(apply);
            }
            if target.project.is_none() && PROJECT_SETTINGS.contains(&wire) {
                chain = project_overrides(app, chain, &target.environment, wire, locked.as_deref());
            }
            dialog = dialog.child(chain);
        }
        dialog
    });
    let (hint, ink) = if mixed {
        ("Mixed across selected environments", app.colors.attention)
    } else if overrides {
        ("Overridden for this project", app.colors.accent)
    } else {
        ("Show where this value comes from", app.colors.text_muted)
    };
    let action = t(app, "Show where this value comes from", &[]);
    let button = Button::icon(Icon::Layers, format!("{title}. {action}"))
        .lead_el(t3_ui::icon(Icon::Layers, 13.0).color(ink))
        .key(format!("source-{id}"))
        .tooltip(t(app, hint, &[]))
        .ghost()
        .size(ButtonSize::Micro)
        .on_press(move |app, tx| t3_ui::open(app, tx, &key))
        .build(app);
    if matches!(wire, "defaultThreadEnvMode" | "worktreeSubmodules")
        && targets.iter().any(|t| t.project.is_some())
    {
        let targets = targets.clone();
        return row()
            .key(format!("{id}-{targets:?}"))
            .child(button)
            .on_mount(move |app: &mut App, _: &mut Tx| load(app, &targets));
    }
    button
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resetting_one_value_preserves_other_overrides_and_unlisted_projects() {
        let overrides = serde_json::from_value(json!({
            "one":{"defaultRuntimeMode":"auto","defaultThreadEnvMode":"local"},
            "two":{"defaultRuntimeMode":"auto"},
            "hidden":{"defaultRuntimeMode":"full-access"}
        }))
        .unwrap();
        let mut settings =
            ServerSettings { project_settings_overrides: overrides, ..Default::default() };
        reset_projects(&mut settings, &["one".into(), "two".into()], "defaultRuntimeMode");
        assert_eq!(
            json!(settings.project_settings_overrides),
            json!({
                "one":{"defaultThreadEnvMode":"local"},
                "hidden":{"defaultRuntimeMode":"full-access"}
            })
        );
    }

    #[test]
    fn file_defaults_fill_only_inherited_fields() {
        let file = File::read(
            r#"{
            // Defaults for this checkout
            "defaultThreadEnvMode":"worktree",
            "url":"https://example.test",
            "worktreeSubmodules":"none", /* keep the trailing comma */
        }"#,
        );
        let mut settings = ServerSettings::default();
        file.apply(&mut settings);
        assert_eq!(settings.default_thread_env_mode, Some(ThreadEnvMode::Worktree));
        assert_eq!(settings.worktree_submodules, Some(WorktreeSubmodules::None));
        settings.default_thread_env_mode = Some(ThreadEnvMode::Local);
        settings.worktree_submodules = Some(WorktreeSubmodules::Recursive);
        file.apply(&mut settings);
        assert_eq!(settings.default_thread_env_mode, Some(ThreadEnvMode::Local));
        assert_eq!(settings.worktree_submodules, Some(WorktreeSubmodules::Recursive));
        assert!(File::read("invalid").mode.is_none());
    }
}

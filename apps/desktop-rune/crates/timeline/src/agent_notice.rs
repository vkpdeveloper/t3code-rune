//! The row on the message box when its agent is not set up, signed out, broken or a version that is
//! not supported.

use std::collections::HashSet;

use rune::{Tx, text};
use serde_json::json;
use t3_composer_layer::{Action, Item, Order};
use t3_core::{App, EnvironmentId, ThreadRef};
use t3_prefs::server::{self, AuthStatus, ProviderStatus, ServerProvider};
use t3_prefs::t;
use t3_settings_connections::permission;
use t3_ui::{Icon, Toast, Tone, font, toast};

const KEY: &str = "agent";

/// Both by environment and agent. What was closed stays closed until the app quits, or until the
/// agent has another problem.
#[derive(Default)]
pub(crate) struct Notices {
    closed: HashSet<(EnvironmentId, String)>,
    refreshing: HashSet<(EnvironmentId, String)>,
}

/// What the server can do about it from here.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Setup {
    Install,
    SignIn,
}

fn advisory<'a>(agent: &'a ServerProvider, field: &str) -> Option<&'a str> {
    agent.rest.get("compatibilityAdvisory")?.get(field)?.as_str()
}

fn is_signed_out(agent: &ServerProvider) -> bool {
    agent.auth.status == AuthStatus::Unauthenticated
}

/// `broken` or `unsupported`, when that is what stands in the way.
fn bad_version(agent: &ServerProvider) -> Option<&str> {
    if agent.status == ProviderStatus::Error && is_signed_out(agent) {
        return None;
    }
    advisory(agent, "status").filter(|status| {
        *status == "broken" || *status == "unsupported" && agent.status == ProviderStatus::Ready
    })
}

/// Names the problem, so that closing the notice hides this one only. None when there is none.
fn problem(agent: &ServerProvider) -> Option<String> {
    if agent.status == ProviderStatus::Disabled {
        return None;
    }
    if let Some(status) = bad_version(agent) {
        let version = agent.version.as_deref().unwrap_or_default();
        let said = advisory(agent, "message").unwrap_or_default();
        return Some([&agent.instance_id, status, version, said].join("\0"));
    }
    // Antigravity checks its sign-in only when a session starts.
    let unchecked = agent.driver == "antigravity"
        && agent.installed
        && agent.status == ProviderStatus::Warning
        && agent.auth.status == AuthStatus::Unknown;
    if agent.status == ProviderStatus::Ready || unchecked {
        return None;
    }
    let said = agent.message.as_deref().unwrap_or_default();
    Some([&agent.instance_id, agent.status.as_str(), agent.auth.status.as_str(), said].join("\0"))
}

fn can(agent: &ServerProvider, what: &str) -> bool {
    agent.rest.get("setup").is_some_and(|setup| setup[what] == true)
}

fn has_setup(agent: &ServerProvider) -> bool {
    agent.driver == "antigravity" || can(agent, "canAuthenticate") || can(agent, "canInstall")
}

/// None for every state that the guided setup does not cover.
fn setup(agent: &ServerProvider) -> Option<Setup> {
    let checking = !agent.installed
        && agent.status == ProviderStatus::Warning
        && agent.auth.status == AuthStatus::Unknown;
    if checking {
        return None;
    }
    if !agent.installed {
        return can(agent, "canInstall").then_some(Setup::Install);
    }
    (is_signed_out(agent) && can(agent, "canAuthenticate")).then_some(Setup::SignIn)
}

fn name(agent: &ServerProvider) -> String {
    let given = agent.display_name.as_deref().map(str::trim).filter(|name| !name.is_empty());
    given.map_or_else(|| t3_model_picker::kind_label(&agent.driver), str::to_owned)
}

fn title(app: &App, agent: &ServerProvider) -> String {
    let words = match bad_version(agent) {
        Some("broken") => "{provider} {version} is known to be broken",
        Some(_) => "{provider} {version} is unsupported",
        None if agent.status == ProviderStatus::Error && is_signed_out(agent) => {
            "{provider} is unauthenticated"
        }
        None => "{provider} provider status",
    };
    let version = agent.version.as_deref().unwrap_or_default();
    t(app, words, &[("provider", name(agent).into()), ("version", version.into())])
}

fn message(app: &App, agent: &ServerProvider) -> String {
    if let Some(said) = bad_version(agent).and_then(|_| advisory(agent, "message")) {
        return said.to_owned();
    }
    if let Some(said) = agent.message.as_ref().filter(|said| !said.is_empty()) {
        return said.clone();
    }
    let words = if !agent.installed && has_setup(agent) {
        let kind = t3_model_picker::kind_label(&agent.driver);
        let words = "Open provider setup to install {provider} on this environment.";
        return t(app, words, &[("provider", kind.into())]);
    } else if is_signed_out(agent) {
        match agent.driver.as_str() {
            "antigravity" => "Open provider setup to sign in with Google.",
            _ if has_setup(agent) => "Open provider setup to sign in.",
            _ => "Sign in via the CLI to authenticate again.",
        }
    } else {
        match agent.status {
            ProviderStatus::Ready => "No models are available for this provider.",
            ProviderStatus::Error => "{provider} provider is unavailable.",
            _ => "{provider} provider has limited availability.",
        }
    };
    t(app, words, &[("provider", name(agent).into())])
}

/// None while the agent is fine.
pub(crate) fn notice(app: &App, thread: &ThreadRef) -> Option<Item> {
    let environment = &thread.environment;
    // Nothing here works without the server, and the composer says that it is away.
    let machine = &app.environments.get(environment)?.label;
    let instance = t3_model_picker::choice(app, thread).model.instance_id;
    let agent = server::provider(app, environment, &instance)?;
    let closes = (environment.clone(), problem(agent)?);
    if app.get::<Notices>().closed.contains(&closes) {
        return None;
    }
    let provider = name(agent);
    let about = |words: &str| t(app, words, &[("provider", provider.as_str().into())]);
    let can_manage = permission(app, environment, "providers:manage") == Some(true);
    let setup = if can_manage { setup(agent) } else { None };
    let at = (environment.clone(), instance.to_string());
    let row = match setup {
        Some(setup) => {
            let named = server::settings(app, environment).environment_name.trim();
            let computer = if named.is_empty() { machine } else { named };
            let (icon, title, fix) = match setup {
                Setup::Install => (Icon::Download, "{provider} is not set up", "Set up"),
                Setup::SignIn => (Icon::LogIn, "{provider} is signed out", "Sign in"),
            };
            let detail = t(app, "On {computer}", &[("computer", computer.into())]);
            let fix = Action::new(t(app, fix, &[]), move |app, tx| {
                let (environment, agent) = &at;
                if t3_onboarding::guides(app, environment, agent) {
                    t3_onboarding::open_setup(app, tx, environment, agent);
                } else {
                    t3_settings_providers::show(app, tx, environment, agent);
                }
            });
            Item::new(KEY, Order::Stops, icon, about(title))
                .tone(Tone::Warning)
                .detail(detail)
                .action(fix.main())
        }
        None => {
            // A warning does not keep a message from working.
            let (order, tone) = match is_warning(agent) {
                true => (Order::Notes, Tone::Warning),
                false => (Order::Stops, Tone::Error),
            };
            let words = message(app, agent);
            let body = text(words).font(font::ROW).color(app.colors.text_muted).wrap();
            let row = Item::new(KEY, order, Icon::Info, title(app, agent)).tone(tone).body(body);
            let row = match has_setup(agent) {
                true => {
                    let at = at.clone();
                    let open = move |app: &mut App, tx: &mut Tx| {
                        t3_settings_providers::show(app, tx, &at.0, &at.1);
                    };
                    row.action(Action::new(t(app, "Open provider setup", &[]), open))
                }
                false => row,
            };
            let refreshing = app.get::<Notices>().refreshing.contains(&at);
            let label = t(app, if refreshing { "Refreshing..." } else { "Refresh" }, &[]);
            let why = match permission(app, environment, "orchestration:read") {
                Some(true) => refreshing.then(|| label.clone()),
                Some(false) => {
                    Some(t(app, "You need read access to refresh provider status.", &[]))
                }
                None => Some(t(app, "Waiting for the connection and permissions.", &[])),
            };
            let again = Action::new(label, move |app, tx| refresh(app, tx, &at));
            row.action(again.disabled_because(why).main())
        }
    };
    Some(row.close(move |app, tx| {
        app.get_mut::<Notices>().closed.insert(closes.clone());
        tx.animated();
    }))
}

fn is_warning(agent: &ServerProvider) -> bool {
    match bad_version(agent) {
        Some(status) => status == "unsupported",
        None => agent.status == ProviderStatus::Warning,
    }
}

/// Whether the agent cannot answer at all, so its fix is the only thing worth showing.
pub(crate) fn blocks(app: &App, thread: &ThreadRef) -> bool {
    let instance = t3_model_picker::choice(app, thread).model.instance_id;
    let agent = server::provider(app, &thread.environment, &instance);
    agent.is_some_and(|agent| problem(agent).is_some() && !is_warning(agent))
}

fn refresh(app: &mut App, tx: &mut Tx, at: &(EnvironmentId, String)) {
    if !app.get_mut::<Notices>().refreshing.insert(at.clone()) {
        return;
    }
    tx.animated();
    let input = json!({ "instanceId": at.1, "refreshModels": true });
    let done = at.clone();
    // The answer comes in with the other news about agents, and says itself what is still wrong.
    app.call(&at.0, "server.refreshProviders", input, move |app, tx, result| {
        app.get_mut::<Notices>().refreshing.remove(&done);
        if let Err(error) = result {
            let title = t(app, "Could not refresh providers", &[]);
            toast(app, tx, Toast::error(title).description(error.to_string()));
        }
        tx.animated();
    });
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn agent(fields: Value) -> ServerProvider {
        let mut base = json!({
            "instanceId": "codex", "driver": "codex", "enabled": true, "installed": true,
            "status": "ready", "auth": { "status": "authenticated" }, "version": "1.2.0",
        });
        for (key, value) in fields.as_object().expect("an object") {
            base[key] = value.clone();
        }
        serde_json::from_value(base).expect("a provider")
    }

    /// The title and the text of the notice, or none.
    fn said(fields: Value) -> Option<(String, String)> {
        let (app, agent) = (App::default(), agent(fields));
        problem(&agent).map(|_| (title(&app, &agent), message(&app, &agent)))
    }

    #[test]
    fn a_version_counts_only_when_nothing_worse_is_wrong() {
        let advice = |status: &str| json!({ "status": status, "message": "Update it." });
        let told = |title: &str, words: &str| Some((title.to_owned(), words.to_owned()));
        assert_eq!(said(json!({})), None);
        assert_eq!(
            said(json!({ "compatibilityAdvisory": advice("unsupported") })),
            told("Codex 1.2.0 is unsupported", "Update it.")
        );
        let broken = json!({ "status": "warning", "compatibilityAdvisory": advice("broken") });
        assert_eq!(said(broken), told("Codex 1.2.0 is known to be broken", "Update it."));
        let signed_out = json!({
            "status": "error", "auth": { "status": "unauthenticated" },
            "compatibilityAdvisory": advice("broken"),
        });
        let words = "Sign in via the CLI to authenticate again.";
        assert_eq!(said(signed_out), told("Codex is unauthenticated", words));
        let old = json!({ "status": "error", "compatibilityAdvisory": advice("unsupported") });
        assert_eq!(said(old), told("Codex provider status", "Codex provider is unavailable."));
    }

    #[test]
    fn an_agent_that_is_off_or_checked_later_has_no_problem() {
        assert_eq!(said(json!({ "status": "disabled" })), None);
        let unknown = json!({ "status": "unknown" });
        let later = json!({ "driver": "antigravity", "status": "warning", "auth": unknown });
        assert_eq!(said(later), None);
    }

    #[test]
    fn setup_is_offered_for_what_the_server_can_do() {
        let all = json!({ "canInstall": true, "canAuthenticate": true });
        let missing = json!({ "installed": false, "status": "error", "setup": all });
        assert_eq!(setup(&agent(missing)), Some(Setup::Install));
        let checking = json!({
            "installed": false, "status": "warning", "auth": { "status": "unknown" }, "setup": all,
        });
        assert_eq!(setup(&agent(checking)), None);
        let signed_out = json!({ "status": "error", "auth": { "status": "unauthenticated" } });
        assert_eq!(setup(&agent(signed_out.clone())), None);
        let mut can = signed_out;
        can["setup"] = all;
        assert_eq!(setup(&agent(can)), Some(Setup::SignIn));
    }
}

//! The notice over the conversation when its agent is not set up, signed out, broken or a version
//! that is not supported.

use std::collections::HashSet;

use rune::{Cx, El, Tx, col, row, text};
use serde_json::json;
use t3_core::{App, EnvironmentId, ThreadRef};
use t3_prefs::server::{self, AuthStatus, ProviderStatus, ServerProvider};
use t3_prefs::t;
use t3_settings_connections::permission;
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, Toast, font, icon, motion, toast};

const WIDTH: f32 = 560.0;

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

/// Takes no room while the agent is fine.
pub fn notice(app: &App, cx: &Cx<App>, thread: &ThreadRef) -> El {
    let shown = shown(app, thread);
    let key = format!("agent-notice-{}-{}", thread.environment, thread.thread);
    motion::opening(app, cx, key, shown.is_some(), shown)
}

fn shown(app: &App, thread: &ThreadRef) -> Option<El> {
    let environment = &thread.environment;
    // Nothing here works without the server, and the composer says that it is away.
    let machine = &app.environments.get(environment)?.label;
    let instance = t3_model_picker::choice(app, thread).model.instance_id;
    let agent = server::provider(app, environment, &instance)?;
    let closes = (environment.clone(), problem(agent)?);
    if app.get::<Notices>().closed.contains(&closes) {
        return None;
    }
    let c = &app.colors;
    let provider = name(agent);
    let about = |words: &str| t(app, words, &[("provider", provider.as_str().into())]);
    let can_manage = permission(app, environment, "providers:manage") == Some(true);
    let setup = if can_manage { setup(agent) } else { None };
    let is_warning = bad_version(agent) == Some("unsupported")
        || agent.status == ProviderStatus::Warning && bad_version(agent).is_none();
    let (title, words, ink, dismiss) = match setup {
        Some(setup) => {
            let named = server::settings(app, environment).environment_name.trim();
            let computer = if named.is_empty() { machine } else { named };
            let (title, words) = match setup {
                Setup::Install => (
                    "{provider} is not set up on {computer}",
                    "Install it and sign in. It takes about a minute.",
                ),
                Setup::SignIn => {
                    ("{provider} is not signed in on {computer}", "Sign in to use it here.")
                }
            };
            let args = [("provider", provider.as_str().into()), ("computer", computer.into())];
            (t(app, title, &args), t(app, words, &[]), c.text_muted, "Dismiss {provider} setup")
        }
        None => {
            let dismiss = match agent.status {
                ProviderStatus::Error => "Dismiss {provider} provider error",
                ProviderStatus::Warning => "Dismiss {provider} provider warning",
                _ => "Dismiss {provider} provider ready",
            };
            let ink = if is_warning { c.attention } else { c.error };
            (title(app, agent), message(app, agent), ink, dismiss)
        }
    };
    let close = Button::icon(Icon::X, about(dismiss))
        .key("agent-notice-close")
        .kind(ButtonKind::GhostMuted)
        .size(ButtonSize::Xs)
        .on_press(move |app, tx| {
            app.get_mut::<Notices>().closed.insert(closes.clone());
            tx.animated();
        });
    let at = (environment.clone(), instance.to_string());
    let actions = match setup {
        Some(_) => vec![
            Button::new(about("Set up {provider}"))
                .key("agent-notice-setup")
                .kind(ButtonKind::Primary)
                .size(ButtonSize::Sm)
                .on_press(move |app, tx| {
                    let (environment, agent) = &at;
                    if t3_onboarding::guides(app, environment, agent) {
                        t3_onboarding::open_setup(app, tx, environment, agent);
                    } else {
                        t3_settings_providers::show(app, tx, environment, agent);
                    }
                })
                .build(app),
        ],
        None => {
            let open = has_setup(agent).then(|| {
                let at = at.clone();
                Button::new(t(app, "Open provider setup", &[]))
                    .key("agent-notice-settings")
                    .kind(ButtonKind::Ghost)
                    .size(ButtonSize::Sm)
                    .on_press(move |app, tx| t3_settings_providers::show(app, tx, &at.0, &at.1))
                    .build(app)
            });
            let refreshing = app.get::<Notices>().refreshing.contains(&at);
            let label = t(app, if refreshing { "Refreshing..." } else { "Refresh" }, &[]);
            let refresh = Button::new(label)
                .key("agent-notice-refresh")
                .kind(ButtonKind::Outline)
                .size(ButtonSize::Sm)
                .lead(Icon::RefreshCw)
                .disabled(refreshing)
                .on_press(move |app, tx| refresh(app, tx, &at));
            let refresh = match permission(app, environment, "orchestration:read") {
                Some(true) => refresh,
                Some(false) => refresh.disabled(true).tooltip(t(
                    app,
                    "You need read access to refresh provider status.",
                    &[],
                )),
                None => refresh.disabled(true).tooltip(t(
                    app,
                    "Waiting for the connection and permissions.",
                    &[],
                )),
            }
            .build(app)
            .label(about("Refresh {provider} provider status"));
            open.into_iter().chain([refresh]).collect()
        }
    };
    let words = text(words.clone())
        .font(font::ROW)
        .color(c.text_muted)
        .wrap()
        .max_lines(3)
        .help_when_truncated(words);
    let head = row()
        .w_full()
        .gap(8.0)
        .items_start()
        .child(row().h(20.0).items_center().child(icon(Icon::Info, 16.0).color(ink)))
        .child(text(title).font(font::ROW_MEDIUM).color(c.text).wrap().grow(1.0).w(0.0))
        .child(close.build(app));
    let card = col()
        .key("agent-notice")
        .role(if setup.is_some() || is_warning { "status" } else { "alert" })
        .w_full()
        .max_w(WIDTH)
        .pl(12.0)
        .pr(8.0)
        .py(8.0)
        .gap(2.0)
        .radius(12.0)
        .fill(c.surface)
        .border(1.0, if setup.is_some() { c.border } else { ink.alpha(0.4) })
        .child(head)
        .child(col().w_full().pl(24.0).pr(8.0).child(words))
        .child(row().w_full().pt(6.0).gap(8.0).flex_wrap().justify_end().children(actions));
    Some(col().w_full().px(16.0).pt(12.0).pb(4.0).items_center().child(card))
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

//! What is left of the account a thread spends, shown above the composer by `/usage-limits`, and
//! the model that stands in once nothing is.

use rune::{El, Tx, col, el, row, text};
use serde_json::Value;
use t3_composer_layer::{Action, Item, Order};
use t3_core::{App, ThreadRef};
use t3_model_picker::choice;
use t3_prefs::server::ServerProvider;
use t3_prefs::{now_ms, parse_time, server, t, tr};
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, Toast, font, icon, toast};

use crate::Composer;

pub(crate) fn meter(app: &App, thread: &ThreadRef) -> Option<El> {
    let model = choice(app, thread).model;
    t3_usage::limit_meter(app, &thread.environment, &model.instance_id, Some(&model.model))
}

pub(crate) fn open(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    if meter(app, thread).is_none() {
        let title = t(app, "Usage limits are unavailable for this provider", &[]);
        return toast(app, tx, Toast::info(title));
    }
    app.get_mut::<Composer>().limits = Some(thread.clone());
    tx.animated();
}

pub(crate) fn banner(app: &App, thread: &ThreadRef) -> Option<El> {
    if app.get::<Composer>().limits.as_ref() != Some(thread) {
        return None;
    }
    let body = meter(app, thread)?;
    let instance = choice(app, thread).model.instance_id;
    let login = server::provider(app, &thread.environment, &instance);
    // Limits that come from a hub are not on the login itself, and then the meter stands in.
    let bars = login.and_then(|login| {
        let own = login.accent_color.as_deref();
        t3_usage::limit_bars(app, &login.driver, own, login.rest.get("usageLimits")?)
    });
    let body = match bars {
        Some(bars) => el().w_full().px(8.0).child(bars),
        None => body,
    };
    let plan = login.and_then(|login| login.auth.label.clone());
    let c = &app.colors;
    let close = Button::icon(Icon::X, t(app, "Dismiss usage limits", &[]))
        .key("usage-limits-close")
        .kind(ButtonKind::GhostMuted)
        .size(ButtonSize::Sm)
        .on_press(|app, tx| {
            app.get_mut::<Composer>().limits = None;
            tx.animated();
        });
    let title = text(t(app, "Usage limits", &[])).font(font::ROW).color(c.text);
    let head = row()
        .w_full()
        .pl(16.0)
        .pr(8.0)
        .gap(8.0)
        .items_center()
        .child(icon(Icon::Gauge, 16.0).color(c.text_muted))
        .child(title)
        .children(
            plan.map(|plan| text(plan).font(font::SMALL).color(c.text_muted).truncate().shrink()),
        )
        .child(el().grow(1.0))
        .child(close.build(app));
    let banner = col()
        .key("usage-limits")
        .w_full()
        .py(6.0)
        .gap(2.0)
        .child(head)
        .child(col().w_full().px(8.0).child(body));
    Some(banner)
}

/// The row that says a new thread starts on another model, as the usual one is used up.
pub fn fallback(app: &App, thread: &ThreadRef) -> Option<Item> {
    let composer = app.get::<Composer>();
    if composer.drafts.get(thread).is_some_and(|draft| draft.fresh) {
        return None;
    }
    let it = t3_model_picker::fallback(app, thread)?;
    let allowance = (it.default.instance_id.clone(), it.resets_at);
    if composer.quiet_fallback.as_ref() == Some(&allowance) {
        return None;
    }
    let detail = match it.resets_at {
        Some(at) => {
            let time = tr(app).upcoming(at, now_ms());
            t!(app, "{agent} is used up until {time}", agent = it.provider, time = time)
        }
        None => t!(app, "{agent} is used up", agent = it.provider),
    };
    let (default, of, shown) = (it.default, thread.clone(), thread.clone());
    let back =
        Action::new(t!(app, "Use {model}", model = it.default_model), move |app: &mut App, tx| {
            let (instance, model) = (&default.instance_id, &default.model);
            t3_model_picker::pick_model(app, tx, &of, instance, model, false);
            crate::focus(app, tx, &of);
        });
    let row = Item::new(
        "fallback",
        Order::Stops,
        Icon::Gauge,
        t!(app, "Using {model}", model = it.model),
    )
    .detail(detail)
    // The usual model cannot answer now, so a stray key must not go back to it.
    .action(back.no_number());
    Some(row.close(move |app, tx| {
        app.get_mut::<Composer>().quiet_fallback = Some(allowance.clone());
        crate::focus(app, tx, &shown);
        tx.animated();
    }))
}

/// The allowance with the least left in it.
#[derive(Debug, PartialEq)]
pub(crate) struct Left {
    pub window: String,
    pub percent: i64,
    pub resets_at: Option<i64>,
}

/// What `model` can still use of the account. Only the allowances of a session or a week, as the
/// account reports them: none of them stops the work while it may spend more.
pub(crate) fn least_left(agent: &ServerProvider, model: &str, now: i64) -> Option<Left> {
    let windows = agent.rest.get("usageLimits")?.get("windows")?.as_array()?;
    let left = |it: &Value| {
        let id = it["id"].as_str()?;
        let resets_at = it["resetsAt"].as_str().and_then(parse_time);
        let counts = matches!(it["kind"].as_str(), Some("session" | "weekly"))
            && it["overageAllowed"] != true
            && resets_at.is_none_or(|at| at > now)
            && is_for(agent, id, &it["modelIds"], model);
        let used = it["usedPercent"].as_f64().filter(|_| counts)?;
        let percent = (100.0 - used.clamp(0.0, 100.0)).round() as i64;
        Some(Left { window: id.to_owned(), percent, resets_at })
    };
    windows.iter().filter_map(left).min_by_key(|it| it.percent)
}

/// Agents that meter families of models apart stay out of it unless the model is named.
fn is_for(agent: &ServerProvider, window: &str, models: &Value, model: &str) -> bool {
    if let Some(models) = models.as_array() {
        return models.iter().any(|it| it == model);
    }
    match agent.driver.as_str() {
        "claudeAgent" => {
            window.strip_prefix("seven_day_").is_none_or(|family| model.contains(family))
        }
        "antigravity" | "opencode" => false,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const NOW: i64 = 1_767_225_600_000;

    fn agent(driver: &str, windows: Value) -> ServerProvider {
        serde_json::from_value(json!({
            "instanceId": driver, "driver": driver, "enabled": true, "installed": true,
            "status": "ready", "auth": { "status": "authenticated" },
            "usageLimits": { "windows": windows },
        }))
        .expect("a provider")
    }

    #[test]
    fn the_fullest_allowance_that_counts_for_the_model_is_the_one() {
        let windows = json!([
            { "id": "five_hour", "kind": "session", "usedPercent": 60 },
            { "id": "seven_day", "kind": "weekly", "usedPercent": 92.4 },
            { "id": "seven_day_opus", "kind": "weekly", "usedPercent": 99 },
            { "id": "monthly_spend", "kind": "monthly", "usedPercent": 100 },
        ]);
        let claude = agent("claudeAgent", windows);
        let left = |model| least_left(&claude, model, NOW).map(|it| (it.window, it.percent));
        assert_eq!(left("claude-sonnet"), Some(("seven_day".into(), 8)));
        assert_eq!(left("claude-opus"), Some(("seven_day_opus".into(), 1)));
    }

    #[test]
    fn old_figures_and_allowances_that_may_spend_more_say_nothing() {
        let windows = json!([
            { "id": "primary", "kind": "session", "usedPercent": 99,
              "resetsAt": "2025-12-31T00:00:00.000Z" },
            { "id": "secondary", "kind": "weekly", "usedPercent": 100, "overageAllowed": true },
            { "id": "other", "kind": "weekly", "usedPercent": 99, "modelIds": ["small"] },
        ]);
        assert_eq!(least_left(&agent("codex", windows), "large", NOW), None);
    }
}

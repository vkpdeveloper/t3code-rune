//! The pieces the places that show servers are built from.

use rune::{Cx, El, LiveRegion, Side, Tx, row, text};
use t3_composer_layer::{Action, Item, Order};
use t3_core::intent::Navigate;
use t3_core::{App, EnvironmentId, Route, ThreadRef};
use t3_prefs::{t, t_in};
use t3_ui::{
    Button, ButtonKind, ButtonSize, Icon, Toast, Tone, font, icon, motion, status_dot, text_button,
    toast,
};

use crate::run::{self, Progress, Stage, split_link};
use crate::{Offer, all_behind, behind, label, offer, progress};

/// What can be done about a server that is behind, and what that is called.
fn step(app: &App, environment: &EnvironmentId) -> Option<(String, Offer)> {
    if !app.environments.contains_key(environment) || run::is_running(app, environment) {
        return None;
    }
    behind(app, environment)?;
    let state = progress(app, environment);
    let offer = offer(app, environment)?;
    let words = match &offer {
        Offer::Update { .. } | Offer::NotAllowed if state.is_some() => t(app, "Retry", &[]),
        Offer::Update { .. } | Offer::NotAllowed => {
            t_in(app, "verb, updates the server", "Update", &[])
        }
        Offer::Command { updates: true, .. } => t(app, "Copy update command", &[]),
        Offer::Command { updates: false, .. } => t(app, "Copy relaunch command", &[]),
        Offer::Managed(_) | Offer::OnThatMachine | Offer::OtherTrack(_) => return None,
    };
    Some((words, offer))
}

fn take(app: &mut App, tx: &mut Tx, environment: &EnvironmentId) {
    match offer(app, environment) {
        Some(Offer::Command { command, updates }) => copy(app, tx, environment, command, updates),
        _ => run::update(app, tx, environment),
    }
}

/// The button for a server that is behind: update it, try again, or copy what to run there.
pub fn action(app: &App, environment: &EnvironmentId) -> Option<El> {
    let (words, offer) = step(app, environment)?;
    let behind = behind(app, environment)?;
    let args = [
        ("serverVersion", behind.server.as_str().into()),
        ("clientVersion", behind.app.as_str().into()),
    ];
    let environment = environment.clone();
    let button = Button::new(words)
        .key(format!("server-update-{environment}"))
        .kind(ButtonKind::Outline)
        .size(ButtonSize::Xs)
        .tooltip(refusal(app, &offer).unwrap_or_else(|| {
            t(app, "Update available: {serverVersion} → {clientVersion}", &args)
        }))
        .disabled(offer == Offer::NotAllowed)
        .on_press(move |app, tx| take(app, tx, &environment));
    Some(button.build(app))
}

fn copy(app: &mut App, tx: &mut Tx, environment: &str, command: String, updates: bool) {
    let (title, words) = if updates {
        (
            "Update command copied",
            "Run `{command}` on {serverLabel}, then restart t3 with your usual options.",
        )
    } else {
        (
            "Relaunch command copied",
            "Stop t3 on {serverLabel}, then relaunch with `{command}` using the same subcommand and options. This does not update an installed t3 command.",
        )
    };
    let args =
        [("command", command.as_str().into()), ("serverLabel", label(app, environment).into())];
    let notice = Toast::success(t(app, title, &[])).description(t(app, words, &args));
    t3_ui::copy(tx, command);
    toast(app, tx, notice);
}

/// Why nothing can be done about it from here.
fn refusal(app: &App, offer: &Offer) -> Option<String> {
    Some(match offer {
        Offer::Managed(organization) => {
            let args = [("organization", organization.as_str().into())];
            t(app, "{organization} manages T3 Code Rune updates.", &args)
        }
        Offer::OnThatMachine => {
            t(app, "Update the desktop app on that machine to update this server.", &[])
        }
        Offer::OtherTrack(_) => t(app, "Switch tracks in About → Update track", &[]),
        Offer::NotAllowed => t(app, "You need permission to update this server.", &[]),
        Offer::Update { .. } | Offer::Command { .. } => return None,
    })
}

fn stage_words(app: &App, stage: Stage) -> String {
    t(app, if stage == Stage::Downloading { "Downloading…" } else { "Restarting…" }, &[])
}

/// How an update goes, or why there is no button for one.
pub fn line(app: &App, environment: &str) -> Option<El> {
    let c = &app.colors;
    let words = |words: String, ink| text(words).font(font::SMALL).color(ink).wrap().shrink();
    let line = || row().w_full().gap(8.0).items_center().transition(motion::rise());
    match progress(app, environment) {
        Some(Progress::Running(stage)) => Some(
            line()
                .key("server-update-running")
                .live_region(LiveRegion::Polite)
                .child(status_dot(c.text, 6.0))
                .child(words(stage_words(app, stage), c.text)),
        ),
        Some(Progress::Failed(message)) => {
            let (message, link) = split_link(message);
            let link = link.map(str::to_owned).map(|link| {
                text_button(app, "server-update-more", t(app, "More info", &[]), move |_, tx| {
                    let _ = tx.open_url(&link);
                })
            });
            Some(
                line()
                    .key("server-update-failed")
                    .role("alert")
                    .child(status_dot(c.error, 6.0))
                    .child(words(message.to_owned(), c.error).selectable(true))
                    .children(link),
            )
        }
        None => {
            let offer = offer(app, environment);
            let offer = offer.filter(|_| app.environments.contains_key(environment))?;
            let why = refusal(app, &offer)?;
            Some(line().key("server-update-told").child(words(why, c.text_muted)))
        }
    }
}

/// Updates every server that can be, once there are several.
pub fn update_all(app: &App) -> Option<El> {
    let ready: Vec<EnvironmentId> = all_behind(app)
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| !run::is_running(app, id))
        .filter(|id| matches!(offer(app, id), Some(Offer::Update { .. })))
        .collect();
    (ready.len() > 1).then(|| {
        Button::new(t(app, "Update all", &[]))
            .key("server-update-all")
            .kind(ButtonKind::GhostMuted)
            .size(ButtonSize::Sm)
            .on_press(move |app, tx| run::update_many(app, tx, ready.clone()))
            .build(app)
    })
}

/// On the message box of a thread, while the server it lives on updates or could not.
pub(crate) fn rows(app: &App, _: &mut Cx<App>, thread: &ThreadRef) -> Vec<Item> {
    update_row(app, &thread.environment).into_iter().collect()
}

fn update_row(app: &App, environment: &EnvironmentId) -> Option<Item> {
    let state = progress(app, environment)?;
    let name = label(app, environment);
    let named = |text: &str| t(app, text, &[("environment", name.as_str().into())]);
    let short = t(app, "a server update", &[]);
    let message = match state {
        Progress::Running(stage) => {
            let title = named("Updating {environment} server");
            let item = Item::new("server-update", Order::Runs, Icon::Download, title);
            return Some(item.short(short).detail(stage_words(app, stage)));
        }
        Progress::Failed(message) => split_link(message).0.to_owned(),
    };
    let title = named("Could not update {environment} server");
    let words = text(message).font(font::SMALL).color(app.colors.text_muted).wrap();
    let gone = environment.clone();
    let item = Item::new("server-update", Order::Notes, Icon::TriangleAlert, title)
        .tone(Tone::Error)
        .short(short)
        .body(words)
        .close(move |app, tx| run::dismiss(app, tx, &gone));
    let Some((words, offer)) = step(app, environment) else { return Some(item) };
    let why = refusal(app, &offer);
    let environment = environment.clone();
    let act = Action::new(words, move |app, tx| take(app, tx, &environment));
    Some(item.action(act.main().disabled_because(why)))
}

/// What the notice in the sidebar is about.
enum Notice {
    Updating(Vec<(EnvironmentId, Stage)>),
    Failed(Vec<EnvironmentId>),
}

fn notice(app: &App) -> Option<Notice> {
    let known = crate::servers(app)?;
    let (mut updating, mut failed) = (Vec::new(), Vec::new());
    for (id, _) in known.runs.iter().filter(|(_, run)| !run.quiet) {
        match progress(app, id)? {
            Progress::Running(stage) => updating.push((id.clone(), stage)),
            Progress::Failed(_) => failed.push(id.clone()),
        }
    }
    updating.sort_by_cached_key(|(id, _)| label(app, id));
    failed.sort_by_cached_key(|id| label(app, id));
    if !updating.is_empty() {
        return Some(Notice::Updating(updating));
    }
    (!failed.is_empty()).then_some(Notice::Failed(failed))
}

/// The notice above the sidebar's footer about updates somebody started one by one. It opens the
/// connection settings.
pub fn pill(app: &App) -> Option<El> {
    let c = &app.colors;
    let notice = notice(app)?;
    let about = |count: usize, one: Option<&EnvironmentId>, single: &str, many: &str| match one {
        Some(id) if count == 1 => t(app, single, &[("environment", label(app, id).into())]),
        _ => t(app, many, &[("count", count.into())]),
    };
    let (mark, tint, fill, title, help) = match &notice {
        Notice::Updating(all) => {
            let title = about(
                all.len(),
                all.first().map(|(id, _)| id),
                "Updating {environment} server",
                "{count, plural, one {Updating {count} machine} other {Updating {count} machines}}",
            );
            let line = |(id, stage): &(EnvironmentId, Stage)| {
                format!("{}: {}", label(app, id), stage_words(app, *stage))
            };
            let help = all.iter().map(line).collect::<Vec<_>>();
            (Icon::Download, c.text_muted, c.raised, title, help)
        }
        Notice::Failed(all) => {
            let title = about(
                all.len(),
                all.first(),
                "Could not update {environment} server",
                "{count, plural, one {Could not update {count} machine} other {Could not update {count} machines}}",
            );
            let line = |id: &EnvironmentId| match progress(app, id) {
                Some(Progress::Failed(message)) => split_link(message).0.to_owned(),
                _ => String::new(),
            };
            let help = all.iter().map(line).collect();
            (Icon::TriangleAlert, c.error, c.error.alpha(0.12), title, help)
        }
    };
    let words = row()
        .key("sidebar-server-update-open")
        .grow(1.0)
        .w(0.0)
        .min_h(28.0)
        .pl(8.0)
        .py(4.0)
        .gap(6.0)
        .center_y()
        .radius(8.0)
        .role("button")
        .label(title.clone())
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, -1.5, c.focus)
        .help(help.join("\n"))
        .help_side(Side::Top)
        .on_press(|app: &mut App, tx: &mut Tx| {
            app.emit(tx, Navigate(Route::Settings("connections")));
        })
        .child(icon(mark, 14.0).color(tint))
        .child(text(title).font(font::TINY_MEDIUM).color(c.text).wrap().max_lines(2).shrink());
    let pill = row()
        .key("sidebar-server-update")
        .w_full()
        .center_y()
        .radius(8.0)
        .fill(fill)
        .live_region(LiveRegion::Polite)
        .transition(motion::swap())
        .child(words);
    let Notice::Failed(all) = notice else { return Some(pill) };
    let close = Button::icon(Icon::X, t(app, "Dismiss update notice", &[]))
        .key("sidebar-server-update-dismiss")
        .size(ButtonSize::Micro)
        .tooltip_side(Side::Top)
        .on_press(move |app, tx| all.iter().for_each(|id| run::dismiss(app, tx, id)));
    Some(pill.pr(4.0).child(close.build(app)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_denied_update_explains_the_missing_permission() {
        let app = App::default();
        assert_eq!(
            refusal(&app, &Offer::NotAllowed).as_deref(),
            Some("You need permission to update this server.")
        );
        assert!(refusal(&app, &Offer::Update { closes_app: false }).is_none());
    }
}

//! Windows can run its local server, a WSL server, or both.

use rune::{El, Tx};
use t3_backend::{self as backend, DesktopSettings, WSL};
use t3_core::App;
use t3_prefs::t;
use t3_ui::{Confirm, Select, SettingsRow, Toggle, confirm};

use super::Connections;

const OFF: &str = ":off";
const DEFAULT: &str = ":default";

pub fn rows(app: &App) -> Vec<El> {
    let settings = backend::settings(app);
    let enabled = settings.wsl_backend_enabled || settings.wsl_only;
    let loaded = app.get::<Connections>().distros.as_ref();
    let distros = loaded.and_then(|result| result.as_deref().ok()).unwrap_or_default();
    let default =
        distros.iter().find(|distro| distro.is_default).map(|distro| distro.name.as_str());
    let selected =
        if enabled { settings.wsl_distro.as_deref().or(default).unwrap_or(DEFAULT) } else { OFF };
    let installed = distros.iter().any(|d| d.name == selected);
    let title = t(app, "WSL backend", &[]);
    let mut select = Select::new("wsl-distro", title.clone())
        .width(180.0)
        .current(selected)
        .disabled(!enabled && distros.is_empty())
        .option(OFF, t(app, "Off", &[]))
        .on_change(|app, choice, tx| {
            let mode = match choice {
                OFF => Mode::Off,
                DEFAULT => Mode::Distro(None),
                name => Mode::Distro(Some(name.to_owned())),
            };
            ask(app, tx, mode);
        });
    if selected == DEFAULT {
        select = select.option(DEFAULT, t(app, "Default distro", &[]));
    }
    for distro in distros {
        let label = if distro.is_default {
            t(app, "{name} (default)", &[("name", distro.name.as_str().into())])
        } else {
            distro.name.clone()
        };
        select = select.option(&distro.name, label);
    }
    // Preserve the way out even after the configured distro is uninstalled.
    if selected != OFF && selected != DEFAULT && !installed {
        select = select.option(selected, selected);
    }
    let description = match loaded {
        Some(Err(error)) => error.show(app),
        Some(Ok(_)) if distros.is_empty() => t(app, "WSL has no installed distributions.", &[]),
        Some(Ok(_)) if enabled && !installed => t(
            app,
            "The selected WSL distro is unavailable. Choose an installed distro or turn WSL off.",
            &[],
        ),
        _ => t(
            app,
            "Run the selected WSL distro alongside Windows. Projects remain on their current filesystem.",
            &[],
        ),
    };
    let row = SettingsRow::new("wsl-backend", title)
        .description(description)
        .control(select.build(app))
        .build(app)
        .on_mount(|app: &mut App, _| {
            backend::wsl_distros(app, |app, tx, result| {
                app.get_mut::<Connections>().distros = Some(result);
                tx.animated();
            });
        });
    let mut rows = vec![row];
    if enabled {
        let connected = backend::connection(app, WSL)
            .is_some_and(|info| info.status.phase == backend::Phase::Connected);
        let why = if settings.wsl_only {
            None
        } else if !installed {
            Some(t(app, "Select an installed WSL distribution first.", &[]))
        } else if !connected {
            Some(t(app, "Connect the WSL backend first.", &[]))
        } else {
            None
        };
        let toggle = Toggle::new("wsl-only-toggle", t(app, "Run WSL only", &[]), settings.wsl_only)
            .disabled(why.is_some())
            .on_change(|app, only, tx| ask(app, tx, Mode::Only(only)))
            .switch(app);
        let description = "Run only the WSL backend. T3 Code restarts when this changes.";
        rows.push(
            SettingsRow::new("wsl-only", t(app, "WSL only", &[]))
                .description(t(app, description, &[]))
                .locked(why)
                .control(toggle)
                .build(app),
        );
    }
    rows
}

enum Mode {
    Off,
    Distro(Option<String>),
    Only(bool),
}

impl Mode {
    fn apply(&self, settings: &mut DesktopSettings) {
        match self {
            Self::Off => {
                if settings.wsl_only {
                    settings.local_environment_enabled = true;
                }
                settings.wsl_backend_enabled = false;
                settings.wsl_only = false;
            }
            Self::Distro(distro) => {
                settings.wsl_backend_enabled = true;
                settings.wsl_distro.clone_from(distro);
            }
            Self::Only(only) => {
                settings.wsl_backend_enabled = true;
                settings.wsl_only = *only;
                if !only {
                    settings.local_environment_enabled = true;
                }
            }
        }
    }
}

fn ask(app: &mut App, tx: &mut Tx, mode: Mode) {
    let settings = backend::settings(app);
    let enabled = settings.wsl_backend_enabled || settings.wsl_only;
    let (title, restart) = match mode {
        Mode::Off if settings.wsl_only => ("Turn off WSL and switch back to Windows?", true),
        Mode::Off => ("Disable WSL backend?", false),
        Mode::Distro(_) if enabled => ("Switch WSL distro?", false),
        Mode::Distro(_) => ("Start the WSL backend", backend::connection(app, WSL).is_none()),
        Mode::Only(true) => ("Run only the WSL backend?", true),
        Mode::Only(false) => ("Run Windows alongside WSL?", true),
    };
    let (message, action) = if restart {
        (
            "T3 Code Rune will restart. Running agents and terminals on this computer will stop.",
            "Restart",
        )
    } else if enabled {
        ("Running agents and terminals in WSL will stop.", "Continue")
    } else {
        ("Projects remain on their current filesystem.", "Start")
    };
    let question =
        Confirm::new(t(app, title, &[])).body(t(app, message, &[])).action(t(app, action, &[]));
    confirm(
        app,
        tx,
        question.on_confirm(move |app, tx| {
            if !restart && matches!(mode, Mode::Off) {
                return backend::set_enabled(app, tx, WSL, false);
            }
            backend::update_settings(app, tx, |settings| mode.apply(settings));
            if restart {
                tx.request_relaunch();
            } else {
                backend::set_enabled(app, tx, WSL, true);
            }
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turning_off_an_unavailable_wsl_only_server_restores_windows() {
        let mut settings =
            DesktopSettings { local_environment_enabled: false, ..DesktopSettings::default() };
        Mode::Distro(Some("Debian".into())).apply(&mut settings);
        assert_eq!(settings.wsl_distro.as_deref(), Some("Debian"));
        Mode::Only(true).apply(&mut settings);
        assert!(settings.wsl_only && settings.wsl_backend_enabled);
        Mode::Off.apply(&mut settings);
        assert!(settings.local_environment_enabled);
        assert!(!settings.wsl_only && !settings.wsl_backend_enabled);
    }
}

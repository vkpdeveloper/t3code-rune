//! Check a link on the machine that owns the workspace before opening or copying it.

use std::collections::HashMap;

use rune::Tx;
use serde_json::json;
use t3_core::{App, RpcError, ThreadRef};
use t3_prefs::t;
use t3_ui::Toast;

use crate::{open::root, paths};

// A link can capture the rendered message, which must stay on the UI thread.
type Action = Box<dyn FnOnce(&mut App, &mut Tx)>;

#[derive(Default)]
pub(crate) struct Pending(pub HashMap<t3_store::Id, Action>);

pub fn with_workspace_file(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    path: &str,
    action: impl FnOnce(&mut App, &mut Tx) + 'static,
) {
    let Some(cwd) = root(app, Some(thread)).map(str::to_owned) else {
        return t3_ui::toast(
            app,
            tx,
            Toast::error(t(app, "This thread is no longer available.", &[])),
        );
    };
    let path = paths::relative_to(path, Some(&cwd));
    if !paths::in_workspace(path) {
        let title = t(app, "The requested path is outside the workspace.", &[]);
        return t3_ui::toast(app, tx, Toast::error(title));
    }
    if !app.environments.contains_key(&thread.environment) {
        return t3_ui::toast(
            app,
            tx,
            Toast::error(t(app, "This environment is not connected.", &[])),
        );
    }
    // The server can grant host files, including symlinks out of the project. Only
    // the workspace read reports that case, and it caps the response at 1 MiB.
    let (method, input) = if path == "." || path.ends_with(['/', '\\']) {
        ("projects.listEntries", json!({"cwd":cwd, "directoryPath":path}))
    } else {
        (
            "projects.readFile",
            json!({"cwd":cwd, "relativePath":path, "encoding":"base64", "allowMissing":true}),
        )
    };
    let id = t3_store::new_id();
    app.get_mut::<Pending>().0.insert(id.clone(), Box::new(action));
    let (owner, path) = (thread.clone(), path.to_owned());
    app.call(&thread.environment, method, input, move |app, tx, reply| {
        let Some(action) = app.get_mut::<Pending>().0.remove(&id) else { return };
        let failure = match reply {
            Ok(value) if value["exists"] == false => {
                t3_prefs::t!(app, "'{path}' does not exist.", path = path)
            }
            Ok(value) if value["readOnly"] == true => {
                t(app, "The path resolves to a location outside the workspace.", &[])
            }
            Err(error) => {
                let reason = match &error {
                    RpcError::Failed(error) => error["message"].as_str(),
                    _ => None,
                };
                reason.map_or_else(|| t(app, "Please try again.", &[]), str::to_owned)
            }
            _ if root(app, Some(&owner)) != Some(cwd.as_str()) => {
                t(app, "This thread is no longer available.", &[])
            }
            _ => return action(app, tx),
        };
        let title = t(app, "Could not open file", &[]);
        t3_ui::toast(app, tx, Toast::error(title).description(failure));
    });
}

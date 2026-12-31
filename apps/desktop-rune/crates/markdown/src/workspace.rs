//! Check a link on the machine its thread is on before opening or copying it.

use std::collections::HashMap;

use rune::Tx;
use serde_json::{Value, json};
use t3_core::{App, RpcError, ThreadRef};
use t3_prefs::t;
use t3_ui::Toast;

use crate::{open::root, paths};

// A link can capture the rendered message, which must stay on the UI thread.
type Action = Box<dyn FnOnce(&mut App, &mut Tx)>;

#[derive(Default)]
pub(crate) struct Pending(pub HashMap<t3_store::Id, Action>);

/// The question that tells whether `path` is there. A path outside the workspace goes in full: the
/// server reads those in place, and decides itself which ones it keeps to itself.
fn probe(cwd: &str, path: &str) -> (&'static str, Value) {
    let path = paths::relative_to(path, Some(cwd));
    let inside = paths::in_workspace(path);
    let path = if inside { path.to_owned() } else { paths::join(cwd, path) };
    if path == "." || path.ends_with(['/', '\\']) {
        let (cwd, folder) = if inside { (cwd, path.as_str()) } else { (path.as_str(), "") };
        return ("projects.listEntries", json!({"cwd":cwd, "directoryPath":folder}));
    }
    // The response is capped at 1 MiB.
    let input = json!({"cwd":cwd, "relativePath":path, "encoding":"base64", "allowMissing":true});
    ("projects.readFile", input)
}

pub fn with_linked_file(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    path: &str,
    action: impl FnOnce(&mut App, &mut Tx) + 'static,
) {
    let Some(cwd) = root(app, Some(thread)) else {
        return t3_ui::toast(
            app,
            tx,
            Toast::error(t(app, "This thread is no longer available.", &[])),
        );
    };
    if !app.environments.contains_key(&thread.environment) {
        return t3_ui::toast(
            app,
            tx,
            Toast::error(t(app, "This environment is not connected.", &[])),
        );
    }
    let (method, input) = probe(&cwd, path);
    let id = t3_store::new_id();
    app.get_mut::<Pending>().0.insert(id.clone(), Box::new(action));
    let (owner, path) = (thread.clone(), path.to_owned());
    app.call(&thread.environment, method, input, move |app, tx, reply| {
        let Some(action) = app.get_mut::<Pending>().0.remove(&id) else { return };
        let failure = match reply {
            Ok(value) if value["exists"] == false => {
                t3_prefs::t!(app, "'{path}' does not exist.", path = path)
            }
            Err(error) => {
                let reason = match &error {
                    RpcError::Failed(error) => error["message"].as_str(),
                    _ => None,
                };
                reason.map_or_else(|| t(app, "Please try again.", &[]), str::to_owned)
            }
            _ if root(app, Some(&owner)).as_ref() != Some(&cwd) => {
                t(app, "This thread is no longer available.", &[])
            }
            _ => return action(app, tx),
        };
        let title = t(app, "Could not open file", &[]);
        t3_ui::toast(app, tx, Toast::error(title).description(failure));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_out_of_the_workspace_is_asked_for_in_full() {
        let file = |path: &str| {
            let (method, input) = probe("/work/app", path);
            assert_eq!(method, "projects.readFile", "{path}");
            assert_eq!(input["cwd"], "/work/app");
            input["relativePath"].as_str().unwrap().to_owned()
        };
        assert_eq!(file("/work/app/src/a.rs"), "src/a.rs");
        assert_eq!(file("/tmp/diagram.svg"), "/tmp/diagram.svg");
        assert_eq!(file("~/diagram.svg"), "~/diagram.svg");
        assert_eq!(file("../other/a.rs"), "/work/app/../other/a.rs");

        let folder = |path: &str| probe("/work/app", path);
        let list = |cwd: &str, path: &str| {
            ("projects.listEntries", json!({"cwd": cwd, "directoryPath": path}))
        };
        assert_eq!(folder("src/"), list("/work/app", "src/"));
        assert_eq!(folder("/tmp/out/"), list("/tmp/out/", ""));
    }
}

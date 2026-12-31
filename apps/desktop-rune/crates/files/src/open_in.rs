//! Opening a folder or a file in an editor or the file manager. For a server on another machine
//! that is an editor on this one, which gets there over SSH.

use std::process::Command;

use rune::{El, Tx, row};
use serde_json::{Value, json};
use t3_backend::ConnectionKind;
use t3_core::{App, EnvironmentId};
use t3_prefs::{keys, server, t, t_in, ui_state};
use t3_ui::{
    Button, ButtonKind, ButtonSize, Icon, Menu, MenuItem, Placement, Toast, editor_icon,
    folder_icon, icon, toast,
};

use crate::load::background;

/// The editor picked last, on this device.
const FAVORITE: &str = "header.editor";
const FILES: &str = "file-manager";
const COMMAND: &str = "editor.openFavorite";

/// How an editor opens a folder on another machine.
#[derive(Clone, Copy)]
enum Remote {
    No,
    /// VS Code and its forks, by URL scheme.
    Code(&'static str),
    Zed,
    /// JetBrains Gateway, by product code.
    Gateway(&'static str),
}

pub struct Editor {
    id: &'static str,
    label: &'static str,
    remote: Remote,
    /// Its programs on the `PATH`.
    programs: &'static [&'static str],
}

const fn editor(
    id: &'static str,
    label: &'static str,
    remote: Remote,
    programs: &'static [&'static str],
) -> Editor {
    Editor { id, label, remote, programs }
}

/// In menu order.
static EDITORS: [Editor; 22] = [
    editor("cursor", "Cursor", Remote::Code("cursor"), &["cursor"]),
    editor("trae", "Trae", Remote::No, &[]),
    editor("kiro", "Kiro", Remote::No, &[]),
    editor("vscode", "VS Code", Remote::Code("vscode"), &["code"]),
    editor(
        "vscode-insiders",
        "VS Code Insiders",
        Remote::Code("vscode-insiders"),
        &["code-insiders"],
    ),
    editor("vscodium", "VSCodium", Remote::Code("vscodium"), &["codium"]),
    editor("zed", "Zed", Remote::Zed, &["zed", "zeditor"]),
    editor("antigravity", "Antigravity", Remote::No, &[]),
    editor("devin", "Devin", Remote::No, &[]),
    editor("idea", "IntelliJ IDEA", Remote::Gateway("IU"), &["idea"]),
    editor("aqua", "Aqua", Remote::Gateway("QA"), &["aqua"]),
    editor("clion", "CLion", Remote::Gateway("CL"), &["clion"]),
    editor("datagrip", "DataGrip", Remote::Gateway("DB"), &["datagrip"]),
    editor("dataspell", "DataSpell", Remote::Gateway("DS"), &["dataspell"]),
    editor("goland", "GoLand", Remote::Gateway("GO"), &["goland"]),
    editor("phpstorm", "PhpStorm", Remote::Gateway("PS"), &["phpstorm"]),
    editor("pycharm", "PyCharm", Remote::Gateway("PY"), &["pycharm"]),
    editor("rider", "Rider", Remote::Gateway("RD"), &["rider"]),
    editor("rubymine", "RubyMine", Remote::Gateway("RM"), &["rubymine"]),
    editor("rustrover", "RustRover", Remote::Gateway("RR"), &["rustrover"]),
    editor("webstorm", "WebStorm", Remote::Gateway("WS"), &["webstorm"]),
    editor(FILES, "Files", Remote::No, &[]),
];

impl Editor {
    pub fn is_file_manager(&self) -> bool {
        self.id == FILES
    }

    pub fn name(&self, app: &App) -> String {
        match self.id {
            FILES if cfg!(target_os = "macos") => t(app, "Finder", &[]),
            FILES if cfg!(windows) => {
                t_in(app, "the Windows file manager app", "File Explorer", &[])
            }
            FILES => t_in(app, "the Linux file manager app", "Files", &[]),
            _ => self.label.into(),
        }
    }

    /// Its mark, or an icon in the colour its button gives it.
    pub fn mark(&self, app: &App, size: f32) -> El {
        if self.is_file_manager() {
            folder_icon(app, size)
        } else {
            editor_icon(app, self.id, size)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Folder,
    File { line: Option<u32> },
}

/// What to open, by its whole path on its server's machine.
#[derive(Clone)]
pub struct Target {
    environment: EnvironmentId,
    path: String,
    kind: Kind,
}

impl Target {
    pub fn folder(environment: &EnvironmentId, path: String) -> Self {
        Self { environment: environment.clone(), path, kind: Kind::Folder }
    }

    /// `line` counts from 1.
    pub fn file(environment: &EnvironmentId, path: String, line: Option<u32>) -> Self {
        Self { environment: environment.clone(), path, kind: Kind::File { line } }
    }
}

fn is_loopback(base: &str) -> bool {
    let Ok(uri) = base.parse::<ureq::http::Uri>() else { return false };
    matches!(uri.host(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

/// Whether the server runs on this computer. One reached through an SSH tunnel only looks like it.
pub fn is_here(app: &App, environment: &str) -> bool {
    match t3_backend::connection(app, environment).map(|info| &info.kind) {
        Some(ConnectionKind::Local | ConnectionKind::Wsl) => true,
        Some(ConnectionKind::Ssh(_) | ConnectionKind::Remote) => false,
        _ => app.environments.get(environment).is_some_and(|env| is_loopback(&env.http_base)),
    }
}

fn ssh_target<'a>(app: &'a App, environment: &str) -> Option<&'a t3_backend::SshTarget> {
    match &t3_backend::connection(app, environment)?.kind {
        ConnectionKind::Ssh(target) => Some(target),
        _ => None,
    }
}

fn listed_by(app: &App, environment: &str) -> Vec<&'static Editor> {
    let config = server::config(app, environment);
    let ids = config.and_then(|config| config.get("availableEditors")?.as_array());
    let has = |id: &str| ids.is_some_and(|ids| ids.iter().any(|known| known == id));
    EDITORS.iter().filter(|editor| has(editor.id)).collect()
}

/// Editors with a program on the `PATH`, for a device that runs no server of its own.
pub(crate) struct Installed(Vec<&'static Editor>);

pub(crate) fn on_path() -> Installed {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let folders: Vec<_> = std::env::split_paths(&path).collect();
    let extensions: &[&str] = if cfg!(windows) { &[".cmd", ".exe"] } else { &[""] };
    let found = |program: &&str| {
        folders.iter().any(|folder| {
            extensions.iter().any(|ext| folder.join(format!("{program}{ext}")).is_file())
        })
    };
    Installed(EDITORS.iter().filter(|editor| editor.programs.iter().any(&found)).collect())
}

/// The editors on this machine that can open what is on this environment's.
pub fn editors(app: &App, environment: &str) -> Vec<&'static Editor> {
    if is_here(app, environment) {
        return listed_by(app, environment);
    }
    let local = app.environments.keys().find(|id| is_here(app, id));
    let installed = match local {
        Some(id) => listed_by(app, id),
        None => app.try_get::<Installed>().map(|it| it.0.clone()).unwrap_or_default(),
    };
    installed.into_iter().filter(|editor| !matches!(editor.remote, Remote::No)).collect()
}

fn preferred(app: &App, editors: &[&'static Editor]) -> Option<&'static Editor> {
    let saved: Option<String> = ui_state::get(app, FAVORITE);
    let saved = editors.iter().find(|editor| Some(editor.id) == saved.as_deref());
    saved.or_else(|| editors.first()).copied()
}

/// The saved editor or the first available editor, excluding the file manager.
pub fn preferred_editor(app: &App, environment: &str) -> Option<&'static Editor> {
    let mut choices = editors(app, environment);
    choices.retain(|editor| !editor.is_file_manager());
    preferred(app, &choices)
}

/// The file manager only shows a file in its folder, which not every server can ask it to.
fn can_open(app: &App, target: &Target, editor: &Editor) -> bool {
    let reveals = || {
        let config = server::config(app, &target.environment);
        config.and_then(|it| it.get("shellRevealInFileManager")?.as_bool()) == Some(true)
    };
    target.kind == Kind::Folder || !editor.is_file_manager() || reveals()
}

/// Opens `target` in the editor picked last. False when that one cannot open it.
pub fn open_preferred(app: &mut App, tx: &mut Tx, target: &Target) -> bool {
    let editors = editors(app, &target.environment);
    let Some(editor) = preferred(app, &editors) else {
        let title = t(app, "No installed editors found", &[]);
        toast(app, tx, Toast::error(title));
        return true;
    };
    let can_open = can_open(app, target, editor);
    if can_open {
        open(app, tx, target, editor);
    }
    can_open
}

pub fn open(app: &mut App, tx: &mut Tx, target: &Target, editor: &'static Editor) {
    let environment = &target.environment;
    let failed = t3_prefs::t!(app, "Could not open in {editor}", editor = editor.name(app));
    if is_here(app, environment) {
        let how = launch(target, editor);
        app.call(environment, "shell.openInEditor", how, move |app, tx, result| match result {
            Ok(_) => tx.live_only(),
            Err(error) => toast(app, tx, Toast::error(failed).description(error.to_string())),
        });
        return;
    }
    let url = ssh_host(app, environment)
        .and_then(|(host, user)| remote_url(editor.remote, &host, user.as_deref(), target));
    match url {
        Some(url) => background(
            app,
            move || hand_over(&url),
            move |app, tx, done| match done {
                Ok(()) => tx.live_only(),
                Err(error) => toast(app, tx, Toast::error(failed).description(error.to_string())),
            },
        ),
        None => toast(app, tx, Toast::error(no_route(app, environment))),
    }
}

/// Gives an editor's link to the system. Rune itself opens only web and mail addresses.
fn hand_over(url: &str) -> std::io::Result<()> {
    let (program, before): (_, &[&str]) = match std::env::consts::OS {
        "macos" => ("/usr/bin/open", &[]),
        "windows" => ("rundll32.exe", &["url.dll,FileProtocolHandler"]),
        _ => ("xdg-open", &[]),
    };
    let done = Command::new(program).args(before).arg(url).status()?;
    if done.success() { Ok(()) } else { Err(std::io::Error::other(done.to_string())) }
}

fn launch(target: &Target, editor: &Editor) -> Value {
    let mut how = json!({ "cwd": target.path, "editor": editor.id, "position": {} });
    if let Kind::File { line } = target.kind {
        if editor.is_file_manager() {
            how["reveal"] = true.into();
        } else if let Some(line) = line {
            how["position"]["line"] = line.into();
        }
    }
    how
}

fn no_route(app: &App, environment: &str) -> String {
    let label = app.environments.get(environment).map(|it| it.label.clone());
    let label = label.unwrap_or_default();
    t3_prefs::t!(app, "No SSH route to {environment}", environment = label)
}

/// Where SSH reaches the server's machine: the way this app connects to it, or the one it names.
fn ssh_host(app: &App, environment: &str) -> Option<(String, Option<String>)> {
    if let Some(target) = ssh_target(app, environment) {
        let alias = target.alias.trim();
        let alias = if alias.is_empty() { target.hostname.as_str() } else { alias };
        let (user, host) = match alias.rsplit_once('@') {
            Some((user, host)) => (Some(user.to_owned()), host),
            None => (None, alias),
        };
        return Some((host.to_owned(), target.username.clone().or(user)));
    }
    let target = server::config(app, environment)?.get("remoteOpenTargets")?.get(0)?;
    let text = |name: &str| target[name].as_str().map(str::to_owned);
    Some((text("host")?, text("username").filter(|user| !user.is_empty())))
}

fn remote_url(remote: Remote, host: &str, user: Option<&str>, target: &Target) -> Option<String> {
    let path = target.path.replace('\\', "/");
    let encoded_path = |path: &str| {
        let path = path.strip_prefix('/').unwrap_or(path);
        format!("/{}", path.split('/').map(encoded).collect::<Vec<_>>().join("/"))
    };
    match remote {
        Remote::No => None,
        Remote::Zed => {
            // Zed roots Windows paths on the system drive.
            let path =
                path.strip_prefix("C:/").or_else(|| path.strip_prefix("c:/")).unwrap_or(&path);
            let at = user.map(|user| format!("{}@", encoded(user))).unwrap_or_default();
            Some(format!("zed://ssh/{at}{}{}", encoded(host), encoded_path(path)))
        }
        Remote::Code(scheme) => {
            let at = user.map(|user| format!("{user}@")).unwrap_or_default();
            let authority = if host.contains('+') || at.contains('+') {
                let named = match user {
                    Some(user) => json!({ "hostName": host, "user": user }),
                    None => json!({ "hostName": host }),
                };
                named.to_string().bytes().map(|byte| format!("{byte:02x}")).collect()
            } else {
                encoded(&format!("{at}{host}"))
            };
            // Without a place in it, a path is taken for a folder.
            let end = match target.kind {
                Kind::Folder => "?windowId=_blank".to_owned(),
                Kind::File { line } => format!(":{}:1", line.unwrap_or(1)),
            };
            let path = encoded_path(&path);
            Some(format!("{scheme}://vscode-remote/ssh-remote+{authority}{path}{end}"))
        }
        Remote::Gateway(product) => {
            let user = user.map(|user| format!("&u={}", encoded(user))).unwrap_or_default();
            Some(format!(
                "jetbrains://gateway/ssh/environment?h={}&launchIde=true&ideHint={product}\
                 &projectHint={}{user}",
                encoded(host),
                encoded(&path),
            ))
        }
    }
}

/// Percent-encodes one part of a URL.
fn encoded(part: &str) -> String {
    let plain =
        |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
    let encode = |byte: u8| {
        if plain(byte) { char::from(byte).to_string() } else { format!("%{byte:02X}") }
    };
    part.bytes().map(encode).collect()
}

/// The button that opens `target` in the preferred editor, with the menu to pick another.
pub fn control(app: &App, key: &str, target: &Target) -> El {
    let editors = editors(app, &target.environment);
    let preferred = preferred(app, &editors);
    let mark = match preferred {
        Some(editor) => editor.mark(app, 14.0),
        None => icon(Icon::SquareArrowOutUpRight, 14.0).color(app.colors.text_muted),
    };
    let blocked = preferred.is_none_or(|editor| !can_open(app, target, editor));
    let tip = match preferred {
        Some(_) if blocked => {
            t(app, "This machine cannot reveal files. Choose an editor instead.", &[])
        }
        Some(editor) => t3_prefs::t!(app, "Open in {editor}", editor = editor.name(app)),
        None => t(app, "No installed editors found", &[]),
    };
    let label = match target.kind {
        Kind::Folder => t_in(app, "verb, opens the project in the preferred editor", "Open", &[]),
        Kind::File { .. } => t(app, "Open file in preferred editor", &[]),
    };
    let quiet = |mark: Icon, label: String| {
        Button::icon(mark, label).kind(ButtonKind::GhostMuted).size(ButtonSize::Compact)
    };
    let opened = target.clone();
    let main = quiet(Icon::SquareArrowOutUpRight, label)
        .key("open-in")
        .lead_el(mark)
        .tooltip(tip)
        .disabled(blocked)
        .on_press(move |app, tx| {
            open_preferred(app, tx, &opened);
        });
    let main = if let Some(keys) = keys::label(app, COMMAND).filter(|_| !blocked) {
        main.shortcut(keys)
    } else {
        main
    }
    .build(app);
    let chevron = quiet(Icon::ChevronDown, t(app, "Choose editor", &[]))
        .lead_el(icon(Icon::ChevronDown, 12.0).color(app.colors.text_faint))
        .build(app)
        .w(16.0);
    let choose = t3_ui::menu(app, key, chevron, |menu| {
        fill(app, menu.placement(Placement::BottomEnd), target, false)
    });
    row().items_center().child(main).child(choose)
}

/// Lists the editors. Choosing one makes it the button's, and `opens` the target too where there
/// is no button to press next.
pub fn fill(app: &App, menu: Menu, target: &Target, opens: bool) -> Menu {
    let environment = &target.environment;
    let editors = editors(app, environment);
    let menu = menu.min_width(200.0);
    if editors.is_empty() {
        return menu.item(MenuItem::new(t(app, "No installed editors found", &[])).disabled(true));
    }
    let menu = match app.environments.get(environment) {
        Some(server) if !is_here(app, environment) => {
            menu.label(if ssh_host(app, environment).is_some() {
                t3_prefs::t!(
                    app,
                    "Opens over SSH. Needs your key on {environment}",
                    environment = server.label.clone()
                )
            } else {
                no_route(app, environment)
            })
        }
        _ => menu,
    };
    let favorite = preferred(app, &editors).map(|editor| editor.id);
    menu.items(editors.into_iter().map(|editor| {
        let target = target.clone();
        let item = MenuItem::new(editor.name(app)).key(editor.id).lead(editor.mark(app, 14.0));
        let item = if favorite == Some(editor.id) {
            item.shortcut(keys::label(app, COMMAND).unwrap_or_default())
        } else {
            item
        };
        item.on_select(move |app, tx| {
            ui_state::set(app, FAVORITE, &Value::from(editor.id));
            if opens {
                open(app, tx, &target, editor);
            }
            tx.animated();
        })
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(id: &str) -> &'static Editor {
        EDITORS.iter().find(|editor| editor.id == id).unwrap()
    }

    #[test]
    fn remote_folders_open_through_each_editors_own_link() {
        let url = |remote, user, path: &str| {
            let folder = Target::folder(&"away".into(), path.into());
            remote_url(remote, "box.ts.net", user, &folder)
        };
        assert_eq!(
            url(Remote::Code("cursor"), Some("me"), "/home/me/a b").unwrap(),
            "cursor://vscode-remote/ssh-remote+me%40box.ts.net/home/me/a%20b?windowId=_blank"
        );
        assert_eq!(
            url(Remote::Zed, Some("me"), "/srv/app").unwrap(),
            "zed://ssh/me@box.ts.net/srv/app"
        );
        assert_eq!(
            url(Remote::Zed, None, "C:\\work\\app").unwrap(),
            "zed://ssh/box.ts.net/work/app"
        );
        assert_eq!(
            url(Remote::Gateway("RR"), None, "/srv/app").unwrap(),
            "jetbrains://gateway/ssh/environment?h=box.ts.net&launchIde=true&ideHint=RR\
             &projectHint=%2Fsrv%2Fapp"
        );
        assert_eq!(url(Remote::No, None, "/srv"), None);
    }

    #[test]
    fn a_hostname_starting_with_a_loopback_name_is_still_remote() {
        assert!(is_loopback("http://localhost:3773"));
        assert!(is_loopback("http://[::1]:3773"));
        assert!(!is_loopback("http://127.0.0.10"));
        assert!(!is_loopback("https://localhost.example.com"));
    }

    #[test]
    fn paths_and_ssh_destination_parts_keep_their_boundaries() {
        let path = "/srv/a b/é#%?&'\".rs";
        let file = Target::file(&"away".into(), path.into(), None);
        assert_eq!(launch(&file, editor("vscode"))["cwd"], path);
        assert_eq!(
            remote_url(Remote::Zed, "box?x", Some("me@work"), &file).unwrap(),
            "zed://ssh/me%40work@box%3Fx/srv/a%20b/%C3%A9%23%25%3F%26%27%22.rs"
        );
        let url = remote_url(Remote::Code("vscode"), "box", Some("me+work"), &file).unwrap();
        let authority = url.split_once('+').unwrap().1.split_once('/').unwrap().0;
        assert!(authority.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert!(url.ends_with("/srv/a%20b/%C3%A9%23%25%3F%26%27%22.rs:1:1"));
    }

    #[test]
    fn a_file_opens_at_its_line_here_and_over_ssh() {
        let file = |line| Target::file(&"any".into(), "/srv/app/a.rs".into(), line);
        let url = |line| remote_url(Remote::Code("vscode"), "box", None, &file(line)).unwrap();
        assert_eq!(url(Some(20)), "vscode://vscode-remote/ssh-remote+box/srv/app/a.rs:20:1");
        assert!(url(None).ends_with("a.rs:1:1"));

        let how = launch(&file(Some(20)), editor("vscode"));
        assert_eq!(how["position"], json!({ "line": 20 }));
        assert!(how.get("reveal").is_none());
        let how = launch(&file(Some(20)), editor(FILES));
        assert_eq!((&how["position"], &how["reveal"]), (&json!({}), &json!(true)));
    }
}

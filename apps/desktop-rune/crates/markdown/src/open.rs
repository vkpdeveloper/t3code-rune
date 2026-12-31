//! What happens when something in a message is clicked.

use rune::{Cx, El, Mods, PointerButton, Tx, el};
use rune_kit::{ImageZoom, Preview};
use serde_json::json;
use t3_core::intent::{
    Navigate, OpenFileLink, OpenMedia, OpenPanel, OpenPicture, Panel, PanelRevision, PictureSource,
};
use t3_core::{App, Route, ThreadRef};
use t3_prefs::client::BrowserLinkTarget;
use t3_prefs::client::settings;
use t3_prefs::t;
use t3_ui::{Icon, Menu, MenuItem, Toast};

use crate::links::{self, Change, Target};
use crate::paths::{self, FileLink};
use crate::state::{LinkMenu, State, Viewer};
use crate::style;
use crate::view::Look;

const LINK_MENU: &str = "markdown-link";
/// How wide an enlarged diagram may spread before it is laid out in more rows.
const DIAGRAM_WIDTH: f32 = 1200.0;
const DIAGRAM_EDGE: f32 = 24.0;
/// What the preview keeps free above and below, for its bar.
const VIEWER_BAND: f32 = 44.0;

/// The folder a thread works in.
pub fn root(app: &App, thread: Option<&ThreadRef>) -> Option<String> {
    let thread = thread?;
    let store = app.try_get::<t3_store::Store>()?;
    let shown = store.thread(thread)?;
    shown.worktree_path.as_ref().map(|path| path.to_string()).or_else(|| {
        let project = store.project(&thread.environment, &shown.project_id)?;
        Some(project.workspace_root.to_string())
    })
}

pub fn follow(app: &mut App, tx: &mut Tx, look: &std::rc::Rc<Look>, href: &str) {
    let target = links::target(href);
    if let Target::File(file) | Target::NamedFile(file) = &target {
        let Some(thread) = look.thread.as_ref() else { return };
        if open_media(app, tx, thread, Some(&look.key), &file.path) {
            return;
        }
        let look = look.clone();
        let path = file.path.clone();
        return crate::with_linked_file(app, tx, thread, &path, move |app, tx| {
            dispatch(app, tx, &look, target);
        });
    }
    dispatch(app, tx, look, target);
}

fn dispatch(app: &mut App, tx: &mut Tx, look: &Look, target: Target) {
    let thread = look.thread.as_ref();
    match target {
        Target::File(file) | Target::NamedFile(file) => {
            let Some(thread) = thread else { return };
            let root = root(app, Some(thread));
            let path = paths::in_panel(&file.path, root.as_deref());
            if look.message {
                let (thread, line) = (thread.clone(), file.line);
                // `follow` has already left it out of the media viewer.
                app.emit(tx, OpenFileLink { thread, path, line, as_file: true });
            } else {
                show(app, tx, thread, Panel::File { path, line: file.line });
            }
        }
        Target::Thread(target) => open_thread(app, tx, thread, target),
        Target::Image(source) => enlarge(app, tx, look, &source, ""),
        Target::Fragment(name) => tx.scroll_into_view(place(&look.key, &name)),
        Target::Web(url) => web(app, tx, thread, Some(&look.key), &url),
    }
}

/// Shows a picture or video file over the window, wherever it is on the thread's machine. False
/// leaves the click to whoever asked: the path is neither, or a modifier or the middle button was
/// held. `message` is the key of the message the link is in.
pub fn open_media(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    message: Option<&str>,
    path: &str,
) -> bool {
    if external_click(tx) {
        return false;
    }
    let found = media_file(path, root(app, Some(thread)).as_deref());
    let Some((from, video)) = found else { return false };
    let message = message.map(str::to_owned);
    app.emit(tx, OpenMedia { thread: Some(thread.clone()), message, from, video });
    true
}

/// The picture or video a path leads to on the thread's machine, and whether it is a video.
pub fn media_file(path: &str, root: Option<&str>) -> Option<(PictureSource, bool)> {
    let full = paths::join(root?, path);
    let video = links::is_video(path);
    let shown = (video || links::is_image(path)) && paths::is_absolute(&full);
    let relative = !paths::is_absolute(path);
    shown.then_some((PictureSource::Host { path: full, relative }, video))
}

/// The video a web address leads to, when this machine can reach it.
pub fn web_video(app: &App, thread: Option<&ThreadRef>, url: &str) -> Option<PictureSource> {
    let is_reachable =
        thread.is_none_or(|thread| !t3_port_forward::needs_forward(app, &thread.environment, url));
    (links::is_video_file(url) && is_reachable).then(|| PictureSource::Direct(url.to_owned()))
}

fn external_click(tx: &Tx) -> bool {
    tx.mods() != Mods::NONE || tx.button() == PointerButton::Middle
}

pub fn open_thread(app: &mut App, tx: &mut Tx, source: Option<&ThreadRef>, target: ThreadRef) {
    if let Some(request) = source.and_then(|parent| {
        t3_prefs::server::LinkedThreadRequest::new(app, &parent.environment, &target)
    }) {
        app.emit(tx, request);
    } else {
        app.emit(tx, Navigate(Route::Thread(target)));
    }
}

/// Opens a web address. `message` is the key of the message the link is in.
pub fn web(
    app: &mut App,
    tx: &mut Tx,
    thread: Option<&ThreadRef>,
    message: Option<&str>,
    url: &str,
) {
    PanelRevision::advance(app);
    if !external_click(tx)
        && let Some(from) = web_video(app, thread, url)
    {
        let (thread, message) = (thread.cloned(), message.map(str::to_owned));
        return app.emit(tx, OpenMedia { thread, message, from, video: true });
    }
    let Some(thread) = thread else {
        if tx.mods() == rune::Mods::NONE
            && tx.button() != rune::PointerButton::Middle
            && settings(app).pull_request_links_open_in_app
            && let Some(&crate::PullRequestPage(open)) = app.try_get()
            && open(app, tx, url)
        {
            return;
        }
        return t3_ui::open_link(app, tx, url);
    };
    if let Some(panel) = links::workflow_run(url) {
        return show(app, tx, thread, panel);
    }
    if external_click(tx) {
        return t3_port_forward::open_link(app, tx, &thread.environment, url);
    }
    let commit = commit_sha(app, thread, url);
    if settings(app).pull_request_links_open_in_app
        && let Some(sha) = commit
        && let Some(cwd) = root(app, Some(thread))
        && app.environments.contains_key(&thread.environment)
    {
        let revision = PanelRevision::current(app);
        let input = json!({
            "cwd": cwd, "commitSha": sha, "metadataOnly": true,
            "ignoreWhitespace": settings(app).diff_ignore_whitespace,
        });
        let owner = thread.clone();
        let url = url.to_owned();
        return app.call(
            &thread.environment,
            "review.getDiffPreview",
            input,
            move |app, tx, reply| {
                if revision != PanelRevision::current(app)
                    || root(app, Some(&owner)) != Some(cwd)
                    || commit_sha(app, &owner, &url).as_ref() != Some(&sha)
                {
                    return;
                }
                let found = reply.ok().is_some_and(|preview| {
                    preview["sources"].as_array().is_some_and(|sources| {
                        sources
                            .iter()
                            .any(|source| source["kind"] == "commit" && source["headRef"] == sha)
                    })
                });
                if found {
                    show(app, tx, &owner, Panel::Commit(sha.into()));
                } else {
                    let title = t(app, "This commit is unavailable in the thread's workspace", &[]);
                    t3_ui::toast(app, tx, Toast::info(title));
                    open_web(app, tx, &owner, &url);
                }
            },
        );
    }
    open_web(app, tx, thread, url);
}

fn commit_sha(app: &App, thread: &ThreadRef, url: &str) -> Option<String> {
    let store = app.try_get::<t3_store::Store>()?;
    let project = store.project(&thread.environment, &store.thread(thread)?.project_id)?;
    project.repository_identity.as_ref()?.commit_sha(url)
}

fn open_web(app: &mut App, tx: &mut Tx, thread: &ThreadRef, url: &str) {
    let environment = thread.environment.clone();
    match links::change(url).filter(|_| settings(app).pull_request_links_open_in_app) {
        Some(Change::PullRequest) => {
            show(app, tx, thread, Panel::PullRequest { environment, url: url.to_owned() });
        }
        Some(Change::Issue) => {
            show(app, tx, thread, Panel::Issue { environment, url: url.to_owned() });
        }
        None if in_app(url) && settings(app).browser_link_target == BrowserLinkTarget::App => {
            show(app, tx, thread, Panel::Browser { url: Some(url.to_owned()) });
        }
        None => t3_port_forward::open_link(app, tx, &environment, url),
    }
}

/// Opens what `#12` names. GitHub writes pull requests as issues too, so its server says which.
pub fn reference(app: &mut App, tx: &mut Tx, thread: Option<&ThreadRef>, url: &str) {
    if external_click(tx) {
        return web(app, tx, thread, None, url);
    }
    let asked = thread.filter(|_| settings(app).pull_request_links_open_in_app).and_then(|it| {
        let project = app.try_get::<t3_store::Store>()?.thread(it)?.project_id.clone();
        let (host, repository, number) = links::bare_issue(url)?;
        let which = json!({
            "projectId": project, "host": host, "repository": repository, "number": number,
        });
        Some((it.clone(), which))
    });
    let Some((thread, which)) = asked else { return web(app, tx, thread, None, url) };
    let url = url.to_owned();
    let environment = thread.environment.clone();
    app.call(&environment, "pullRequests.preview", which, move |app, tx, reply| {
        let found = reply.ok().and_then(|found| Some(found.get("url")?.as_str()?.to_owned()));
        web(app, tx, Some(&thread), None, &found.unwrap_or(url));
    });
}

fn in_app(url: &str) -> bool {
    links::web_host(url).is_some()
}

fn show(app: &mut App, tx: &mut Tx, thread: &ThreadRef, panel: Panel) {
    app.emit(tx, OpenPanel { thread: thread.clone(), panel });
}

/// The key of a heading or footnote a link in message `key` can point at.
pub fn place(key: &str, name: &str) -> String {
    format!("{key}#{}", name.to_lowercase())
}

pub fn picture_name(from: &PictureSource, alt: &str) -> String {
    let file = from.file_name();
    if file.is_empty() { alt.to_owned() } else { file }
}

pub fn enlarge(app: &mut App, tx: &mut Tx, look: &Look, source: &str, alt: &str) {
    let thread = look.thread.as_ref();
    let key = look.picture_key(source);
    let Some(image) = look.media.get(&key) else {
        return;
    };
    let Some(from) = links::image_source(source, root(app, thread).as_deref()) else { return };
    let (name, message) = (picture_name(&from, alt), look.key.to_string());
    let picture = OpenPicture { thread: thread.cloned(), message, name, from, image };
    if let Some((environment, resource)) = look.media.upload(&key) {
        app.emit(tx, crate::OpenUpload { picture, environment, resource });
    } else {
        app.emit(tx, picture);
    }
}

pub fn enlarge_diagram(app: &mut App, diagram: String) {
    app.get_mut::<State>().viewer = Some(Viewer { zoom: ImageZoom::new(), diagram });
}

pub fn link_menu(
    app: &mut App,
    tx: &mut Tx,
    thread: Option<&ThreadRef>,
    key: &str,
    href: &str,
    point: [f32; 2],
) {
    if matches!(links::target(href), Target::Fragment(_) | Target::Image(_) | Target::Thread(_)) {
        return;
    }
    app.get_mut::<State>().menu =
        Some(LinkMenu { key: key.into(), href: href.to_owned(), thread: thread.cloned() });
    t3_ui::open_menu_at(app, tx, LINK_MENU, point);
}

fn fill(app: &App, open: &LinkMenu, menu: Menu) -> Menu {
    let thread = open.thread.clone();
    match links::target(&open.href) {
        Target::File(file) | Target::NamedFile(file) => file_items(app, thread, file, menu),
        Target::Web(url) => web_items(app, thread, &open.key, url, menu),
        _ => menu,
    }
}

/// Adds file actions supplied by the file preview, which itself renders Markdown.
pub struct FileMenu(pub fn(&App, &ThreadRef, &str, Option<u32>, t3_ui::Menu) -> t3_ui::Menu);

fn file_items(app: &App, thread: Option<ThreadRef>, file: FileLink, menu: Menu) -> Menu {
    let root = root(app, thread.as_ref());
    let relative = paths::relative_to(&file.path, root.as_deref()).to_owned();
    let full = match &root {
        Some(root) if !paths::is_absolute(&file.path) => paths::join(root, &file.path),
        _ => file.path,
    };
    let reveal = full.clone();
    let menu = match (thread, app.try_get::<FileMenu>()) {
        (Some(thread), Some(actions)) => (actions.0)(app, &thread, &relative, file.line, menu),
        (Some(thread), None) if paths::is_absolute(&full) => menu
            .item(
                MenuItem::new(t!(app, "Reveal in file manager"))
                    .icon(Icon::FolderOpen)
                    .on_select(move |app, _| reveal_file(app, &thread, &reveal)),
            )
            .separator(),
        _ => menu,
    };
    let copy = |label: String, path: String| {
        MenuItem::new(label).icon(Icon::Copy).on_select(move |_, tx| t3_ui::copy(tx, path.clone()))
    };
    menu.item(copy(t!(app, "Copy relative path"), relative))
        .item(copy(t!(app, "Copy full path"), full))
}

/// Shows a file by its full path, wherever it is on the thread's machine.
pub fn reveal_file(app: &App, thread: &ThreadRef, path: &str) {
    let how = json!({ "cwd": path, "editor": "file-manager", "position": {}, "reveal": true });
    let failed = t!(app, "Unable to reveal file");
    app.call(&thread.environment, "shell.openInEditor", how, move |app, tx, reply| match reply {
        Ok(_) => tx.live_only(),
        Err(error) => {
            t3_ui::toast(app, tx, Toast::error(failed).description(error.to_string()));
        }
    });
}

fn web_items(app: &App, thread: Option<ThreadRef>, key: &str, url: String, menu: Menu) -> Menu {
    let menu = menu.maybe(thread.as_ref().and_then(|thread| {
        let item = app.try_get::<crate::PullRequestMenuItem>()?;
        (item.0)(app, thread, key, &url)
    }));
    let environment = thread.as_ref().map(|thread| thread.environment.clone());
    let menu = match thread.filter(|_| in_app(&url)) {
        Some(thread) => {
            let url = url.clone();
            menu.item(
                MenuItem::new(t!(app, "Open in integrated browser")).icon(Icon::Globe).on_select(
                    move |app, tx| {
                        show(app, tx, &thread, Panel::Browser { url: Some(url.clone()) });
                    },
                ),
            )
        }
        None => menu,
    };
    let outside = url.clone();
    menu.item(MenuItem::new(t!(app, "Open in system browser")).icon(Icon::ExternalLink).on_select(
        move |app, tx| match &environment {
            Some(environment) => t3_port_forward::open_link(app, tx, environment, &outside),
            None => t3_ui::open_link(app, tx, &outside),
        },
    ))
    .item(
        MenuItem::new(t!(app, "Copy Link"))
            .icon(Icon::Copy)
            .on_select(move |_, tx| t3_ui::copy(tx, url.clone())),
    )
}

/// Menus and the enlarged diagram, which any message can open.
pub fn overlay(app: &App, cx: &mut Cx<App>) -> El {
    crate::preview::draw(app);
    let state = app.get::<State>();
    let mut layer = el().absolute(0.0, 0.0);
    if let Some(open) = &state.menu {
        layer =
            layer.child(t3_ui::context_menu(app, LINK_MENU, el(), |menu| fill(app, open, menu)));
    }
    if let Some(open) = &state.table {
        layer = layer.child(crate::table::menu(app, cx, open));
    }
    if let Some(shot) = &state.picture {
        layer = layer.child(crate::picture::draw(app, shot));
    }
    if let Some(viewer) = &state.viewer
        && let Some(preview) = preview(app, cx, viewer)
    {
        app.popups(|popups| popups.push(preview));
    }
    layer
}

fn zoom(app: &mut App) -> &mut ImageZoom {
    let state = app.get_mut::<State>();
    match &mut state.viewer {
        Some(viewer) => &mut viewer.zoom,
        None => &mut state.spare,
    }
}

fn preview(app: &App, cx: &mut Cx<App>, viewer: &Viewer) -> Option<El> {
    let style = style::style(app, style::BODY, app.colors.text_prose);
    let drawing = rune_kit::mermaid::drawing(&viewer.diagram, &style, DIAGRAM_WIDTH)?;
    let [w, h] = drawing.size;
    let size = [w + 2.0 * DIAGRAM_EDGE, h + 2.0 * DIAGRAM_EDGE];
    // The preview measures later in this call, too late to scale the drawing by.
    let window = viewer.zoom.measured_size().unwrap_or_default();
    let (_, fitted) = viewer.zoom.measure(window, size, VIEWER_BAND);
    let scale = fitted[0] / size[0] * viewer.zoom.scale();
    let edge = DIAGRAM_EDGE * scale;
    let inner = el().absolute(edge, edge).size(w, h).scale(scale).origin(0.0, 0.0);
    let card = el().radius(12.0).fill(style::code_fill(&app.colors));
    let content = card.child(inner.child(drawing.el));
    if viewer.zoom.gliding()
        && let Some(handle) = &app.handle
    {
        handle.update(|app: &mut App, tx: &mut Tx| {
            zoom(app).poll(tx.clock(), tx);
        });
    }
    let preview = Preview::new(zoom, size, content)
        .on_close(|app: &mut App, _| app.get_mut::<State>().viewer = None)
        .label(t!(app, "Mermaid diagram"))
        .labels(t!(app, "Zoom out"), t!(app, "Fit image"), t!(app, "Zoom in"), t!(app, "Close"))
        .bar_fill(app.colors.overlay)
        .build_auto(&viewer.zoom, &app.kit, cx.is_reduced_motion());
    // The preview fills whatever holds it, and the popup layer has no size of its own.
    let window = el().key("markdown-viewer").pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0));
    Some(window.fill(app.kit.c.scrim).transition(rune::Transition::opacity()).child(preview))
}

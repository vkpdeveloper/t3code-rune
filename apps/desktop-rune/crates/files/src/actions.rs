//! What can be done with files, from the menu, the keyboard or a drag.

use std::path::{Path as DiskPath, PathBuf};
use std::time::Duration;

use rune::{DragItem, TextEdit, Tx};
use serde_json::{Value, json};
use t3_core::intent::{InsertText, OpenPanel, Panel};
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_ui::{Confirm, Toast, confirm, copy, dismiss_toast, toast};

use crate::load::{background, reread};
use crate::state::{Browser, Land, Name, Naming, Root, browser, browser_mut, rebuild, reveal};
use crate::tree::{Kind, Path, Row};
use crate::{disk, path};

pub fn open_file(app: &mut App, tx: &mut Tx, thread: &ThreadRef, file: &str) {
    let panel = Panel::File { path: path::unambiguous(file), line: None };
    app.emit(tx, OpenPanel { thread: thread.clone(), panel });
}

/// Opens an entry in the app its kind belongs to.
pub fn open_outside(app: &App, root: &Root, target: &str) {
    let failed = t!(app, "Could not open file");
    launch(app, root, target, json!({ "editor": "file-manager", "position": {} }), failed);
}

pub fn reveal_in_file_manager(app: &App, root: &Root, target: &str) {
    let failed = t!(app, "Unable to reveal file");
    let how = json!({ "editor": "file-manager", "position": {}, "reveal": true });
    launch(app, root, target, how, failed);
}

fn launch(app: &App, root: &Root, target: &str, mut how: Value, failed: String) {
    how["cwd"] = path::absolute(&root.cwd, target).into();
    app.call(&root.environment, "shell.openInEditor", how, move |app, tx, result| match result {
        Ok(_) => tx.live_only(),
        Err(error) => toast(app, tx, Toast::error(failed).description(error.to_string())),
    });
}

pub fn copy_paths(tx: &mut Tx, root: &Root, paths: &[Path]) {
    let full: Vec<String> = paths.iter().map(|path| path::absolute(&root.cwd, path)).collect();
    copy(tx, full.join("\n"));
}

pub fn copy_mentions(tx: &mut Tx, paths: &[Path]) {
    copy(tx, mentions(paths));
}

pub fn mentions(paths: &[Path]) -> String {
    let mentions: Vec<String> = paths.iter().map(|path| path::mention(path)).collect();
    mentions.join(" ")
}

pub fn add_to_chat(app: &mut App, tx: &mut Tx, thread: &ThreadRef, paths: &[Path]) {
    let text = format!("{} ", mentions(paths));
    app.emit(tx, InsertText { thread: thread.clone(), text });
}

/// Ask once for a destination, even when the selection spans several folders.
pub fn download(app: &App, tx: &mut Tx, root: &Root, files: Vec<Path>) {
    let title = t!(app, "Download");
    let root = root.clone();
    let [file] = files.as_slice() else {
        t3_ui::choose_folder(tx, &title, move |app, folder, tx| {
            let key = format!("download:{}", t3_store::new_id());
            let label = t!(app, "Downloading {count} files…", count = files.len());
            toast(app, tx, Toast::loading(label).key(&key));
            let batch = Batch { root, folder, key, files: files.into_iter(), failed: Vec::new() };
            batch.next(app, tx);
        });
        return;
    };
    download_file(app, tx, &root, &path::unambiguous(file));
}

/// Asks where to save one file. `~/` in `file` is the home folder of the machine it is on.
pub fn download_file(app: &App, tx: &mut Tx, root: &Root, file: &str) {
    let (root, file) = (root.clone(), file.to_owned());
    let name = rune::drag_out::promise::sanitize_promise_name(&file);
    t3_ui::choose_save_path(tx, &t!(app, "Download"), &name, move |app, to, tx| {
        let key = format!("download:{}", to.display());
        let waiting = Toast::loading(t!(app, "Downloading file\u{2026}")).key(&key);
        toast(app, tx, waiting.description(path::name(&file)));
        save(app, &root, &file, to, Destination::SaveDialog, move |app, tx, saved| match saved {
            Ok(()) => dismiss_toast(app, tx, &key),
            Err(error) => {
                let failed = Toast::error(t!(app, "Could not download file"));
                toast(app, tx, failed.key(&key).description(error));
            }
        });
    });
}

struct Batch {
    root: Root,
    folder: PathBuf,
    key: String,
    files: std::vec::IntoIter<Path>,
    failed: Vec<Path>,
}

impl Batch {
    // One at a time so large selections don't start hundreds of transfers at once.
    fn next(mut self, app: &mut App, tx: &mut Tx) {
        let Some(file) = self.files.next() else {
            if self.failed.is_empty() {
                dismiss_toast(app, tx, &self.key);
            } else {
                let mut names = self
                    .failed
                    .iter()
                    .take(3)
                    .map(|p| path::name(p))
                    .collect::<Vec<_>>()
                    .join(", ");
                if self.failed.len() > 3 {
                    names.push('…');
                }
                let label = t!(app, "Could not download {name}", name = names);
                toast(app, tx, Toast::error(label).key(&self.key));
            }
            return;
        };
        let target = Destination::Folder(file.clone());
        let root = self.root.clone();
        let path = path::unambiguous(&file);
        save(app, &root, &path, self.folder.clone(), target, move |app, tx, result| {
            if result.is_err() {
                self.failed.push(file);
            }
            self.next(app, tx);
        });
    }
}

enum Destination {
    SaveDialog,
    Folder(Path),
    Drop,
}

/// Fetches a file from the server and writes it to `to`.
fn save(
    app: &mut App,
    root: &Root,
    file: &str,
    to: PathBuf,
    destination: Destination,
    done: impl FnOnce(&mut App, &mut Tx, Result<(), String>) + Send + 'static,
) {
    let download = transfer(app, root, file, destination);
    background(app, move || download(&to).map_err(|e| e.to_string()), done);
}

/// Pin the RPC connection and HTTP base together at the start of a copy or drag.
/// The native drop worker must not wait for an update from the UI's drag loop.
fn transfer(
    app: &App,
    root: &Root,
    file: &str,
    destination: Destination,
) -> impl FnOnce(&DiskPath) -> std::io::Result<()> + use<> {
    let server = app
        .environments
        .get(&root.environment)
        .map(|e| (e.client.clone(), e.http_base.trim_end_matches('/').to_owned()));
    let payload = json!({ "resource": {
        "_tag": "draft-workspace-file",
        "cwd": root.cwd,
        "path": file,
        "disposition": "attachment",
    } });
    let ui = std::thread::current().id();
    move |to| {
        // A synchronous drop target can request contents on the UI thread.
        if std::thread::current().id() == ui {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        let (client, base) = server.ok_or(std::io::ErrorKind::NotConnected)?;
        let (send, receive) = std::sync::mpsc::channel();
        client.call("assets.createUrl", payload, move |reply| {
            let _ = send.send(reply);
        });
        let reply = receive
            .recv_timeout(Duration::from_secs(30))
            .map_err(std::io::Error::other)?
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        let path = reply["relativeUrl"]
            .as_str()
            .filter(|path| path.starts_with('/'))
            .ok_or_else(|| std::io::Error::other("The server sent no address."))?;
        fetch(&(base + path), to, destination).map_err(std::io::Error::other)
    }
}

/// `paths` for another app to take. Files on another machine are fetched once they are dropped.
pub fn carry(app: &App, browser: &Browser, paths: &[Path]) -> Option<DragItem> {
    if browser.local {
        let files = paths.iter().map(|path| on_disk(&browser.root, path));
        return Some(files.fold(DragItem::new(), |item, file| item.file(file)));
    }
    let is_file = |path: &&Path| {
        browser.rows.iter().any(|row| row.path == **path && matches!(row.kind, Kind::File))
    };
    let mut files = paths.iter().filter(is_file).peekable();
    files.peek()?;
    Some(files.fold(DragItem::new(), |item, file| {
        let path = path::unambiguous(file);
        item.promise(file, transfer(app, &browser.root, &path, Destination::Drop))
    }))
}

/// A chat link can name a file outside the project. Let the server check access
/// even on this computer rather than handing another app an unchecked local path.
pub fn drag_file(app: &App, thread: &ThreadRef, path: &str) -> Option<DragItem> {
    let (root, _) = crate::state::root_of(app, thread)?;
    let write = transfer(app, &root, path, Destination::Drop);
    Some(DragItem::new().promise(path, write))
}

pub fn copy_file(app: &mut App, tx: &mut Tx, thread: &ThreadRef, path: &str) {
    let Some((root, _)) = crate::state::root_of(app, thread) else { return };
    let copy = crate::clipboard::FileCopy::begin(app, tx);
    let write = transfer(app, &root, path, Destination::Drop);
    let name = path.to_owned();
    let work = move || crate::clipboard::stage(&name, write).map_err(|e| e.to_string());
    background(app, work, move |app, tx, result| copy.finish(app, tx, result));
}

/// Shows the selected files in the system's previewer, which only macOS has.
pub fn quick_look(app: &App, tx: &mut Tx, root: &Root, file: &str) -> bool {
    let local = browser(app, root).is_some_and(|browser| browser.local);
    local && tx.quick_look_path(on_disk(root, file)).is_ok()
}

/// Writes beside the target first, so a download that breaks off leaves nothing half done.
fn fetch(
    link: &str,
    to: &DiskPath,
    destination: Destination,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut reply = ureq::get(link)
        .config()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .build()
        .call()?;
    if !reply.status().is_success()
        || reply.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|v| {
            v.split(';').next().is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/html"))
        })
    {
        return Err("The server did not return a file.".into());
    }
    Ok(write_download(&mut reply.body_mut().as_reader(), to, destination)?)
}

fn write_download(
    input: &mut impl std::io::Read,
    to: &DiskPath,
    destination: Destination,
) -> std::io::Result<()> {
    let scratch = format!(".{}.part", t3_store::new_id());
    let part = if matches!(destination, Destination::Folder(_)) {
        to.join(scratch)
    } else {
        to.with_file_name(scratch)
    };
    let mut file = std::fs::File::create_new(&part)?;
    let written = std::io::copy(input, &mut file);
    drop(file);
    let result = written.and_then(|_| match &destination {
        Destination::SaveDialog => std::fs::rename(&part, to),
        Destination::Drop => publish(&part, to),
        Destination::Folder(path) => {
            let name = path::name(path);
            if let Some(reason) = disk::name_problem(name, false) {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, reason));
            }
            let name = rune::drag_out::promise::sanitize_promise_name(name);
            loop {
                let target = disk::free_name(to, &name, false);
                match publish(&part, &target) {
                    Err(error)
                        if error.kind() == std::io::ErrorKind::AlreadyExists
                            && target.symlink_metadata().is_ok() =>
                    {
                        continue;
                    }
                    result => break result,
                }
            }
        }
    });
    if result.is_err() || !matches!(destination, Destination::SaveDialog) {
        let _ = std::fs::remove_file(&part);
    }
    result
}

/// Publish the finished file without ever renaming over an existing entry.
/// On volumes without hard links, write only through a newly created handle.
fn publish(part: &DiskPath, to: &DiskPath) -> std::io::Result<()> {
    match std::fs::hard_link(part, to) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Err(error),
        Err(_) => {}
    }
    let mut source = std::fs::File::open(part)?;
    let mut target = std::fs::File::create_new(to)?;
    let written = std::io::copy(&mut source, &mut target);
    drop(target);
    written.map(drop).inspect_err(|_| {
        let _ = std::fs::remove_file(to);
    })
}

/// Where an entry is on this machine.
pub fn on_disk(root: &Root, entry: &str) -> PathBuf {
    let base = PathBuf::from(&*root.cwd);
    if entry.is_empty() { base } else { base.join(entry) }
}

/// Changes files off the UI thread, reads `folders` again, and says what went wrong if anything.
fn change<T: Send + 'static>(
    app: &App,
    root: &Root,
    folders: Vec<Path>,
    failed: String,
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
    then: impl FnOnce(&mut App, &mut Tx, &Root, T) + Send + 'static,
) {
    let root = root.clone();
    background(app, work, move |app, tx, result| {
        reread(app, &root, folders);
        match result {
            Ok(made) => then(app, tx, &root, made),
            Err(error) => toast(app, tx, Toast::error(failed).description(error.to_string())),
        }
    });
}

fn parents(paths: &[Path]) -> Vec<Path> {
    let mut parents: Vec<Path> = paths.iter().map(|entry| path::parent(entry).into()).collect();
    parents.sort_unstable();
    parents.dedup();
    parents
}

fn relative(root: &Root, full: &DiskPath) -> Option<String> {
    let inside = full.strip_prefix(&*root.cwd).ok()?;
    Some(inside.to_string_lossy().replace('\\', "/"))
}

pub fn duplicate(app: &App, root: &Root, paths: &[Path]) {
    let from: Vec<PathBuf> = paths.iter().map(|entry| on_disk(root, entry)).collect();
    let work = move || from.iter().map(|from| disk::duplicate(from)).collect::<Result<Vec<_>, _>>();
    let failed = t!(app, "Could not duplicate");
    change(app, root, parents(paths), failed, work, reveal_made);
}

/// Copies files from anywhere on this machine into a folder of the workspace.
pub fn upload(app: &App, root: &Root, from: Vec<PathBuf>, folder: &str) {
    let to = on_disk(root, folder);
    let failed = t!(app, "Could not upload");
    let work = move || disk::copy_into(&from, &to);
    change(app, root, vec![folder.into()], failed, work, reveal_made);
}

fn reveal_made(app: &mut App, tx: &mut Tx, root: &Root, made: Vec<PathBuf>) {
    if let Some(entry) = made.first().and_then(|full| relative(root, full)) {
        reveal(app, tx, root, &entry);
    }
}

pub fn choose_upload(app: &App, tx: &mut Tx, root: &Root, folder: Path) {
    let root = root.clone();
    t3_ui::choose_files(tx, &t!(app, "Upload files"), &[], move |app, from, tx| {
        upload(app, &root, from, &folder);
        tx.live_only();
    });
}

/// Whether `paths` can go into `folder`: not into themselves, and not where they already are.
pub fn can_move(paths: &[Path], folder: &str) -> bool {
    !paths.iter().any(|entry| path::is_within(folder, entry))
        && paths.iter().any(|entry| path::parent(entry) != folder)
}

pub fn move_into(app: &App, root: &Root, paths: &[Path], folder: &str) {
    let going: Vec<Path> =
        paths.iter().filter(|entry| path::parent(entry) != folder).cloned().collect();
    let from: Vec<PathBuf> = going.iter().map(|entry| on_disk(root, entry)).collect();
    let to = on_disk(root, folder);
    let first = going.first().map(|entry| path::join(folder, path::name(entry)));
    let mut folders = parents(&going);
    folders.push(folder.into());
    let failed = t!(app, "Could not move");
    let work = move || disk::move_into(&from, &to);
    change(app, root, folders, failed, work, move |app, tx, root, ()| {
        if let Some(entry) = first {
            reveal(app, tx, root, &entry);
        }
    });
}

pub fn delete(app: &mut App, tx: &mut Tx, root: &Root, paths: Vec<Path>) {
    let title = match &*paths {
        [] => return,
        [one] => t!(app, "Delete {name}?", name = path::name(one)),
        many => t!(app, "Delete {count} items?", count = many.len()),
    };
    let root = root.clone();
    let question = Confirm::new(title)
        .body(t!(app, "You can restore it from the trash."))
        .action(t!(app, "Delete"))
        .danger()
        .on_confirm(move |app, _| {
            let from: Vec<PathBuf> = paths.iter().map(|entry| on_disk(&root, entry)).collect();
            let failed = t!(app, "Could not delete");
            change(
                app,
                &root,
                parents(&paths),
                failed,
                move || disk::discard(&from),
                |_, _, _, ()| {},
            );
        });
    confirm(app, tx, question);
}

/// The key of the field a name is typed in.
pub const NAME_FIELD: &str = "files-name";

pub fn start_rename(app: &mut App, tx: &mut Tx, root: &Root, row: &Row) {
    let name = path::name(&row.path);
    let stem = if row.is_folder() { name } else { disk::split_extension(name).0 };
    let mut edit = TextEdit::new(name);
    edit.set_selection(0, stem.len());
    start_naming(app, tx, root, Name::Existing(row.path.clone()), edit);
}

pub fn start_new(app: &mut App, tx: &mut Tx, root: &Root, parent: Path, folder: bool) {
    if !parent.is_empty() {
        crate::state::set_open(app, tx, root, &parent, true);
    }
    start_naming(app, tx, root, Name::New { parent, folder }, TextEdit::default());
}

fn start_naming(app: &mut App, tx: &mut Tx, root: &Root, name: Name, edit: TextEdit) {
    let Some(browser) = browser_mut(app, root) else { return };
    browser.naming = Some(Naming { name, edit, error: None, saving: false });
    rebuild(app, tx, root, Land::Glide);
    tx.animated();
    tx.focus_when_shown(NAME_FIELD, false);
}

pub fn cancel_naming(app: &mut App, tx: &mut Tx, root: &Root) {
    if browser_mut(app, root).and_then(|browser| browser.naming.take()).is_some() {
        rebuild(app, tx, root, Land::Glide);
        tx.focus(crate::view::TREE, false);
    }
}

/// The field lost the keyboard: what was typed counts, and nothing typed means never mind.
pub fn leave_naming(app: &mut App, tx: &mut Tx, root: &Root) {
    let naming = browser(app, root).and_then(|browser| browser.naming.as_ref());
    match naming {
        Some(naming) if naming.edit.text.trim().is_empty() || naming.error.is_some() => {
            cancel_naming(app, tx, root);
        }
        Some(_) => finish_naming(app, tx, root),
        None => {}
    }
}

/// Makes or renames what is being named. The field stays, with the reason, when that fails.
pub fn finish_naming(app: &mut App, tx: &mut Tx, root: &Root) {
    let Some(browser) = browser_mut(app, root) else { return };
    let Some(naming) = browser.naming.as_mut().filter(|naming| !naming.saving) else { return };
    let typed = naming.edit.text.trim().to_owned();
    let is_new = matches!(naming.name, Name::New { .. });
    if let Some(problem) = disk::name_problem(&typed, is_new) {
        let problem = t(app, problem, &[]);
        return fail_naming(app, tx, root, problem);
    }
    let (target, parent) = match &naming.name {
        Name::Existing(from) if path::name(from) == typed => return cancel_naming(app, tx, root),
        Name::Existing(from) => (path::join(path::parent(from), &typed), path::parent(from).into()),
        Name::New { parent, .. } => (path::join(parent, &typed), parent.clone()),
    };
    naming.saving = true;
    naming.error = None;
    let to = on_disk(root, &target);
    let work: Box<dyn FnOnce() -> std::io::Result<()> + Send> = match &naming.name {
        Name::Existing(from) => {
            let from = on_disk(root, from);
            Box::new(move || disk::rename(&from, &to))
        }
        Name::New { folder, .. } if browser.local => {
            let folder = *folder;
            Box::new(move || disk::create(&to, folder))
        }
        Name::New { .. } => return create_on_server(app, root, target, parent),
    };
    let root = root.clone();
    background(app, work, move |app, tx, result| {
        named(app, tx, &root, &target, parent, result.map_err(|error| error.to_string()));
    });
}

/// Makes an empty file through the server, which writes over what is there. So the folder is read
/// first, and a name it has, or may have left out, is refused.
fn create_on_server(app: &App, root: &Root, target: String, parent: Path) {
    let folder = path::parent(&target).to_owned();
    let payload = json!({ "cwd": root.cwd, "directoryPath": folder });
    let to = root.clone();
    app.call(&root.environment, "projects.listEntries", payload, move |app, tx, result| {
        let partial = |reply: &Value| reply.get("truncated").and_then(Value::as_bool) == Some(true);
        let has = |reply: &Value| {
            let entries = reply.get("entries").and_then(Value::as_array);
            let mut paths = entries.into_iter().flatten().filter_map(|e| e.get("path")?.as_str());
            paths.any(|path| path.eq_ignore_ascii_case(&target))
        };
        let clear = match &result {
            Ok(reply) if has(reply) || partial(reply) => {
                Err(t!(app, "{name} already exists.", name = path::name(&target)))
            }
            // A folder that is not there yet is made along with the file.
            Err(t3_core::RpcError::Disconnected(why)) => Err(why.clone()),
            _ => Ok(()),
        };
        if clear.is_err() {
            return named(app, tx, &to, &target, parent, clear);
        }
        tx.live_only();
        let payload = json!({ "cwd": to.cwd, "relativePath": target, "contents": "" });
        let environment = to.environment.clone();
        app.call(&environment, "projects.writeFile", payload, move |app, tx, result| {
            let result = result.map(drop).map_err(|error| error.to_string());
            named(app, tx, &to, &target, parent, result);
        });
    });
}

fn named(
    app: &mut App,
    tx: &mut Tx,
    root: &Root,
    target: &str,
    parent: Path,
    result: Result<(), String>,
) {
    if let Err(problem) = result {
        return fail_naming(app, tx, root, problem);
    }
    let naming = browser_mut(app, root).and_then(|browser| browser.naming.take());
    let made_file = matches!(naming, Some(Naming { name: Name::New { folder: false, .. }, .. }));
    reread(app, root, [parent]);
    reveal(app, tx, root, target);
    tx.focus(crate::view::TREE, false);
    if made_file && let Some(thread) = browser(app, root).map(|browser| browser.thread.clone()) {
        open_file(app, tx, &thread, target);
    }
}

fn fail_naming(app: &mut App, tx: &mut Tx, root: &Root, problem: String) {
    let naming = browser_mut(app, root).and_then(|browser| browser.naming.as_mut());
    let Some(naming) = naming else { return };
    naming.saving = false;
    naming.error = Some(problem);
    // Lets the rows below glide out of the way of the message.
    tx.keep_on_screen(crate::state::TOP);
    tx.animated();
    tx.focus(NAME_FIELD, false);
}

/// How long a drag rests on a closed folder before it opens.
pub const SPRING_OPEN: Duration = Duration::from_millis(700);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_keeps_same_named_files_and_rejects_unsafe_names() {
        let dir = std::env::temp_dir().join(&*t3_store::new_id());
        std::fs::create_dir(&dir).unwrap();
        let save = |path: &str| {
            write_download(&mut path.as_bytes(), &dir, Destination::Folder(path.into()))
        };
        save("one/report.txt").unwrap();
        save("two/report.txt").unwrap();
        for bad in ["two/..", "two/.", "dir/", r"dir/..\outside", "bad\0name"] {
            assert!(save(bad).is_err());
        }
        save("dir/CON.txt").unwrap();
        assert_eq!(std::fs::read(dir.join("_CON.txt")).unwrap(), b"dir/CON.txt");
        assert_eq!(std::fs::read_to_string(dir.join("report.txt")).unwrap(), "one/report.txt");
        assert_eq!(std::fs::read_to_string(dir.join("report copy.txt")).unwrap(), "two/report.txt");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_created_during_download_is_kept_alongside_the_download() {
        use std::io::Read;
        struct Rival(PathBuf);
        impl Read for Rival {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                std::fs::write(&self.0, b"local")?;
                Ok(0)
            }
        }

        let dir = std::env::temp_dir().join(&*t3_store::new_id());
        std::fs::create_dir(&dir).unwrap();
        let mut input = "download".as_bytes().chain(Rival(dir.join("report.txt")));
        write_download(&mut input, &dir, Destination::Folder("report.txt".into())).unwrap();
        assert_eq!(std::fs::read(dir.join("report.txt")).unwrap(), b"local");
        assert_eq!(std::fs::read(dir.join("report copy.txt")).unwrap(), b"download");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_batch_does_not_follow_an_existing_link_out_of_the_destination() {
        let dir = std::env::temp_dir().join(&*t3_store::new_id());
        let folder = dir.join("downloads");
        std::fs::create_dir_all(&folder).unwrap();
        let original = dir.join("original");
        std::fs::write(&original, b"local").unwrap();
        std::os::unix::fs::symlink(&original, folder.join("report")).unwrap();
        let target = Destination::Folder("../report".into());
        write_download(&mut "remote".as_bytes(), &folder, target).unwrap();
        assert_eq!(std::fs::read(original).unwrap(), b"local");
        assert!(folder.join("report").is_symlink());
        assert_eq!(std::fs::read(folder.join("report copy")).unwrap(), b"remote");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_drop_never_replaces_either_neighbor() {
        let dir = std::env::temp_dir().join(&*t3_store::new_id());
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("report");
        let part = dir.join("report.part");
        std::fs::write(&part, "unrelated").unwrap();
        write_download(&mut "first".as_bytes(), &file, Destination::Drop).unwrap();
        let error = write_download(&mut "second".as_bytes(), &file, Destination::Drop).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "first");
        assert_eq!(std::fs::read_to_string(&part).unwrap(), "unrelated");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

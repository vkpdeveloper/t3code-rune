//! What can be done with a picture or video: copy it, save it, or find its file.

use std::sync::atomic::{AtomicU64, Ordering};

use rune::{El, Tx};
use t3_core::intent::{OpenPanel, Panel};
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_ui::{Icon, MenuItem, Toast, context_menu, dismiss_toast, toast};

use crate::media::{self, Source};
use crate::viewer::{self, Media};

/// Adds the right-click menu to a thumbnail or an open picture.
pub(crate) fn with_menu(
    app: &App,
    key: &str,
    area: El,
    item: &Media,
    thread: Option<&ThreadRef>,
) -> El {
    context_menu(app, key, area, |mut menu| {
        if let Some(path) = &item.path {
            let label = if path.starts_with('/') || path.get(1..2) == Some(":") {
                t!(app, "Copy full path")
            } else {
                t!(app, "Copy relative path")
            };
            menu = menu.item(copies(label, path));
        }
        if let Source::Url(url) = &item.source
            && !media::is_written_out(url)
        {
            menu = menu.item(copies(t!(app, "Copy URL"), url));
        }
        if let Some((path, thread)) = item.path.clone().zip(thread.cloned()) {
            let open = MenuItem::new(t!(app, "Open in file viewer")).icon(Icon::PanelRight);
            menu = menu.item(open.on_select(move |app, tx| {
                viewer::close(app, tx);
                // A file link would come straight back here.
                let panel = Panel::File { path: path.clone(), line: None };
                app.emit(tx, OpenPanel { thread: thread.clone(), panel });
            }));
        }
        let (saved, copied) = (item.clone(), item.clone());
        let label = if item.video { t!(app, "Save video") } else { t!(app, "Save image") };
        let save = MenuItem::new(label).icon(Icon::Download);
        menu = menu.item(save.on_select(move |app, tx| save_media(app, tx, &saved)));
        if !item.video {
            let copy = MenuItem::new(t!(app, "Copy image")).icon(Icon::Copy);
            menu = menu.item(copy.on_select(move |app, tx| copy_image(app, tx, &copied)));
        }
        let file = item.clone();
        let copy = MenuItem::new(t!(app, "Copy file")).icon(Icon::Files);
        menu = menu.item(copy.on_select(move |app, tx| {
            let copy = t3_files::clipboard::FileCopy::begin(app, tx);
            local_file(app, &file, move |app, tx, result| copy.finish(app, tx, result));
        }));
        menu
    })
}

fn copies(label: String, value: &str) -> MenuItem {
    let value = value.to_owned();
    MenuItem::new(label).icon(Icon::Copy).on_select(move |_, tx| t3_ui::copy(tx, value.clone()))
}

pub(crate) fn save_media(app: &mut App, tx: &mut Tx, item: &Media) {
    let (title, busy, failed) = if item.video {
        (
            t!(app, "Save video"),
            t!(app, "Preparing video download…"),
            t!(app, "Could not save video"),
        )
    } else {
        (
            t!(app, "Save image"),
            t!(app, "Preparing image download…"),
            t!(app, "Could not save image"),
        )
    };
    save(tx, &title, item.source.clone(), &item.name, busy, failed);
}

/// Puts a picture or video in the Downloads folder without asking.
pub(crate) fn download(app: &mut App, tx: &mut Tx, item: &Media) {
    // Each has its own message, also when several run.
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let key = format!("download-media-{}", COUNT.fetch_add(1, Ordering::Relaxed));
    let (busy, failed) = if item.video {
        (t!(app, "Preparing video download…"), t!(app, "Could not save video"))
    } else {
        (t!(app, "Preparing image download…"), t!(app, "Could not save image"))
    };
    toast(app, tx, Toast::loading(busy).key(&key));
    let name = item.name.clone();
    let finish = move |app: &mut App, tx: &mut Tx, saved: Result<String, String>| {
        let told = match saved {
            Ok(name) => Toast::success(t!(app, "Downloaded {name}", name = &name)),
            Err(why) => Toast::error(failed).description(why),
        };
        toast(app, tx, told.key(&key));
    };
    media::fetch(app, &item.source, move |app, tx, file| match file {
        Ok(bytes) => media::away(app, move || write_download(&name, &bytes), finish),
        Err(why) => finish(app, tx, Err(why)),
    });
}

/// The name it got, which has a number when there was one like it.
fn write_download(name: &str, bytes: &[u8]) -> Result<String, String> {
    use std::io::{ErrorKind, Write};
    loop {
        let path = t3_web_view::free_download_path(name).ok_or("There is no Downloads folder.")?;
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
        }
        let mut file = match std::fs::File::create_new(&path) {
            Ok(file) => file,
            // Another download took the name just now.
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        };
        file.write_all(bytes).map_err(|error| error.to_string())?;
        return Ok(path.file_name().unwrap_or_default().to_string_lossy().into_owned());
    }
}

/// Asks where to put a file, then downloads it there.
pub(crate) fn save(
    tx: &mut Tx,
    title: &str,
    source: Source,
    name: &str,
    busy: String,
    failed: String,
) {
    t3_ui::choose_save_path(tx, title, name, move |app, path, tx| {
        let key = format!("save-{}", path.display());
        toast(app, tx, Toast::loading(busy).key(&key));
        media::fetch(app, &source, move |app, tx, file| {
            let finish = move |app: &mut App, tx: &mut Tx, saved: Result<(), String>| match saved {
                Ok(()) => dismiss_toast(app, tx, &key),
                Err(why) => toast(app, tx, Toast::error(failed).key(&key).description(why)),
            };
            match file {
                Ok(bytes) => {
                    let write = move || std::fs::write(&path, bytes).map_err(|e| e.to_string());
                    media::away(app, write, finish);
                }
                Err(why) => finish(app, tx, Err(why)),
            }
        });
    });
}

/// Keep the original bytes and name, including for formats the viewer decodes to pixels.
pub(crate) fn local_file(
    app: &mut App,
    item: &Media,
    done: impl FnOnce(&mut App, &mut Tx, Result<std::path::PathBuf, String>) + Send + 'static,
) {
    let name = item.name.clone();
    media::fetch(app, &item.source, move |app, tx, result| {
        let bytes = match result {
            Ok(bytes) => bytes,
            Err(why) => return done(app, tx, Err(why)),
        };
        let write = move || {
            t3_files::clipboard::stage(&name, |path| {
                use std::io::Write;
                std::fs::File::create_new(path)?.write_all(&bytes)
            })
            .map_err(|e| e.to_string())
        };
        media::away(app, write, done);
    });
}

const COPYING: &str = "copy-image";

fn copy_image(app: &mut App, tx: &mut Tx, item: &Media) {
    let busy = t!(app, "Copying image…");
    toast(app, tx, Toast::loading(busy).key(COPYING));
    media::whole(app, &item.source, |app, tx, image| match image {
        Ok(image) => tx.copy_image_then(&image, |app: &mut App, result, tx: &mut Tx| {
            copied(app, tx, result.map_err(|error| error.to_string()));
        }),
        Err(why) => copied(app, tx, Err(why)),
    });
}

fn copied(app: &mut App, tx: &mut Tx, result: Result<(), String>) {
    match result {
        Ok(()) => dismiss_toast(app, tx, COPYING),
        Err(why) => {
            let title = t!(app, "Could not copy image");
            toast(app, tx, Toast::error(title).key(COPYING).description(why));
        }
    }
}

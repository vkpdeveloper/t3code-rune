//! A chat link opens the same document and draft as a tab, without selecting it in the tree.

use rune::{Cx, El, Tx, col, el, row, text};

use t3_core::{
    App, Slot,
    intent::{Navigate, OpenFileLink, OpenPanel, Panel},
};
use t3_prefs::client::{FileLinkTarget, settings};
use t3_prefs::t;
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, font};

#[derive(Default)]
struct Dialog(Option<OpenFileLink>);

pub fn register(app: &mut App) {
    app.insert_per_window::<Dialog>();
    app.on::<OpenFileLink>(|app, tx, file| {
        if !file.as_file && t3_markdown::open_media(app, tx, &file.thread, None, &file.path) {
            return;
        }
        if settings(app).file_link_open_target == FileLinkTarget::Panel
            || file.path == "."
            || file.path.ends_with(['/', '\\'])
        {
            let panel = Panel::File { path: file.path.clone(), line: file.line };
            return app.emit(tx, OpenPanel { thread: file.thread.clone(), panel });
        }
        close(app, tx);
        if let Some(line) = file.line {
            crate::reveal(app, tx, &file.thread, &file.path, line);
        }
        app.get_mut::<Dialog>().0 = Some(file.clone());
        tx.animated();
    });
    app.on::<Navigate>(|app, tx, _| close(app, tx));
    app.on::<OpenPanel>(|app, tx, open| {
        if app.get::<Dialog>().0.as_ref().is_some_and(|file| file.thread == open.thread) {
            close(app, tx);
        }
    });
    app.fill(Slot::Overlay("chat-file"), view);
}

fn close(app: &mut App, tx: &mut Tx) {
    if let Some(file) = app.get_mut::<Dialog>().0.take() {
        crate::flush(app, &file.thread, &file.path);
        tx.animated();
    }
}

fn open_panel(app: &mut App, tx: &mut Tx) {
    let Some(file) = app.get::<Dialog>().0.clone() else { return };
    app.emit(
        tx,
        OpenPanel { thread: file.thread, panel: Panel::File { path: file.path, line: file.line } },
    );
}

fn view(app: &App, cx: &mut Cx<App>) -> El {
    let Some(file) = &app.get::<Dialog>().0 else { return el().absolute(0.0, 0.0) };
    let name = crate::kind::file_name(&file.path);
    let title = text(name.to_owned())
        .font(font::ROW_MEDIUM)
        .color(app.colors.text)
        .truncate()
        .grow(1.0)
        .min_w(0.0)
        .help(file.path.clone());
    let panel = Button::new(t(app, "Open in panel", &[]))
        .key("file-open-panel")
        .lead(Icon::PanelRight)
        .kind(ButtonKind::Ghost)
        .size(ButtonSize::Sm)
        .on_press(open_panel)
        .build(app);
    let dismiss = Button::icon(Icon::X, t(app, "Close", &[]))
        .key("file-close")
        .size(ButtonSize::Sm)
        .on_press(close)
        .build(app);
    let bar = row()
        .w_full()
        .h(44.0)
        .items_center()
        .pl(16.0)
        .pr(8.0)
        .gap(6.0)
        .child(title)
        .child(panel)
        .child(dismiss);
    let page = match crate::locate(app, &file.thread, &file.path) {
        Some(key) => crate::page(app, cx, &file.thread, key, true),
        None => crate::states::notice(app, t(app, "This thread is no longer available.", &[])),
    };
    let body = col()
        .w_full()
        .h_full()
        .child(bar)
        .child(el().w_full().h(1.0).fill(app.colors.hairline))
        .child(el().w_full().grow(1.0).min_h(0.0).child(page));
    t3_ui::page_dialog(app, cx, "chat-file", name, body, close)
}

#[cfg(test)]
mod tests {
    use super::*;
    use t3_core::{ThreadRef, intent::OpenMedia};

    #[test]
    fn chat_links_use_the_current_preference_and_keep_the_thread_and_line_on_handoff() {
        let mut app = App::default();
        let dir = std::env::temp_dir().join(format!("file-link-{}", t3_store::new_id()));
        t3_prefs::register_in(&mut app, &dir);
        register(&mut app);
        let mut tx = Tx::default();
        let thread = ThreadRef { environment: "remote".into(), thread: "chat".into() };
        let link = OpenFileLink {
            thread: thread.clone(),
            path: "src/main.rs".into(),
            line: Some(19),
            as_file: false,
        };
        app.insert(Vec::<Panel>::new());
        app.on::<OpenPanel>(move |app, _, open| {
            assert_eq!(open.thread, thread);
            app.get_mut::<Vec<Panel>>().push(open.panel.clone());
        });
        app.emit(&mut tx, link.clone());
        assert!(app.get::<Vec<Panel>>().is_empty());
        assert_eq!(app.get::<Dialog>().0.as_ref().unwrap().line, Some(19));
        open_panel(&mut app, &mut tx);
        assert!(app.get::<Dialog>().0.is_none());
        app.emit(&mut tx, OpenFileLink { path: "src/".into(), line: None, ..link.clone() });
        t3_prefs::client::update(&mut app, &mut tx, |s| {
            s.file_link_open_target = FileLinkTarget::Panel
        });
        app.emit(&mut tx, link);
        assert_eq!(
            app.get::<Vec<Panel>>(),
            &[
                Panel::File { path: "src/main.rs".into(), line: Some(19) },
                Panel::File { path: "src/".into(), line: None },
                Panel::File { path: "src/main.rs".into(), line: Some(19) },
            ]
        );
        t3_prefs::flush(&app);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pictures_and_videos_open_in_the_viewer_whatever_the_preference() {
        let mut app = App::default();
        let dir = std::env::temp_dir().join(format!("video-link-{}", t3_store::new_id()));
        t3_prefs::register_in(&mut app, &dir);
        t3_store::register(&mut app);
        let thread = t3_store::fixtures::fill(&mut app).long;
        app.insert(crate::Files::default());
        register(&mut app);
        app.insert(Vec::<bool>::new());
        app.on::<OpenMedia>(|app, _, media| app.get_mut::<Vec<bool>>().push(media.video));
        let mut tx = Tx::default();
        let link = |path: &str, as_file| OpenFileLink {
            thread: thread.clone(),
            path: path.into(),
            line: None,
            as_file,
        };
        for target in [FileLinkTarget::Dialog, FileLinkTarget::Panel] {
            t3_prefs::client::update(&mut app, &mut tx, |s| s.file_link_open_target = target);
            app.emit(&mut tx, link("docs/clip.mp4", false));
            app.emit(&mut tx, link("docs/shot.png", false));
        }
        assert_eq!(app.get::<Vec<bool>>(), &[true, false, true, false]);
        assert!(app.get::<Dialog>().0.is_none());

        t3_prefs::client::update(&mut app, &mut tx, |s| {
            s.file_link_open_target = FileLinkTarget::Dialog
        });
        for (path, as_file) in [("docs/scan.tiff", false), ("docs/shot.png", true)] {
            app.emit(&mut tx, link(path, as_file));
            assert_eq!(app.get::<Dialog>().0.as_ref().unwrap().path, path);
        }
        assert_eq!(app.get::<Vec<bool>>().len(), 4);
        t3_prefs::flush(&app);
        let _ = std::fs::remove_dir_all(dir);
    }
}

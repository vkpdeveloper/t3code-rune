//! The image and video viewer over the whole window. A picture flies out of its thumbnail and back.

use std::cell::RefCell;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use rune::{
    ChromeInsets, Cursor, Cx, Drag, El, Key, KeyEvent, MagnifyEvent, Phase, Player, PlayerState,
    SurfaceFit, Transition, Tx, WheelEvent, col, el, row, text,
};
use t3_core::intent::{AttachFiles, OpenMedia, OpenPicture, PictureSource};
use t3_core::{App, ChatPane, ThreadRef, motion};
use t3_markdown::WrittenMedia;
use t3_prefs::t;
use t3_ui::swipe::Act;
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, font, icon};

use crate::carousel::{self, Carousel};
use crate::media::{self, Picture, Source};
use crate::media_menu::{download, local_file, with_menu};
use crate::playback;
use crate::strip;
use crate::thread_media;
use crate::zoom::{Zoom, fitted};

/// A picture or video the viewer can show. `key` is unique in the window and ties a thumbnail to
/// the viewer.
#[derive(Clone, Debug, PartialEq)]
pub struct Media {
    pub(crate) key: String,
    pub(crate) source: Source,
    pub(crate) name: String,
    pub(crate) video: bool,
    pub(crate) path: Option<String>,
    /// Whether a [`thumbnail`] of it is on the page for the viewer to open from.
    has_thumbnail: bool,
}

impl Media {
    pub fn image(key: impl Into<String>, source: Source, name: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            source,
            name: name.into(),
            video: false,
            path: None,
            has_thumbnail: true,
        }
    }

    pub fn video(key: impl Into<String>, source: Source, name: impl Into<String>) -> Self {
        Self { video: true, ..Self::image(key, source, name) }
    }

    /// Where the file is on the thread's machine, which its menu can copy and open.
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// A drawing stays sharp at any size.
    fn grows(&self) -> bool {
        self.name.to_ascii_lowercase().ends_with(".svg")
    }

    fn element(&self) -> String {
        format!("media-{}", self.key)
    }
}

#[derive(Default)]
pub(crate) struct Viewer {
    open: Option<Open>,
    adding: HashSet<(ThreadRef, Source)>,
}

struct Open {
    items: Vec<Media>,
    index: usize,
    thread: Option<ThreadRef>,
    zoom: Zoom,
    /// The offset when a drag began.
    held: [f32; 2],
    row: Carousel,
    player: RefCell<Option<Player>>,
}

impl Open {
    fn item(&self) -> &Media {
        &self.items[self.index]
    }

    /// The pictures kept whole, so that none has to load when it slides in.
    fn near(&self) -> Vec<Source> {
        let near = [0, -1, 1].map(|by| carousel::beside(self.index, by, self.items.len()));
        let near = near.map(|at| &self.items[at]);
        near.iter().filter(|item| !item.video).map(|item| item.source.clone()).collect()
    }
}

/// Opens the viewer on `items[index]`. The others are a step away with the arrow keys. `thread` is
/// the conversation for "Add to chat" and "Open in file viewer".
pub fn open_media(
    app: &mut App,
    tx: &mut Tx,
    items: Vec<Media>,
    index: usize,
    thread: Option<ThreadRef>,
) {
    if items.is_empty() {
        return;
    }
    playback::hush(app);
    let index = index.min(items.len() - 1);
    app.get_mut::<Viewer>().open = Some(Open {
        items,
        index,
        thread,
        zoom: Zoom::default(),
        held: [0.0; 2],
        row: Carousel::default(),
        player: RefCell::default(),
    });
    media::changed(app);
    tx.animated();
}

/// [`open_media`] with everything else its conversation shows a step away. What the conversation
/// does not list, such as a picture on its way to the server, opens with `items` alone.
pub fn open_in_thread(
    app: &mut App,
    tx: &mut Tx,
    items: Vec<Media>,
    index: usize,
    thread: &ThreadRef,
) {
    let Some(opened) = items.get(index) else { return };
    let all = thread_media::of(app, thread);
    let (items, index) = match all.iter().position(|item| item.key == opened.key) {
        Some(at) => (all, at),
        None => (items, index),
    };
    open_media(app, tx, items, index, Some(thread.clone()));
}

/// A picture or video written into the message `key`, which has no thumbnail to fly out of. The
/// same file can be in many messages, so its own key names both.
fn in_message(
    key: &str,
    thread: Option<&ThreadRef>,
    from: &PictureSource,
    name: &str,
    video: bool,
) -> Option<Media> {
    let (source, path) = match from {
        PictureSource::Direct(url) => (Source::url(url.as_str()), None),
        PictureSource::Host { path, relative } => {
            (Source::written(thread?, path, *relative), Some(path.clone()))
        }
    };
    let mut hasher = DefaultHasher::new();
    // A file is the same one whether its path was written in full or not.
    match &path {
        Some(path) => path.hash(&mut hasher),
        None => source.hash(&mut hasher),
    }
    let key = format!("{key}-{:x}", hasher.finish());
    let name = if name.is_empty() { "image" } else { name };
    Some(Media { video, path, has_thumbnail: false, ..Media::image(key, source, name) })
}

/// The pictures and videos in the text of the message `key`, each once.
pub fn written(app: &App, thread: &ThreadRef, key: &str, text: &str) -> Vec<Media> {
    let mut all: Vec<Media> = Vec::new();
    for WrittenMedia { from, name, video } in t3_markdown::written_media(app, thread, text) {
        all.extend(
            in_message(key, Some(thread), &from, &name, video)
                .filter(|item| all.iter().all(|known| known.key != item.key)),
        );
    }
    all
}

fn open_written(app: &mut App, tx: &mut Tx, item: Media, thread: Option<&ThreadRef>) {
    match thread {
        Some(thread) => open_in_thread(app, tx, vec![item], 0, thread),
        None => open_media(app, tx, vec![item], 0, None),
    }
}

/// A picture inside a message.
pub(crate) fn open_picture(app: &mut App, tx: &mut Tx, asked: &OpenPicture) {
    let OpenPicture { thread, message, name, from, image } = asked;
    let Some(item) = in_message(message, thread.as_ref(), from, name, false) else { return };
    media::keep(app, &item.source, image.clone());
    open_written(app, tx, item, thread.as_ref());
}

/// A picture or video behind a link.
pub(crate) fn open_linked(app: &mut App, tx: &mut Tx, asked: &OpenMedia) {
    let OpenMedia { thread, message, from, video } = asked;
    let key = message.as_deref().unwrap_or("message-link");
    let Some(item) = in_message(key, thread.as_ref(), from, &from.file_name(), *video) else {
        return;
    };
    open_written(app, tx, item, thread.as_ref());
}

/// Plays a video that has no thumbnail to fly out of.
pub(crate) fn show_video(
    app: &mut App,
    tx: &mut Tx,
    name: String,
    source: Source,
    path: Option<String>,
    thread: Option<ThreadRef>,
) {
    let item = Media { path, has_thumbnail: false, ..Media::video("message-video", source, name) };
    open_media(app, tx, vec![item], 0, thread);
}

pub(crate) fn open_upload(app: &mut App, tx: &mut Tx, asked: &t3_markdown::OpenUpload) {
    let OpenPicture { thread, name, image, .. } = &asked.picture;
    let source = Source::resource(&asked.environment, &asked.resource);
    media::keep(app, &source, image.clone());
    let name = if name.is_empty() { "image" } else { name };
    let item = Media { has_thumbnail: false, ..Media::image("message-picture", source, name) };
    open_media(app, tx, vec![item], 0, thread.clone());
}

pub(crate) fn close(app: &mut App, tx: &mut Tx) {
    if let Some(open) = app.get_mut::<Viewer>().open.take() {
        for source in open.near() {
            media::release_original(app, &source);
        }
        if let Some(player) = open.player.into_inner() {
            player.pause();
        }
    }
    media::changed(app);
    tx.animated();
    // The thumbnail may be in a row that clips it.
    tx.unclipped_flights();
}

/// The name of what is open, its place and how many there are.
#[cfg(test)]
pub(crate) fn shown(app: &App) -> Option<(&str, usize, usize)> {
    let open = app.get::<Viewer>().open.as_ref()?;
    Some((&open.item().name, open.index, open.items.len()))
}

/// Moves on by one, around the ends.
pub(crate) fn step(app: &mut App, tx: &mut Tx, way: i32) {
    let Some(open) = &app.get::<Viewer>().open else { return };
    let index = carousel::beside(open.index, way as isize, open.items.len());
    show(app, tx, index, way, None);
}

/// Goes straight to one, which slides in from its side.
pub(crate) fn jump(app: &mut App, tx: &mut Tx, index: usize) {
    let Some(open) = &app.get::<Viewer>().open else { return };
    show(app, tx, index, if index < open.index { -1 } else { 1 }, None);
}

fn show(app: &mut App, tx: &mut Tx, index: usize, way: i32, speed: Option<f32>) {
    let Some(open) = &mut app.get_mut::<Viewer>().open else { return };
    if index == open.index {
        return;
    }
    let before = open.near();
    open.row.go(way, open.index, speed);
    open.index = index;
    open.zoom = Zoom::default();
    if let Some(player) = open.player.take() {
        player.pause();
    }
    let near = open.near();
    for source in before.iter().filter(|source| !near.contains(source)) {
        media::release_original(app, source);
    }
    media::changed(app);
    // Only the row moves. Otherwise the picture left behind would fly home.
    tx.instant();
}

/// Lets the row go back to the open picture, or on to the one beside it.
fn let_go(app: &mut App, tx: &mut Tx, way: i32, speed: f32) {
    let Some(open) = &mut app.get_mut::<Viewer>().open else { return };
    let count = open.items.len();
    if way == 0 || count < 2 {
        open.row.go(0, open.index, Some(speed));
        return tx.live_only();
    }
    let index = carousel::beside(open.index, way as isize, count);
    show(app, tx, index, way, Some(speed));
}

/// Two fingers sideways take the row with them.
fn swipe(app: &mut App, tx: &mut Tx, event: &WheelEvent) {
    let Some(open) = &mut app.get_mut::<Viewer>().open else { return };
    let (act, took) = open.row.feel(event);
    watch(app);
    follow(app, tx, act, took);
}

fn follow(app: &mut App, tx: &mut Tx, act: Act, took: bool) {
    match act {
        // Points per millisecond.
        Act::Let(way, speed) => return let_go(app, tx, way, speed * 1000.0),
        Act::Pull(by) => {
            if let Some(open) = &mut app.get_mut::<Viewer>().open {
                open.row.pull(by, open.items.len() > 1);
            }
        }
        Act::Scroll | Act::Keep => {}
    }
    // Only the row moves, but a jump may have left another picture beside this one.
    if took { tx.instant() } else { tx.live_only() }
}

/// Looks again when the hand may be off, since not every trackpad says so.
fn watch(app: &mut App) {
    let Some(open) = &mut app.get_mut::<Viewer>().open else { return };
    let Some(wait) = open.row.watch() else { return };
    t3_ui::after(app, Duration::from_millis(wait), |app, tx| {
        let Some(open) = &mut app.get_mut::<Viewer>().open else { return tx.live_only() };
        match open.row.rest() {
            Some(act) => follow(app, tx, act, false),
            None => {
                tx.live_only();
                watch(app);
            }
        }
    });
}

fn zoom(app: &mut App, change: impl FnOnce(Zoom) -> Zoom) {
    if let Some(open) = &mut app.get_mut::<Viewer>().open {
        open.zoom = change(open.zoom);
    }
}

fn is_showing(app: &App, item: &Media) -> bool {
    let open = app.try_get::<Viewer>().and_then(|viewer| viewer.open.as_ref());
    open.is_some_and(|open| open.item().key == item.key)
}

/// The side to ask [`image`](crate::image) for, to share the download and decode of a
/// [`thumbnail`] of this size.
pub fn thumbnail_side([w, h]: [f32; 2]) -> f32 {
    w.max(h) * 1.5
}

/// A picture cropped to `size` that the viewer opens from and returns to. Give it an `on_press`
/// that calls [`open_media`].
pub fn thumbnail(app: &App, item: &Media, size: [f32; 2], radius: f32) -> El {
    framed(app, item, size, [radius; 4])
}

pub(crate) fn framed(app: &App, item: &Media, [w, h]: [f32; 2], corners: [f32; 4]) -> El {
    let c = &app.colors;
    let whole = || el().key("pixels").size(w, h);
    let (shown, failed) = if item.video {
        let still = media::poster(app, &item.source);
        (still.map(|still| whole().video(&still, SurfaceFit::Fill).inert()), false)
    } else {
        let (image, failed) = match media::image(app, &item.source, Some(thumbnail_side([w, h]))) {
            Picture::Ready(image) => (Some(image), false),
            // One of another size stands in, as when the picture's own shape has just become known.
            Picture::Loading(_) => (media::any_loaded(app, &item.source), false),
            Picture::Failed(_) => (None, true),
        };
        (image.map(|image| whole().pixels_fit(image.pixels(), SurfaceFit::Fill)), failed)
    };
    let frame = el()
        .key(item.element())
        .role("button")
        .label(t!(app, "Preview {name}", name = &item.name))
        .size(w, h)
        .corners(corners)
        .cursor(Cursor::Pointer)
        .focusable(true);
    // Its place stays while the picture itself is in the viewer.
    if is_showing(app, item) {
        return frame;
    }
    let empty = shown.is_none();
    let mut picture = el()
        .key("picture")
        .absolute(0.0, 0.0)
        .size(w, h)
        .corners(corners)
        .clip_corners(corners)
        .fill(c.message)
        .matched(item.element())
        .matched_motion(motion::LAYOUT)
        .children(shown);
    if empty && !item.video {
        let line = if failed { t!(app, "Image unavailable") } else { item.name.clone() };
        let label = text(line).font(font::SMALL).color(c.text_muted).truncate().shrink();
        picture = picture.child(row().key("name").size(w, h).px(8.0).center().child(label));
    }
    if item.video {
        let mark = row()
            .size(36.0, 36.0)
            .radius(18.0)
            .center()
            .fill(c.canvas.alpha(0.7))
            .child(icon(Icon::Play, 16.0).color(c.text_strong));
        picture =
            picture.child(row().key("play").absolute(0.0, 0.0).size(w, h).center().child(mark));
    }
    // Pale pictures would otherwise have no edge, and dark ones would melt into the page.
    let ring = (!empty).then(|| {
        el().key("ring")
            .absolute(0.0, 0.0)
            .size(w, h)
            .corners(corners)
            .border(1.0, c.text_strong.alpha(0.08))
            .inert()
    });
    frame.child(picture).children(ring)
}

/// The places of everything in the viewer. They only depend on the window, so nothing moves from
/// one picture to the next.
#[derive(Clone, Copy)]
struct Frame {
    stage: [f32; 2],
    /// What is free at the left and right, and at the top and bottom.
    side: f32,
    edge: f32,
}

const BAR: f32 = 32.0;
const ARROW: f32 = 40.0;

impl Frame {
    fn new(stage: [f32; 2], window: ChromeInsets, several: bool) -> Self {
        let side = if several { 84.0 } else { 48.0 };
        // The bar goes under the window's own buttons.
        Self { stage, side, edge: (window.height.min(52.0) + BAR + 8.0).max(strip::HEIGHT + 32.0) }
    }

    fn room(&self) -> [f32; 2] {
        [self.stage[0] - 2.0 * self.side, self.stage[1] - 2.0 * self.edge]
    }
}

pub(crate) fn overlay(app: &App, cx: &mut Cx<App>) -> El {
    let layer = el().key("media-viewer").absolute(0.0, 0.0).w_full().h_full();
    let Some(open) = app.try_get::<Viewer>().and_then(|viewer| viewer.open.as_ref()) else {
        return layer;
    };
    let (w, h) = cx.window_size();
    let stage = [w, h];
    let (item, count) = (open.item(), open.items.len());
    let frame = Frame::new(stage, cx.chrome_insets(), count > 1);
    let c = &app.colors;
    let fade = || Transition::opacity().springs(motion::OVERLAY);
    let scrim = el()
        .key("scrim")
        .absolute(0.0, 0.0)
        .size(w, h)
        .fill(c.canvas)
        .a11y_hidden()
        .transition(fade())
        .on_press(close);
    let near = open.near();
    // Before one more is asked for, which could push out those that were ready.
    media::in_use(app, &near);
    // After a jump the picture that was left has the place of a neighbour for a moment.
    for source in &near {
        media::image(app, source, None);
    }
    let pictures = open.row.slots(open.index, count).into_iter().map(|slot| {
        let x = open.row.x(slot.place, w);
        let item = &open.items[slot.index];
        let shown = match slot.away {
            0 if item.video => video(app, open, frame),
            0 => picture(app, open, frame),
            away => passing(app, item, frame, away.abs() == 1),
        };
        let place = el().key(format!("place-{}", slot.place)).absolute(x, 0.0).size(w, h);
        // The open one is above the others while it is zoomed past the window.
        place.paint_order((slot.away == 0) as i16).transition(Transition::none()).child(shown)
    });
    let row = el().key("pictures").absolute(0.0, 0.0).size(w, h);
    let row = open.row.moves(row).children(pictures);
    let mut chrome = vec![header(app, open, frame)];
    if count > 1 {
        let arrow = |key: &str, glyph, label: String, way| {
            Button::icon(glyph, label)
                .key(key)
                .kind(ButtonKind::Outline)
                .size(ButtonSize::Xl)
                .pill()
                .on_press(move |app, tx| step(app, tx, way))
                .build(app)
        };
        let y = (h - ARROW) / 2.0;
        chrome.push(
            arrow("previous", Icon::ChevronLeft, t!(app, "Previous media"), -1)
                .absolute(22.0, y)
                .transition(fade()),
        );
        chrome.push(
            arrow("next", Icon::ChevronRight, t!(app, "Next media"), 1)
                .absolute(w - 22.0 - ARROW, y)
                .transition(fade()),
        );
        // A zoomed picture has the window to itself.
        if !open.zoom.is_zoomed() {
            let strip = strip::view(app, &open.items, open.index, frame.room()[0]);
            chrome.push(strip.absolute(frame.side, h - 16.0 - strip::HEIGHT).transition(fade()));
        }
    }
    let label = if item.video { t!(app, "Video preview") } else { t!(app, "Image preview") };
    let window = el()
        .key("stage")
        .absolute(0.0, 0.0)
        .size(w, h)
        .role("dialog")
        .label(label)
        .transition(Transition::none())
        .modal_tx(false, close)
        .focus_return(item.element())
        .on_key(move |app: &mut App, event: &KeyEvent, tx: &mut Tx| key(app, event, frame, tx))
        // Inside the dialog, which leaves everything around it out of reach.
        .child(scrim)
        .child(row)
        .children(chrome);
    let window = if item.video {
        window.on_wheel(|app: &mut App, event: WheelEvent, tx: &mut Tx| {
            swipe(app, tx, &event);
            // Keeps the page behind from scrolling.
            true
        })
    } else {
        let fit = fit(app, open, frame);
        window
            .on_wheel(move |app: &mut App, event: WheelEvent, tx: &mut Tx| {
                let zoomed =
                    app.get::<Viewer>().open.as_ref().is_some_and(|it| it.zoom.is_zoomed());
                if !zoomed {
                    swipe(app, tx, &event);
                    return true;
                }
                zoom(app, |zoom| zoom.pan([event.dx, event.dy], fit, stage));
                if event.precise {
                    tx.instant()
                } else {
                    tx.motion(motion::CONTROL)
                }
                true
            })
            .on_magnify(move |app: &mut App, event: MagnifyEvent, tx: &mut Tx| {
                let at = [event.x - stage[0] / 2.0, event.y - stage[1] / 2.0];
                zoom(app, |zoom| zoom.by(1.0 + event.delta, at, fit, stage));
                if event.ticks.is_some() {
                    tx.motion(motion::CONTROL)
                } else {
                    tx.instant()
                }
                true
            })
    };
    layer.child(window)
}

/// The viewer can outlive the conversation that opened it while a file downloads.
fn showing_chat(app: &App, thread: &ThreadRef) -> bool {
    ChatPane::of(app, thread).thread(app) == Some(thread)
}

fn add_to_chat(app: &mut App, item: &Media, thread: &ThreadRef) {
    let request = (thread.clone(), item.source.clone());
    if !showing_chat(app, thread) || !app.get_mut::<Viewer>().adding.insert(request.clone()) {
        return;
    }
    let window = app.window().cloned();
    local_file(app, item, move |app, tx, result| {
        app.get_mut::<Viewer>().adding.remove(&request);
        let (thread, _) = request;
        finish_add(app, tx, window, thread, result);
    });
}

// Background file work returns to the main window, even when a pop-out requested it.
fn finish_add(
    app: &mut App,
    tx: &mut Tx,
    window: Option<t3_core::WindowKey>,
    thread: ThreadRef,
    result: Result<std::path::PathBuf, String>,
) {
    app.within(window.as_ref(), |app| {
        if app.window() != window.as_ref() || !showing_chat(app, &thread) {
            return;
        }
        match result {
            Ok(path) => {
                app.emit(tx, AttachFiles { thread, paths: vec![path] });
                // The message box is behind the viewer.
                if app.try_get::<Viewer>().is_some_and(|viewer| viewer.open.is_some()) {
                    t3_ui::toast(app, tx, t3_ui::Toast::success(t!(app, "Added to chat")));
                }
            }
            Err(error) => {
                let failed = t3_ui::Toast::error(t!(app, "Unable to add to chat"));
                t3_ui::toast(app, tx, failed.description(error));
            }
        }
    });
}

/// The name and what to do with it, on a line right above the largest picture.
fn header(app: &App, open: &Open, frame: Frame) -> El {
    let (item, count) = (open.item(), open.items.len());
    let c = &app.colors;
    let words = |words: String| text(words).font(font::BODY_MEDIUM);
    // On its own, so that a long name never cuts it off.
    let place = (count > 1)
        .then(|| words(format!("{} / {count}", open.index + 1)).key("place").color(c.text_muted));
    let close_label =
        if item.video { t!(app, "Close video preview") } else { t!(app, "Close image preview") };
    let unavailable =
        !item.video && matches!(media::image(app, &item.source, None), Picture::Failed(_));
    let action = |key: &str, glyph, label: String| {
        let glyph = icon(glyph, 20.0).color(c.text_strong).group_scale(1.1);
        Button::icon(Icon::X, label)
            .key(key)
            .lead_el(glyph)
            .kind(ButtonKind::Ghost)
            .size(ButtonSize::Md)
            .pill()
    };
    let add = open.thread.as_ref().filter(|thread| showing_chat(app, thread)).map(|thread| {
        let (thread, item) = (thread.clone(), item.clone());
        action("add-to-chat", Icon::MessageCirclePlus, t!(app, "Add to chat"))
            .disabled(unavailable)
            .on_press(move |app, _| add_to_chat(app, &item, &thread))
            .build(app)
    });
    let saved = item.clone();
    let save_label = if item.video { t!(app, "Save video") } else { t!(app, "Save image") };
    let save = action("save", Icon::CircleArrowDown, save_label)
        .disabled(unavailable)
        .on_press(move |app, tx| download(app, tx, &saved))
        .build(app);
    let close = action("close", Icon::XCircle, close_label).on_press(close).build(app);
    let mut name = row()
        .shrink()
        .h_full()
        .items_center()
        .gap(8.0)
        .child(words(item.name.clone()).color(c.text_strong).truncate().shrink())
        .children(place);
    let mut actions = row().items_center().gap(4.0).children(add).child(save).child(close);
    // Only a zoomed picture goes under them.
    if open.zoom.is_zoomed() {
        let backed = |part: El| part.radius(BAR / 2.0).fill(c.raised).border(1.0, c.overlay_border);
        (name, actions) = (backed(name.px(12.0)), backed(actions));
    }
    row()
        .key("header")
        .absolute(frame.side, frame.edge - BAR - 8.0)
        .w(frame.room()[0])
        .h(BAR)
        .gap(12.0)
        .items_center()
        .justify_between()
        .transition(Transition::opacity().springs(motion::OVERLAY))
        .child(name)
        .child(actions)
}

fn natural(app: &App, item: &Media, player: Option<&Player>) -> [f32; 2] {
    if item.video {
        let size = player.and_then(Player::natural_size);
        let size = size.or_else(|| media::poster(app, &item.source)?.natural_size());
        return size.map_or([1280.0, 720.0], |(w, h)| [w as f32, h as f32]);
    }
    media::natural_size(app, &item.source).unwrap_or([640.0, 400.0])
}

fn fit(app: &App, open: &Open, frame: Frame) -> [f32; 2] {
    fitted(
        natural(app, open.item(), open.player.borrow().as_ref()),
        frame.room(),
        open.item().grows(),
    )
}

/// The box a picture is drawn in.
fn place([w, h]: [f32; 2], offset: [f32; 2], stage: [f32; 2]) -> El {
    el().key("shown")
        .absolute((stage[0] - w) / 2.0 + offset[0], (stage[1] - h) / 2.0 + offset[1])
        .size(w, h)
        .radius(8.0)
        .clip_rounded(8.0)
}

/// A dark picture would melt into the page without an edge.
fn edge(app: &App, [w, h]: [f32; 2]) -> El {
    let line = app.colors.text_strong.alpha(0.1);
    el().key("edge").absolute(0.0, 0.0).size(w, h).radius(8.0).border(1.0, line).inert()
}

/// Ties the box of the open one to its thumbnail.
fn tied(shown: El, item: &Media) -> El {
    shown.matched(item.element()).matched_motion(motion::LAYOUT).transition(if item.has_thumbnail {
        Transition::opacity().springs(motion::OVERLAY)
    } else {
        motion::popup(0.5, 0.5)
    })
}

/// Why a picture cannot be shown.
fn problem(app: &App, item: &Media, whole: &Picture) -> Option<String> {
    match (whole, &item.source) {
        (Picture::Failed(_), Source::Url(_)) => Some(t!(app, "This image could not be loaded.")),
        (Picture::Failed(_), _) => {
            Some(t!(app, "Image unavailable. The file may have been moved or deleted."))
        }
        // It loads by itself once the machine is back.
        (Picture::Loading(_), Source::Asset(environment, _))
            if !app.environments.contains_key(environment)
                && media::any_loaded(app, &item.source).is_none() =>
        {
            Some(t!(app, "This environment is not connected."))
        }
        _ => None,
    }
}

/// A picture beside the open one, or on its way past. `near` ones are loaded whole.
fn passing(app: &App, item: &Media, frame: Frame, near: bool) -> El {
    let size = fitted(natural(app, item, None), frame.room(), item.grows());
    let pixels = el().key("pixels").size(size[0], size[1]);
    let (shown, problem) = if item.video {
        let still = media::poster(app, &item.source);
        let failed = matches!(still.as_ref().map(Player::state), Some(PlayerState::Failed(_)));
        let shown = still.map(|still| pixels.video(&still, SurfaceFit::Fill));
        (shown, failed.then(|| t!(app, "This video could not be loaded.")))
    } else {
        let whole = near.then(|| media::image(app, &item.source, None));
        let problem = whole.as_ref().and_then(|whole| problem(app, item, whole));
        let image = match whole {
            Some(Picture::Ready(image)) => Some(image),
            _ => media::any_loaded(app, &item.source),
        };
        (image.map(|image| pixels.pixels_fit(image.pixels(), SurfaceFit::Fill)), problem)
    };
    let shown = match (problem, shown) {
        (Some(line), _) => failure(app, item, line, frame.stage),
        (None, Some(shown)) => {
            place(size, [0.0; 2], frame.stage).child(shown).child(edge(app, size))
        }
        (None, None) => place(size, [0.0; 2], frame.stage).fill(app.colors.surface),
    };
    shown.inert().a11y_hidden()
}

fn picture(app: &App, open: &Open, frame: Frame) -> El {
    let c = &app.colors;
    let stage = frame.stage;
    let item = open.item();
    let whole = media::image(app, &item.source, None);
    if let Some(line) = problem(app, item, &whole) {
        return tied(failure(app, item, line, stage), item);
    }
    let fit = fit(app, open, frame);
    let Zoom { scale, offset } = open.zoom;
    let [w, h] = [fit[0] * scale, fit[1] * scale];
    let image = match whole {
        Picture::Ready(image) => Some(image),
        _ => media::any_loaded(app, &item.source),
    };
    let toggle =
        move |app: &mut App, at: [f32; 2], tx: &mut Tx| {
            zoom(app, |zoom| {
                if zoom.is_zoomed() { Zoom::default() } else { zoom.to(2.0, at, fit, stage) }
            });
            tx.motion(motion::LAYOUT);
        };
    let mut frame = tied(place([w, h], offset, stage), item)
        .role("button")
        .label(if open.zoom.is_zoomed() { t!(app, "Zoom out") } else { t!(app, "Zoom in") })
        .focusable(true)
        .focus_ring(2.0, 2.0, c.focus)
        .cursor(if open.zoom.is_zoomed() { Cursor::Grab } else { Cursor::Pointer })
        .on_drag(move |app: &mut App, drag: &mut Drag, tx: &mut Tx| {
            let Some(open) = &mut app.get_mut::<Viewer>().open else { return };
            let zoomed = open.zoom.is_zoomed();
            match drag.phase {
                Phase::Down => {
                    open.held = open.zoom.offset;
                    drag.data = 0.0;
                }
                // A press that shakes a little is still a press.
                Phase::Move if drag.data == 0.0 && drag.dx.hypot(drag.dy) < 4.0 => tx.live_only(),
                Phase::Move if zoomed => {
                    drag.data = 1.0;
                    let from = Zoom { offset: open.held, ..open.zoom };
                    open.zoom = from.pan([drag.dx, drag.dy], fit, stage);
                    tx.instant();
                }
                Phase::Move => {
                    if drag.data == 0.0 {
                        open.row.take();
                        drag.data = 1.0;
                    }
                    open.row.pull(-drag.dx, open.items.len() > 1);
                    tx.live_only();
                }
                Phase::Up if drag.data == 0.0 => {
                    if !drag.cancelled() {
                        let middle = [drag.x - drag.w / 2.0, drag.y - drag.h / 2.0];
                        toggle(app, [middle[0] + offset[0], middle[1] + offset[1]], tx);
                    }
                }
                Phase::Up if !zoomed => {
                    let speed = if drag.cancelled() { 0.0 } else { -drag.velocity()[0] };
                    let way = if drag.cancelled() { 0 } else { open.row.thrown(speed) };
                    let_go(app, tx, way, speed);
                }
                _ => {}
            }
        })
        .on_key(move |app: &mut App, event: &KeyEvent, tx: &mut Tx| {
            let pressed = matches!(&event.key, Key::Enter)
                || matches!(&event.key, Key::Text(typed) if typed == " ");
            if pressed {
                toggle(app, [0.0, 0.0], tx);
            }
            pressed
        });
    frame = match image {
        Some(image) => frame
            .child(el().key("pixels").size(w, h).pixels_fit(image.pixels(), SurfaceFit::Fill))
            .child(edge(app, [w, h])),
        None => frame.fill(c.surface),
    };
    with_menu(app, "viewer-menu", frame, item, open.thread.as_ref())
}

fn video(app: &App, open: &Open, frame: Frame) -> El {
    let stage = frame.stage;
    let item = open.item();
    let mut slot = open.player.borrow_mut();
    if slot.is_none()
        && let Some(player) = media::player(app, &item.source, false)
    {
        // Rune starts videos muted.
        player.set_muted(false);
        playback::toggle(app, &player);
        *slot = Some(player);
    }
    let player = slot.clone();
    drop(slot);
    if let Some(PlayerState::Failed(_)) = player.as_ref().map(Player::state) {
        let failed = failure(app, item, t!(app, "This video could not be loaded."), stage);
        return tied(failed, item);
    }
    let [w, h] = fit(app, open, frame);
    let mut frame = tied(place([w, h], [0.0, 0.0], stage), item).fill(app.colors.surface);
    if let Some(still) = media::poster(app, &item.source) {
        frame = frame.child(
            el().key("still").absolute(0.0, 0.0).size(w, h).video(&still, SurfaceFit::Fill).inert(),
        );
    }
    let Some(player) = player else { return frame };
    let pressed = player.clone();
    let screen =
        el().key("video").absolute(0.0, 0.0).size(w, h).video(&player, SurfaceFit::Fill).on_press(
            move |app: &mut App, _: &mut Tx| {
                playback::toggle(app, &pressed);
                media::changed(app);
            },
        );
    let controls = controls(app, &player).absolute(8.0, h - 44.0).w((w - 16.0).max(0.0));
    with_menu(app, "viewer-menu", frame.child(screen).child(controls), item, open.thread.as_ref())
}

/// Play, the position and the sound, on one line over a video.
fn controls(app: &App, player: &Player) -> El {
    let toggled = player.clone();
    row()
        .key("controls")
        .h(36.0)
        .px(4.0)
        .gap(8.0)
        .items_center()
        .radius(8.0)
        .fill(app.colors.canvas.alpha(0.7))
        .child(
            playback::play_button(app, "play", player.is_playing())
                .on_press(move |app, _| {
                    playback::toggle(app, &toggled);
                    media::changed(app);
                })
                .build(app),
        )
        .child(playback::progress(app, "video", player).pr(4.0))
        .children((player.has_sound() == Some(true)).then(|| mute(app, player)))
}

fn mute(app: &App, player: &Player) -> El {
    let (muted, player) = (player.muted(), player.clone());
    let (glyph, label) =
        if muted { (Icon::VolumeX, t!(app, "Unmute")) } else { (Icon::Volume2, t!(app, "Mute")) };
    Button::icon(glyph, label)
        .key("mute")
        .kind(ButtonKind::Ghost)
        .size(ButtonSize::Compact)
        .on_press(move |app, _| {
            player.set_muted(!muted);
            media::changed(app);
        })
        .build(app)
}

fn failure(app: &App, item: &Media, line: String, stage: [f32; 2]) -> El {
    let c = &app.colors;
    let size = [stage[0].min(400.0) - 32.0, 140.0];
    let source = item.source.clone();
    let retry =
        Button::new(t!(app, "Retry")).key("retry").size(ButtonSize::Sm).on_press(move |app, _| {
            if let Some(open) = &app.get::<Viewer>().open {
                open.player.take();
            }
            media::retry(app, &source);
        });
    // The browser may play what this cannot, and shows a page that only looked like a video.
    let original = match &item.source {
        Source::Url(url) if item.video => {
            let url = url.clone();
            let button = Button::new(t!(app, "Open original")).key("open").size(ButtonSize::Sm);
            Some(button.on_press(move |app, tx| t3_ui::open_link(app, tx, &url)).build(app))
        }
        _ => None,
    };
    place(size, [0.0, 0.0], stage).fill(c.surface).child(
        col()
            .size(size[0], size[1])
            .padding(20.0)
            .gap(12.0)
            .center()
            .child(
                text(line).font(font::BODY).color(c.text_muted).align(rune::Align::Center).wrap(),
            )
            .child(row().gap(8.0).child(retry.build(app)).children(original)),
    )
}

fn key(app: &mut App, event: &KeyEvent, frame: Frame, tx: &mut Tx) -> bool {
    let Some(open) = &app.get::<Viewer>().open else { return false };
    let (video, fit, stage) = (open.item().video, fit(app, open, frame), frame.stage);
    let zoomed = open.zoom.is_zoomed();
    let pan = match event.key {
        Key::Left => Some([40.0, 0.0]),
        Key::Right => Some([-40.0, 0.0]),
        Key::Up => Some([0.0, 40.0]),
        Key::Down => Some([0.0, -40.0]),
        _ => None,
    };
    if let Some(by) = pan.filter(|_| zoomed) {
        zoom(app, |zoom| zoom.pan(by, fit, stage));
        tx.motion(motion::CONTROL);
        return true;
    }
    match &event.key {
        Key::Left => step(app, tx, -1),
        Key::Right => step(app, tx, 1),
        Key::Text(typed) if !video => {
            let change: fn(Zoom) -> f32 = match &**typed {
                "+" | "=" => |zoom| zoom.scale * 1.5,
                "-" => |zoom| zoom.scale / 1.5,
                "0" => |_| 1.0,
                _ => return false,
            };
            zoom(app, |zoom| zoom.to(change(zoom), [0.0, 0.0], fit, stage));
            tx.motion(motion::CONTROL);
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod attachment_tests {
    use super::*;
    use t3_core::{Route, SideThread};

    #[test]
    fn a_download_only_targets_the_original_visible_conversation() {
        let mut app = App::default();
        let target = ThreadRef { environment: "one".into(), thread: "chat".into() };
        let other = ThreadRef { environment: "two".into(), ..target.clone() };
        app.route = Route::Thread(target.clone());
        assert!(showing_chat(&app, &target));
        app.route = Route::Thread(other);
        assert!(!showing_chat(&app, &target));
        app.insert(SideThread(Some(target.clone())));
        assert!(showing_chat(&app, &target));
    }

    #[test]
    fn a_pop_out_receives_its_download_only_while_open() {
        let mut app = App::default();
        let mut tx = Tx::default();
        let target = ThreadRef { environment: "one".into(), thread: "chat".into() };
        let key: t3_core::WindowKey = "extra".into();
        app.add_window(&mut tx, key.clone(), Route::Thread(target.clone()));
        app.insert(Vec::<ThreadRef>::new());
        app.on::<AttachFiles>(|app, _, files| {
            app.get_mut::<Vec<ThreadRef>>().push(files.thread.clone())
        });
        let attach = |app: &mut App, tx: &mut Tx| {
            finish_add(app, tx, Some(key.clone()), target.clone(), Ok("image.png".into()))
        };
        attach(&mut app, &mut tx);
        assert_eq!(app.get::<Vec<ThreadRef>>().len(), 1);
        app.remove_window(&mut tx, &key);
        app.route = Route::Thread(target.clone());
        attach(&mut app, &mut tx);
        assert_eq!(app.get::<Vec<ThreadRef>>(), &[target]);
    }
}

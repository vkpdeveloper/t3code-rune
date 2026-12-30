//! Pictures and site icons, fetched and decoded away from the window.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use rune::image::Image;
use rune::{AppHandle, ImageCache, ImageLimits, Tx};
use serde_json::{Value, json};
use t3_core::intent::PictureSource;
use t3_core::{App, EnvironmentId, ThreadRef};

use crate::attached;
use crate::links;
use crate::page::Page;
use crate::paths;
use crate::state::State;

const PICTURE_LIMIT: u64 = 32 * 1024 * 1024;
const ICON_LIMIT: u64 = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(20);
const KEPT: usize = 200;
const KEPT_BYTES: usize = 32 * 1024 * 1024;
/// Let a screenful of pictures exceed the budget without constantly reloading them.
const IN_USE: Duration = Duration::from_secs(10);

enum File {
    Picture(Vec<u8>),
    Video,
}

/// A signed upload keeps its resource when enlarged so the viewer can save it and never
/// caches its pixels under a public URL.
pub struct OpenUpload {
    pub picture: t3_core::intent::OpenPicture,
    pub environment: EnvironmentId,
    pub resource: Value,
}

type Upload = (EnvironmentId, Value);

/// An image in a review can fail either during the download or while decoding the bytes.
pub enum ImagePreview {
    Loading,
    Ready(Image),
    Unavailable,
}

enum Picture {
    Loading,
    Ready(Image, Option<Upload>, Instant, u64),
    /// It turned out to be a video, which is played rather than decoded here.
    Video(Instant),
    Failed(Instant),
}

pub struct Media {
    handle: Option<AppHandle<App>>,
    cache: ImageCache,
    pictures: RefCell<HashMap<String, Picture>>,
    /// Counts what arrived, for the caches of rows that show it.
    pub arrived: Cell<u64>,
}

impl Media {
    pub fn new(app: &App) -> Self {
        let handle = app.handle.clone();
        let waker = handle.clone();
        let cache = ImageCache::new(Arc::new(move || {
            if let Some(handle) = &waker {
                handle.update(|app: &mut App, _: &mut Tx| arrived(app));
            }
        }));
        // Keep full resolution and playback, but decode large animations a few frames ahead.
        let limits = ImageLimits::new().with_stream_animations_over(4 * 1024 * 1024);
        let cache = cache.with_default_limits(limits);
        Self { handle, cache, pictures: RefCell::default(), arrived: Cell::new(0) }
    }

    pub fn get(&self, key: &str) -> Option<Image> {
        match self.preview(key) {
            ImagePreview::Ready(image) => Some(image),
            _ => None,
        }
    }

    /// Readiness tag for a single media key so unrelated arrivals do not bust other messages' memos.
    pub fn key_state(&self, key: &str) -> (u8, u64) {
        match self.pictures.borrow().get(key) {
            None => (0, 0),
            Some(Picture::Loading) => (1, 0),
            Some(Picture::Ready(image, _, _, generation)) => {
                if image.is_ready() {
                    if image.error().is_none() { (2, *generation) } else { (3, *generation) }
                } else {
                    (4, *generation)
                }
            }
            Some(Picture::Video(_)) => (5, 0),
            Some(Picture::Failed(_)) => (6, 0),
        }
    }

    pub fn preview(&self, key: &str) -> ImagePreview {
        match self.pictures.borrow().get(key) {
            Some(Picture::Loading) => ImagePreview::Loading,
            Some(Picture::Ready(image, ..)) if image.error().is_none() => {
                if image.is_ready() {
                    ImagePreview::Ready(image.clone())
                } else {
                    ImagePreview::Loading
                }
            }
            _ => ImagePreview::Unavailable,
        }
    }

    pub fn upload(&self, key: &str) -> Option<Upload> {
        match self.pictures.borrow().get(key) {
            Some(Picture::Ready(_, upload, ..)) => upload.clone(),
            _ => None,
        }
    }

    pub fn is_video(&self, key: &str) -> bool {
        matches!(self.pictures.borrow().get(key), Some(Picture::Video(_)))
    }

    /// False when it is already here, on its way or known to be missing.
    fn begin(&self, key: &str) -> bool {
        let mut pictures = self.pictures.borrow_mut();
        if let Some(known) = pictures.get_mut(key) {
            if let Picture::Ready(_, _, used, _) | Picture::Video(used) | Picture::Failed(used) =
                known
            {
                *used = Instant::now();
            }
            return false;
        }
        if pictures.len() >= KEPT {
            pictures.retain(
                |_, picture| !matches!(picture, Picture::Failed(used) if used.elapsed() >= IN_USE),
            );
        }
        pictures.insert(key.to_owned(), Picture::Loading);
        true
    }

    fn finish(&self, key: String, file: Option<File>, upload: Option<Upload>) {
        let now = Instant::now();
        let generation = self.arrived.get() + 1;
        let picture = match file {
            Some(File::Picture(bytes)) => {
                let image = if key.starts_with("icon ") {
                    self.cache.load_scaled(bytes, 16.0, 3.0)
                } else {
                    self.cache.load(bytes)
                };
                Picture::Ready(image, upload, now, generation)
            }
            Some(File::Video) => Picture::Video(now),
            None => Picture::Failed(now),
        };
        self.pictures.borrow_mut().insert(key, picture);
        self.arrived.set(generation);
    }

    pub(super) fn trim(&self) {
        self.trim_to(KEPT_BYTES);
    }

    fn trim_to(&self, budget: usize) {
        let mut pictures = self.pictures.borrow_mut();
        // Rune shares the backing pixels of identical images, even across threads.
        let mut seen = HashSet::new();
        let mut bytes = 0;
        for (key, picture) in pictures.iter() {
            bytes += key.capacity();
            if let Picture::Ready(image, ..) = picture
                && seen.insert(image.id())
            {
                bytes += image.decoded_bytes();
            }
        }
        let count = pictures.len();
        if count > KEPT || bytes > budget {
            pictures.retain(|_, picture| match picture {
                Picture::Loading => true,
                Picture::Ready(image, _, used, _) => !image.is_ready() || used.elapsed() < IN_USE,
                Picture::Failed(used) | Picture::Video(used) => used.elapsed() < IN_USE,
            });
            if pictures.len() < count {
                self.arrived.set(self.arrived.get() + 1);
            }
        }
    }

    fn fetch(&self, key: String, url: String, limit: u64, upload: Option<Upload>) {
        let Some(handle) = self.handle.clone() else { return };
        std::thread::spawn(move || {
            let file = download(&url, limit);
            handle.update(move |app: &mut App, _: &mut Tx| {
                app.get::<State>().media.finish(key, file, upload);
            });
        });
    }

    pub fn want_icon(&self, host: &str) {
        let key = icon_key(host);
        if self.begin(&key) {
            self.fetch(key, format!("https://{host}/favicon.ico"), ICON_LIMIT, None);
        }
    }

    #[cfg(test)]
    pub(crate) fn mark_failed(&self, key: String) {
        self.finish(key, None, None);
    }
}

/// Forgets what did not load, so it is asked for again.
pub fn reconnected(app: &mut App) {
    let media = &app.get::<State>().media;
    media.pictures.borrow_mut().retain(|_, picture| !matches!(picture, Picture::Failed(_)));
    arrived(app);
}

fn arrived(app: &mut App) {
    let media = &app.get::<State>().media;
    media.trim();
    media.arrived.set(media.arrived.get() + 1);
}

pub fn icon_key(host: &str) -> String {
    format!("icon {host}")
}

pub fn want(
    app: &App,
    key: String,
    source: &str,
    root: Option<&str>,
    thread: Option<&ThreadRef>,
    page: Option<&Page<'_>>,
) {
    let media = &app.get::<State>().media;
    if !media.begin(&key) {
        return;
    }
    match links::image_source(source, root) {
        Some(PictureSource::Direct(url))
            if url.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("data:")) =>
        {
            media.finish(key, written_out(&url).map(File::Picture), None);
        }
        Some(PictureSource::Direct(url)) => {
            match page.and_then(|page| Some((page, attached::asked(page, &url)?))) {
                Some((page, (resource, address))) => {
                    sign(app, &page.environment.into(), key, resource, Some(address));
                }
                None => media.fetch(key, url, PICTURE_LIMIT, None),
            }
        }
        Some(PictureSource::Host { path, relative }) => match thread {
            Some(thread) => {
                let mut resource =
                    json!({ "_tag": "media-file", "threadId": &*thread.thread, "path": path });
                if relative {
                    resource["hostOnly"] = true.into();
                }
                sign(app, &thread.environment, key, resource, None);
            }
            None => media.finish(key, None, None),
        },
        None => media.finish(key, None, None),
    }
}

/// Asks a server for an address a file can be read from. `otherwise` is where to look without one.
fn sign(
    app: &App,
    environment: &EnvironmentId,
    key: String,
    resource: Value,
    otherwise: Option<String>,
) {
    let payload = json!({ "resource": resource });
    let server = environment.clone();
    app.call(environment, "assets.createUrl", payload, move |app, _, reply| {
        let base = app.environments.get(&server).map(|e| e.http_base.clone());
        let url = reply.ok().as_ref().and_then(|reply| {
            Some(format!("{}{}", base?.trim_end_matches('/'), reply.get("relativeUrl")?.as_str()?))
        });
        let media = &app.get::<State>().media;
        match (url, otherwise) {
            (Some(url), fallback) => {
                media.fetch(key, url, PICTURE_LIMIT, fallback.map(|_| (server, resource)))
            }
            (None, Some(url)) => media.fetch(key, url, PICTURE_LIMIT, None),
            (None, None) => media.finish(key, None, None),
        }
    });
}

fn download(url: &str, limit: u64) -> Option<File> {
    let request = ureq::get(url).config().timeout_global(Some(TIMEOUT)).build();
    let body = request.call().ok()?.into_body();
    if body.mime_type().is_some_and(|kind| kind.starts_with("video/")) {
        return Some(File::Video);
    }
    body.into_with_config().limit(limit).read_to_vec().ok().map(File::Picture)
}

/// The bytes a `data:` address spells out.
pub fn written_out(url: &str) -> Option<Vec<u8>> {
    let (kind, data) = url.get(5..)?.split_once(',')?;
    if kind.to_ascii_lowercase().ends_with(";base64") {
        let engine = base64::engine::general_purpose::STANDARD;
        let data: String = data.chars().filter(|c| !c.is_whitespace()).collect();
        return engine.decode(paths::percent_decode(&data)).ok();
    }
    Some(paths::percent_decode(data).into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn middle_clicking_a_linked_picture_opens_its_destination_once() {
        let mut app = App::default();
        crate::register(&mut app);
        let media = &app.get::<State>().media;
        let image = media.cache.rgba(64, 64, vec![255; 64 * 64 * 4]);
        image.wait().unwrap();
        media.pictures.borrow_mut().insert(
            "https://example.org/icon.png".into(),
            Picture::Ready(image, None, Instant::now(), 0),
        );
        let mut rt = rune::Runtime::new(
            app,
            |app, cx| {
                let body = "[![Icon](https://example.org/icon.png)](https://example.org/docs)";
                crate::markdown(app, cx, "message", body, false, None)
            },
            (300.0, 120.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        for button in [rune::PointerButton::Primary, rune::PointerButton::Middle] {
            rt.pointer_move(24.0, 24.0);
            rt.button_down(24.0, 24.0, button);
            rt.button_up(24.0, 24.0, button);
            rt.frame(1.0);
            assert_eq!(rt.take_url_requests(), ["https://example.org/docs"], "{button:?}");
        }
    }

    #[test]
    fn a_failed_review_image_stays_failed_across_redraws() {
        let media = Media::new(&App::default());
        assert!(media.begin("missing"));
        assert!(matches!(media.preview("missing"), ImagePreview::Loading));
        assert!(!media.begin("missing"));
        media.finish("missing".into(), None, None);
        assert!(!media.begin("missing"));
        assert!(matches!(media.preview("missing"), ImagePreview::Unavailable));

        let image = media.cache.load(b"not a picture".as_slice());
        assert!(image.wait().is_err());
        media
            .pictures
            .borrow_mut()
            .insert("invalid".into(), Picture::Ready(image, None, Instant::now(), 0));
        assert!(matches!(media.preview("invalid"), ImagePreview::Unavailable));
        assert!(!media.begin("invalid"));
    }

    #[test]
    fn budget_counts_shared_pixels_once_and_keeps_visible_and_pending_pictures() {
        let media = Media::new(&App::default());
        let image = media.cache.rgba(4, 4, vec![255; 64]);
        image.wait().unwrap();
        let stale = Instant::now() - IN_USE;
        for key in ["old", "new"] {
            media
                .pictures
                .borrow_mut()
                .insert(key.into(), Picture::Ready(image.clone(), None, stale, 0));
        }
        assert!(!media.begin("new"));
        assert!(media.begin("pending"));
        let budget = image.decoded_bytes() + "oldnewpending".len();
        media.trim_to(budget);
        assert!(media.get("old").is_some());
        media.trim_to(budget - 1);
        assert!(media.get("old").is_none());
        assert!(media.get("new").is_some());
        assert!(!media.begin("pending"));
    }
}

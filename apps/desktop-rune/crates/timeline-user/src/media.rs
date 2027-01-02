//! Pictures and other files from a server or this machine, fetched and decoded off the UI thread
//! and kept while they are in use. What a server sent stays on disk, so a thread that opens again
//! does not download its pictures again.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use rune::image::{
    CacheKey, CachedMeta, ConditionalRequest, FetchResponse, Image, ImageError, PersistentCache,
    PersistentCacheConfig, cache_key_scoped,
};
use rune::{ImageCache, ImageId, ImageLimits, MediaSource, Player, Tx, Waker};
use serde_json::{Value, json};
use t3_core::intent::{PictureArrived, PictureSent};
use t3_core::{App, EnvironmentId, RpcError, ThreadRef};
use t3_store::Attachment;

/// Where a picture, video or file comes from. Two equal sources share one download.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// Something a server gives out a signed address for.
    Asset(EnvironmentId, Arc<str>),
    /// Sent with the bearer token when it is on a connected server.
    Url(Arc<str>),
    /// A file on this machine.
    File(Arc<Path>),
}

impl Source {
    /// A file on a message.
    pub fn attachment(environment: &EnvironmentId, file: &Attachment) -> Self {
        let resource = json!({
            "_tag": "attachment",
            "attachmentId": file.id,
            "fileName": file.name,
            "mimeType": file.mime_type,
            "disposition": "inline",
        });
        Self::resource(environment, &resource)
    }

    /// A picture, video or file the agent can see, by its path on the thread's machine.
    pub fn media_file(thread: &ThreadRef, path: &str) -> Self {
        let resource = json!({ "_tag": "media-file", "threadId": thread.thread, "path": path });
        Self::resource(&thread.environment, &resource)
    }

    /// A picture a message points at. `relative` ones were written against the workspace.
    pub(crate) fn written(thread: &ThreadRef, path: &str, relative: bool) -> Self {
        if !relative {
            return Self::media_file(thread, path);
        }
        let thread_id = &thread.thread;
        let resource = json!({
            "_tag": "media-file", "threadId": thread_id, "path": path, "hostOnly": true,
        });
        Self::resource(&thread.environment, &resource)
    }

    /// Anything `assets.createUrl` accepts (`packages/contracts/src/assets.ts`).
    pub fn resource(environment: &EnvironmentId, resource: &Value) -> Self {
        Self::Asset(environment.clone(), resource.to_string().into())
    }

    pub fn url(url: impl Into<Arc<str>>) -> Self {
        Self::Url(url.into())
    }

    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self::File(path.into().into())
    }

    /// Its name on disk, for what never changes on the server.
    fn fixed_key(&self) -> Option<CacheKey> {
        let Self::Asset(environment, resource) = self else { return None };
        let asked: Value = serde_json::from_str(resource).ok()?;
        match asked["_tag"].as_str()? {
            "attachment" => Some(attachment_key(environment, asked["attachmentId"].as_str()?)),
            "tool-output-image" | "bot-pet-sheet" => Some(cache_key_scoped(environment, resource)),
            _ => None,
        }
    }

    /// Its name on disk, for a file that can change. The server names each `revision` of it.
    fn revision_key(&self, revision: &str) -> Option<CacheKey> {
        let Self::Asset(environment, resource) = self else { return None };
        Some(cache_key_scoped(environment, &format!("{resource} {revision}")))
    }
}

/// The server may tell a sent file's name or type differently, so only its id counts.
fn attachment_key(environment: &EnvironmentId, id: &str) -> CacheKey {
    cache_key_scoped(environment, &format!("attachment {id}"))
}

#[derive(Clone)]
pub enum Picture {
    /// With its size once the server has told it.
    Loading(Option<[f32; 2]>),
    Ready(Image),
    Failed(String),
}

impl Picture {
    /// Width and height as it was made, however small it was decoded.
    pub fn natural_size(&self) -> Option<[f32; 2]> {
        match self {
            Self::Loading(size) => *size,
            Self::Ready(image) => image.intrinsic_size(),
            Self::Failed(_) => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Loads {
    loaded: RefCell<Loaded>,
    revision: Cell<u64>,
}

#[derive(Default)]
struct Loaded {
    cache: Option<ImageCache>,
    /// The cache's names for sources that are not kept on disk. Counted rather than hashed, so two
    /// never meet.
    names: HashMap<Source, u64>,
    /// Pictures from the composer, until they are on disk.
    sent: HashMap<CacheKey, Arc<[u8]>>,
    /// Sources that were looked for on disk and have to come from their server.
    unsaved: HashSet<Source>,
    addresses: HashMap<Source, Address>,
    images: HashMap<(Source, u32), Held>,
    posters: HashMap<Source, (Player, Instant)>,
}

struct Held {
    image: Image,
    used: Instant,
    /// Only the disk was asked for it.
    disk_only: bool,
}

impl Held {
    fn new(image: Image) -> Self {
        Self { image, used: Instant::now(), disk_only: false }
    }
}

impl Loaded {
    fn cache(&mut self, waker: Waker) -> &ImageCache {
        self.cache.get_or_insert_with(|| {
            let cache = ImageCache::new(waker);
            let config = PersistentCacheConfig::new().with_max_bytes(SAVED_BYTES);
            // Without a disk to write to, pictures are downloaded each time.
            let saved = private_folder().ok();
            match saved.and_then(|folder| PersistentCache::open_dir(folder, config).ok()) {
                Some(saved) => cache.with_persistent_cache(saved),
                None => cache,
            }
        })
    }
}

/// Where pictures are kept, closed to other users of this machine like the saved threads.
fn private_folder() -> std::io::Result<PathBuf> {
    let folder = t3_prefs::state_dir().join("chat-pictures");
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(true).create(&folder)?;
    Ok(folder)
}

#[derive(Clone)]
enum Address {
    Asking,
    At { url: String, until: i64, size: Option<[f32; 2]>, revision: Option<String> },
    Failed(String),
}

/// An address ready to be fetched, with the token its server wants.
#[derive(Clone)]
pub(crate) enum Place {
    Web { url: String, token: Option<String> },
    File(Arc<Path>),
}

const KEPT_BYTES: usize = 48 * 1024 * 1024;
const SAVED_BYTES: u64 = 256 * 1024 * 1024;
/// Pictures drawn this recently stay whatever they weigh, or a full screen of them would reload
/// on every frame.
const IN_USE: Duration = Duration::from_secs(10);
const SHARPNESS: f32 = 2.0;

/// Goes up when a picture arrives or fails, and when the viewer opens, closes or moves. Part of
/// the key of any memoised row that draws one.
pub fn revision(app: &App) -> u64 {
    app.try_get::<Loads>().map_or(0, |media| media.revision.get())
}

pub(crate) fn changed(app: &App) {
    if let Some(media) = app.try_get::<Loads>() {
        media.revision.set(media.revision.get() + 1);
    }
}

/// Runs the view again once something loads on another thread.
pub(crate) fn waker(app: &App) -> Option<Waker> {
    let handle = app.handle.clone()?;
    Some(Arc::new(move || {
        handle.update(|app: &mut App, tx: &mut Tx| {
            changed(app);
            app.emit(tx, PictureArrived);
        });
    }))
}

/// Forgets addresses a connection left unanswered or refused, so they are asked for again.
pub(crate) fn reconnected(app: &App, environment: &str) {
    let mut loaded = app.get::<Loads>().loaded.borrow_mut();
    loaded.addresses.retain(|source, address| {
        !matches!(source, Source::Asset(at, _) if &**at == environment)
            || matches!(address, Address::At { .. })
    });
    drop(loaded);
    changed(app);
}

/// A picture, loading it if this is the first time it is drawn. `side` is the longest side it is
/// drawn at, in points, and decodes it no larger than that; None gives it whole. Call it from a
/// view: the window redraws when the answer changes.
pub fn image(app: &App, source: &Source, side: Option<f32>) -> Picture {
    let media = app.get::<Loads>();
    let slot = (source.clone(), side.map_or(0, |side| side.ceil() as u32));
    if let Some(known) = held(app, &slot) {
        return known;
    }
    let Some(waker) = waker(app) else { return Picture::Loading(None) };
    let fixed = source.fixed_key();
    let on_disk = fixed.filter(|_| !media.loaded.borrow().unsaved.contains(source));
    let (key, place) = match on_disk {
        Some(key) => (Some(key), None),
        None => match place(app, source) {
            Ok(Some(place)) => (fixed.or_else(|| revision_key(app, source)), Some(place)),
            Ok(None) => return Picture::Loading(None),
            Err(reason) => return Picture::Failed(reason),
        },
    };
    let mut loaded = media.loaded.borrow_mut();
    let disk_only = place.is_none();
    let sent = key.and_then(|key| loaded.sent.get(&key).cloned());
    let load = move |most: usize| match (sent, place) {
        (Some(bytes), _) => Ok(bytes),
        (None, Some(place)) => read(&place, most).map(Arc::from).map_err(ImageError),
        (None, None) => Err(ImageError("not on disk".into())),
    };
    let limits = ImageLimits::new().with_stream_animations_over(4 << 20);
    let image = if let Some(key) = key {
        // The key names these exact bytes, so what is on disk never goes stale.
        let load = move |asked: ConditionalRequest| {
            let bytes = load(asked.max_bytes)?;
            Ok(FetchResponse::Fresh {
                bytes,
                etag: None,
                last_modified: None,
                cache_control: None,
                content_type: None,
            })
        };
        let cache = loaded.cache(waker);
        match side {
            Some(side) => cache.fetch_persistent_scaled(key, side.ceil(), SHARPNESS, load),
            None => cache.fetch_persistent_with_limits(key, limits, load),
        }
    } else {
        let count = loaded.names.len() as u64;
        let name = *loaded.names.entry(source.clone()).or_insert(count);
        let mut id: ImageId = [0; 32];
        id[..8].copy_from_slice(&name.to_le_bytes());
        let cache = loaded.cache(waker);
        match side {
            Some(side) => cache.fetch_keyed_scaled(id, side.ceil(), SHARPNESS, load),
            None => cache.fetch_keyed_with_limits(id, limits, load),
        }
    };
    loaded.images.insert(slot.clone(), Held { disk_only, ..Held::new(image) });
    trim(&mut loaded.images);
    drop(loaded);
    held(app, &slot).unwrap_or(Picture::Loading(None))
}

/// A picture that was asked for before. None too when the disk did not have it.
fn held(app: &App, slot: &(Source, u32)) -> Option<Picture> {
    let mut loaded = app.get::<Loads>().loaded.borrow_mut();
    let held = loaded.images.get_mut(slot)?;
    held.used = Instant::now();
    let error = held.image.error().map(|error| error.0.clone());
    if error.is_some() && held.disk_only {
        loaded.images.remove(slot);
        loaded.unsaved.insert(slot.0.clone());
        return None;
    }
    if let Some(error) = error {
        return Some(Picture::Failed(error));
    }
    if held.image.is_ready() {
        let image = held.image.clone();
        loaded.unsaved.remove(&slot.0);
        return Some(Picture::Ready(image));
    }
    drop(loaded);
    Some(Picture::Loading(size_of(app, &slot.0)))
}

/// Width and height as it was made, once any version of it or the server has told. Loads nothing.
pub fn natural_size(app: &App, source: &Source) -> Option<[f32; 2]> {
    let loaded = any_loaded(app, source).and_then(|image| image.intrinsic_size());
    loaded.or_else(|| size_of(app, source))
}

/// Keeps a picture the person sent, so showing it in the message does not download it.
pub(crate) fn sent(app: &App, picture: &PictureSent) {
    let Some(waker) = waker(app) else { return };
    let key = attachment_key(&picture.environment, &picture.id);
    let bytes = Arc::clone(&picture.bytes);
    let mut loaded = app.get::<Loads>().loaded.borrow_mut();
    let Some(saved) = loaded.cache(waker).persistent_cache().cloned() else { return };
    loaded.sent.insert(key, Arc::clone(&bytes));
    drop(loaded);
    let save = move || {
        let about = CachedMeta::from_headers(None, None, None, None, None)?;
        saved.put(key, &bytes, about).ok()
    };
    away(app, save, move |app, _, _| {
        app.get::<Loads>().loaded.borrow_mut().sent.remove(&key);
    });
}

/// Deletes the pictures on disk, which are not told apart by the machine they came from.
pub(crate) fn forget(app: &App) {
    let Some(waker) = waker(app) else { return };
    let saved = app.get::<Loads>().loaded.borrow_mut().cache(waker).persistent_cache().cloned();
    let Some(saved) = saved else { return };
    away(app, move || saved.clear().ok(), |_, _, _| {});
}

/// The sharpest version already here, for the moment before the whole picture is.
pub(crate) fn any_loaded(app: &App, source: &Source) -> Option<Image> {
    let loaded = app.get::<Loads>().loaded.borrow();
    let sizes =
        loaded.images.iter().filter(|((from, _), held)| from == source && held.image.is_ready());
    let largest = sizes.max_by_key(|((_, side), _)| if *side == 0 { u32::MAX } else { *side });
    largest.map(|(_, held)| held.image.clone())
}

/// Keeps a picture another feature has already loaded, so showing it whole does not load it again.
pub(crate) fn keep(app: &App, source: &Source, image: Image) {
    let slot = (source.clone(), 0);
    app.get::<Loads>().loaded.borrow_mut().images.entry(slot).or_insert(Held::new(image));
}

/// Marks originals as being looked at, which keeps them when others load.
pub(crate) fn in_use(app: &App, sources: &[Source]) {
    let mut loaded = app.get::<Loads>().loaded.borrow_mut();
    for source in sources {
        if let Some(held) = loaded.images.get_mut(&(source.clone(), 0)) {
            held.used = Instant::now();
        }
    }
}

/// Only the viewer requests originals. Keep the smaller timeline thumbnails for the return flight.
pub(crate) fn release_original(app: &App, source: &Source) {
    app.get::<Loads>().loaded.borrow_mut().images.remove(&(source.clone(), 0));
}

/// Tries again after a failure.
pub fn retry(app: &App, source: &Source) {
    let mut loaded = app.get::<Loads>().loaded.borrow_mut();
    loaded.addresses.remove(source);
    loaded.images.retain(|(from, _), held| from != source || held.image.error().is_none());
    loaded.posters.remove(source);
    drop(loaded);
    changed(app);
}

fn trim(images: &mut HashMap<(Source, u32), Held>) {
    let mut total: usize = images.values().map(|held| held.image.decoded_bytes()).sum();
    while total > KEPT_BYTES {
        let idle = images.iter().filter(|(_, held)| held.used.elapsed() > IN_USE);
        let Some(oldest) = idle.min_by_key(|(_, held)| held.used).map(|(slot, _)| slot.clone())
        else {
            return;
        };
        // A decoder can finish between the two size reads.
        total = total
            .saturating_sub(images.remove(&oldest).map_or(0, |held| held.image.decoded_bytes()));
    }
}

/// Whether a picture is still on its way, or the address to get it from.
pub fn is_loading(app: &App) -> bool {
    let loaded = app.get::<Loads>().loaded.borrow();
    let loads = |held: &Held| !held.image.is_ready() && held.image.error().is_none();
    loaded.images.values().any(loads)
        || loaded.addresses.values().any(|address| matches!(address, Address::Asking))
}

/// Whether the server has said it cannot give an address for it.
pub(crate) fn is_refused(app: &App, source: &Source) -> bool {
    let loaded = app.get::<Loads>().loaded.borrow();
    matches!(loaded.addresses.get(source), Some(Address::Failed(_)))
}

pub(crate) fn trim_idle(app: &App) {
    let mut loaded = app.get::<Loads>().loaded.borrow_mut();
    trim(&mut loaded.images);
    loaded.posters.retain(|_, (_, used)| used.elapsed() < IN_USE);
}

/// A video that is never played, only drawn: it shows its first frame. `Thumbnails` would be the
/// tool for this, but it does not work on Linux.
pub(crate) fn poster(app: &App, source: &Source) -> Option<Player> {
    let media = app.get::<Loads>();
    if let Some((still, used)) = media.loaded.borrow_mut().posters.get_mut(source) {
        *used = Instant::now();
        return Some(still.clone());
    }
    let still = player(app, source, false)?;
    still.preload();
    let mut loaded = media.loaded.borrow_mut();
    // Each poster holds a decoder. Keep those still in view during fast scrolling.
    loaded.posters.retain(|_, (_, used)| used.elapsed() < IN_USE);
    loaded.posters.insert(source.clone(), (still.clone(), Instant::now()));
    Some(still)
}

pub(crate) fn player(app: &App, source: &Source, sound_only: bool) -> Option<Player> {
    let player = match place(app, source).ok()?? {
        Place::Web { url, token } => {
            let request = Player::request(url);
            let request = match token {
                Some(token) => request.header("Authorization", format!("Bearer {token}")),
                None => request,
            };
            if sound_only { request.audio() } else { request.video() }
        }
        Place::File(path) if sound_only => Player::audio(MediaSource::from(&*path)),
        Place::File(path) => Player::file(&*path),
    };
    player.set_waker(waker(app)?);
    Some(player)
}

fn size_of(app: &App, source: &Source) -> Option<[f32; 2]> {
    match app.get::<Loads>().loaded.borrow().addresses.get(source)? {
        Address::At { size, .. } => *size,
        _ => None,
    }
}

fn revision_key(app: &App, source: &Source) -> Option<CacheKey> {
    match app.get::<Loads>().loaded.borrow().addresses.get(source)? {
        Address::At { revision, .. } => source.revision_key(revision.as_deref()?),
        _ => None,
    }
}

/// Where to fetch `source` right now. `Ok(None)` while the server is being asked.
fn place(app: &App, source: &Source) -> Result<Option<Place>, String> {
    let (environment, resource) = match source {
        Source::File(path) => return Ok(Some(Place::File(path.clone()))),
        Source::Url(url) => return Ok(Some(web(app, url.to_string()))),
        Source::Asset(environment, resource) => (environment, resource),
    };
    let known = app.get::<Loads>().loaded.borrow().addresses.get(source).cloned();
    match known {
        Some(Address::Asking) => return Ok(None),
        Some(Address::Failed(reason)) => return Err(reason),
        Some(Address::At { url, until, .. }) if until > t3_prefs::now_ms() + 5_000 => {
            return Ok(Some(web(app, url)));
        }
        _ => {}
    }
    if app.handle.is_none() || !app.environments.contains_key(environment) {
        return Ok(None);
    }
    app.get::<Loads>().loaded.borrow_mut().addresses.insert(source.clone(), Address::Asking);
    let asked = source.clone();
    ask(app, environment, resource, move |app, tx, answer| {
        let address = answer.unwrap_or_else(Address::Failed);
        app.get::<Loads>().loaded.borrow_mut().addresses.insert(asked, address);
        changed(app);
        app.emit(tx, PictureArrived);
    });
    Ok(None)
}

fn ask(
    app: &App,
    environment: &EnvironmentId,
    resource: &str,
    then: impl FnOnce(&mut App, &mut Tx, Result<Address, String>) + Send + 'static,
) {
    let resource: Value = serde_json::from_str(resource).unwrap_or_default();
    let base = app.environments.get(environment).map(|at| at.http_base.clone()).unwrap_or_default();
    let read = move |answer: Result<Value, RpcError>| {
        let answer = answer.map_err(|error| error.to_string())?;
        let path = answer["relativeUrl"].as_str().ok_or("The server gave no address.")?;
        let side = |name: &str| Some(answer["imageDimensions"][name].as_f64()? as f32);
        Ok(Address::At {
            url: format!("{}{path}", base.trim_end_matches('/')),
            until: answer["expiresAt"].as_f64().unwrap_or_default() as i64,
            size: side("width").zip(side("height")).map(|(width, height)| [width, height]),
            revision: answer["fileRevision"].as_str().map(str::to_owned),
        })
    };
    app.call(
        environment,
        "assets.createUrl",
        json!({ "resource": resource }),
        move |app, tx, answer| {
            then(app, tx, read(answer));
        },
    );
}

fn web(app: &App, url: String) -> Place {
    let ours = app.environments.values().find(|environment| {
        let base = environment.http_base.trim_end_matches('/');
        // The slash keeps the token from a host that only starts with the server's name.
        !base.is_empty() && url.strip_prefix(base).is_some_and(|rest| rest.starts_with('/'))
    });
    let token = ours.map(|environment| environment.access_token.clone());
    Place::Web { url, token: token.filter(|token| !token.is_empty()) }
}

type Fetched = Result<Vec<u8>, String>;

/// Downloads a whole file and hands it to `then` on the UI thread.
pub fn fetch(
    app: &App,
    source: &Source,
    then: impl FnOnce(&mut App, &mut Tx, Fetched) + Send + 'static,
) {
    match source {
        Source::Asset(environment, resource) => {
            ask(app, environment, resource, move |app, tx, address| match address {
                Ok(Address::At { url, .. }) => start(app, web(app, url), then),
                Err(reason) | Ok(Address::Failed(reason)) => then(app, tx, Err(reason)),
                Ok(Address::Asking) => {}
            });
        }
        Source::Url(url) => start(app, web(app, url.to_string()), then),
        Source::File(path) => start(app, Place::File(path.clone()), then),
    }
}

/// A picture at full size, once it is decoded.
pub(crate) fn whole(
    app: &App,
    source: &Source,
    then: impl FnOnce(&mut App, &mut Tx, Result<Image, String>) + Send + 'static,
) {
    fetch(app, source, |app, tx, file| {
        let Some(waker) = waker(app) else { return };
        let bytes = match file {
            Ok(bytes) => bytes,
            Err(why) => return then(app, tx, Err(why)),
        };
        let image = app.get::<Loads>().loaded.borrow_mut().cache(waker).load(bytes);
        let decode = move || match image.wait() {
            Ok(_) => Ok(image),
            Err(error) => Err(error.0.clone()),
        };
        away(app, decode, then);
    });
}

fn start(app: &App, place: Place, then: impl FnOnce(&mut App, &mut Tx, Fetched) + Send + 'static) {
    let Some(handle) = app.handle.clone() else { return };
    std::thread::spawn(move || {
        let file = read(&place, usize::MAX);
        handle.update(move |app: &mut App, tx: &mut Tx| then(app, tx, file));
    });
}

/// Runs `work` on another thread and `then` back on this one.
pub(crate) fn away<T: Send + 'static>(
    app: &App,
    work: impl FnOnce() -> T + Send + 'static,
    then: impl FnOnce(&mut App, &mut Tx, T) + Send + 'static,
) {
    let Some(handle) = app.handle.clone() else { return };
    std::thread::spawn(move || {
        let done = work();
        handle.update(move |app: &mut App, tx: &mut Tx| then(app, tx, done));
    });
}

/// Whether the address is the picture itself.
pub(crate) fn is_written_out(url: &str) -> bool {
    url.get(..5).is_some_and(|start| start.eq_ignore_ascii_case("data:"))
}

/// Shared, so the pictures of a thread do not each open a connection of their own.
static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .build()
        .into()
});

fn read(place: &Place, most: usize) -> Fetched {
    let (url, token) = match place {
        Place::File(path) => return std::fs::read(path).map_err(|error| error.to_string()),
        Place::Web { url, .. } if is_written_out(url) => {
            return t3_markdown::written_out(url)
                .ok_or_else(|| "This image could not be read.".to_owned());
        }
        Place::Web { url, token } => (url, token),
    };
    let mut request = AGENT.get(url);
    if let Some(token) = token {
        request = request.header("Authorization", format!("Bearer {token}"));
    }
    let mut answer = request.call().map_err(|error| error.to_string())?;
    if !answer.status().is_success() {
        let status = answer.status().as_u16();
        return Err(format!("The file could not be fetched (HTTP {status})."));
    }
    let mut bytes = Vec::new();
    let body = answer.body_mut().as_reader();
    body.take((most as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > most {
        return Err("This image is too large to show.".to_owned());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaving_an_original_keeps_its_thumbnail() {
        let mut app = App::default();
        app.insert(Loads::default());
        let src = Source::file("photo.png");
        let cache = ImageCache::new(Arc::new(|| {}));
        let thumbnail = cache.rgba(1, 1, vec![255; 4]);
        let original = cache.rgba(2, 2, vec![255; 16]);
        let held = Held::new(thumbnail.clone());
        app.get::<Loads>().loaded.borrow_mut().images.insert((src.clone(), 1), held);
        keep(&app, &src, original.clone());
        assert_eq!(any_loaded(&app, &src).unwrap().id(), original.id());
        release_original(&app, &src);
        assert_eq!(any_loaded(&app, &src).unwrap().id(), thumbnail.id());
    }
}

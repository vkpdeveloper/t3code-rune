//! The web pages agents linked to, kept for each thread. A finished message is read once, when it
//! is first seen, and what it links to is saved on this device. The card only shows what was saved.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use rune::{Image, ImageCache, Tx};
use serde::{Deserialize, Serialize};
use t3_core::{App, EnvironmentId, Route, ThreadRef, intent};
use t3_markdown::{WebLink, web_links};
use t3_store::{
    DetailChanged, EnvironmentForgotten, Item, ItemBody, Store, file_name, replace_file,
};
use url::Url;

use crate::link_rows;
use crate::page::{self, Page};

/// How long quitting waits for the last writes.
const FLUSH_LIMIT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Link {
    pub url: String,
    /// What the agent called it. None when it wrote only the address.
    words: Option<String>,
    /// When the newest message with it began, and its last place in that message.
    posted: (i64, usize),
    /// None until the page has answered.
    page: Option<Page>,
}

impl Link {
    pub fn title(&self) -> String {
        let page = self.page.as_ref().and_then(|page| page.title.clone());
        let named = page.or_else(|| self.words.clone());
        named.or_else(|| page::host(&self.url)).unwrap_or_else(|| self.url.clone())
    }
}

#[derive(Default)]
struct Known {
    /// The newest message first, and of one message the last link first: that is often the result.
    links: Vec<Link>,
    /// The newest change to the thread's items that was looked at.
    revision: u64,
}

pub(crate) struct Links {
    folder: PathBuf,
    threads: HashMap<ThreadRef, Known>,
    /// Pages asked for since the app started. One that did not answer waits for the next start.
    asked: HashSet<(ThreadRef, String)>,
    /// The icons of `threads`, by the address of the page.
    icons: HashMap<String, Image>,
    pictures: ImageCache,
    writes: Option<Sender<Write>>,
}

enum Write {
    Thread(PathBuf, Vec<u8>),
    Forget(PathBuf),
    /// Answers once everything before it is written.
    Flush(Sender<()>),
}

pub(crate) fn register(app: &mut App) {
    register_in(app, t3_prefs::state_dir().join("thread-links"));
}

fn register_in(app: &mut App, folder: PathBuf) {
    let handle = app.handle.clone();
    let wake = move || {
        if let Some(handle) = &handle {
            handle.update(|_: &mut App, tx: &mut Tx| tx.instant());
        }
    };
    app.insert(Links {
        folder,
        threads: HashMap::new(),
        asked: HashSet::new(),
        icons: HashMap::new(),
        pictures: ImageCache::new(Arc::new(wake)),
        writes: None,
    });
    // Before the first frame of the thread, and also when its machine is out of reach.
    app.on::<intent::Navigate>(|app, _, to| {
        if let Route::Thread(thread) = &to.0 {
            load(app, thread);
        }
    });
    app.on::<DetailChanged>(|app, _, changed| remember(app, &changed.0));
    app.on::<EnvironmentForgotten>(|app, _, forgotten| forget(app, &forgotten.0));
}

/// The thread's links, the last one posted first.
pub(crate) fn of<'a>(app: &'a App, thread: &ThreadRef) -> &'a [Link] {
    app.get::<Links>().threads.get(thread).map_or(&[], |known| &known.links)
}

pub(crate) fn icon<'a>(app: &'a App, link: &Link) -> Option<&'a Image> {
    app.get::<Links>().icons.get(&link.url)
}

fn machine(folder: &Path, environment: &EnvironmentId) -> PathBuf {
    folder.join(file_name(environment))
}

fn file(folder: &Path, thread: &ThreadRef) -> PathBuf {
    machine(folder, &thread.environment).join(file_name(&thread.thread) + ".json")
}

fn load(app: &mut App, thread: &ThreadRef) {
    let state = app.get_mut::<Links>();
    if state.threads.contains_key(thread) {
        return;
    }
    let saved = fs::read(file(&state.folder, thread)).ok();
    let links = saved.and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let known = Known { links: links.unwrap_or_default(), revision: 0 };
    for link in &known.links {
        if let Some(png) = link.page.as_ref().and_then(Page::icon) {
            state.icons.insert(link.url.clone(), state.pictures.load(png));
        }
    }
    state.threads.insert(thread.clone(), known);
}

/// Adds what the messages that changed since the last look link to.
fn remember(app: &mut App, thread: &ThreadRef) {
    load(app, thread);
    let seen = app.get::<Links>().threads[thread].revision;
    let Some(detail) = app.get::<Store>().detail(thread) else { return };
    let changed: Vec<Arc<Item>> =
        detail.items().filter(|item| item.revision > seen).cloned().collect();
    let state = app.get_mut::<Links>();
    let Some(known) = state.threads.get_mut(thread) else { return };
    let mut is_new = false;
    for item in changed {
        known.revision = known.revision.max(item.revision);
        // One that is still being written changes again when it is done.
        if let ItemBody::AssistantMessage(message) = &item.body
            && !message.streaming
        {
            let began = item.started_at.unwrap_or(item.updated_at).0;
            is_new |= add(&mut known.links, began, web_links(&message.text));
        }
    }
    if is_new {
        save(state, thread);
    }
}

/// Whether a message added or moved a link. One that is known moves up to its last mention.
fn add(links: &mut Vec<Link>, began: i64, found: Vec<WebLink>) -> bool {
    let before = links.clone();
    for (place, link) in found.into_iter().enumerate() {
        let Ok(url) = Url::parse(&link.url).map(String::from) else { continue };
        let words = page::words(&link.words).filter(|_| link.words != link.url);
        let posted = (began, place);
        match links.iter_mut().find(|known| known.url == url) {
            Some(known) => {
                if posted > known.posted {
                    known.posted = posted;
                    known.words = words.or(known.words.take());
                }
            }
            None => links.push(Link { url, words, posted, page: None }),
        }
    }
    links.sort_by_key(|link| Reverse(link.posted));
    *links != before
}

fn save(state: &mut Links, thread: &ThreadRef) {
    let Some(known) = state.threads.get(thread) else { return };
    let Ok(bytes) = serde_json::to_vec(&known.links) else { return };
    let path = file(&state.folder, thread);
    write(state, Write::Thread(path, bytes));
}

fn forget(app: &mut App, environment: &EnvironmentId) {
    let state = app.get_mut::<Links>();
    state.threads.retain(|thread, _| thread.environment != *environment);
    state.asked.retain(|(thread, _)| thread.environment != *environment);
    let folder = machine(&state.folder, environment);
    write(state, Write::Forget(folder));
}

/// In order, on a thread of its own.
fn write(state: &mut Links, job: Write) {
    let writes = state.writes.get_or_insert_with(|| {
        let (writes, queue) = channel();
        std::thread::spawn(move || {
            for job in queue {
                let done = match &job {
                    Write::Thread(path, bytes) => replace_file(path, bytes),
                    Write::Forget(folder) => fs::remove_dir_all(folder),
                    Write::Flush(done) => {
                        let _ = done.send(());
                        continue;
                    }
                };
                if let Err(error) = done
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    eprintln!("could not keep the links of a thread: {error}");
                }
            }
        });
        writes
    });
    let _ = writes.send(job);
}

/// Waits for the links that are still being written, two seconds at most. Call before quitting.
pub fn flush(app: &App) {
    let Some(writes) = &app.get::<Links>().writes else { return };
    let (done, written) = channel();
    let _ = writes.send(Write::Flush(done));
    let _ = written.recv_timeout(FLUSH_LIMIT);
}

/// Asks the pages of the rows on screen for their titles and icons, once each.
pub(crate) fn read_pages(app: &mut App, thread: &ThreadRef) {
    let Some(handle) = app.handle.clone() else { return };
    let shown = link_rows::on_screen(app, thread).into_iter();
    let unread: Vec<String> =
        shown.filter(|link| link.page.is_none()).map(|link| link.url.clone()).collect();
    for url in unread {
        if !app.get_mut::<Links>().asked.insert((thread.clone(), url.clone())) {
            continue;
        }
        let (handle, thread) = (handle.clone(), thread.clone());
        std::thread::spawn(move || {
            let Some(page) = page::read(&url) else { return };
            handle.update(move |app: &mut App, tx: &mut Tx| {
                keep(app, &thread, &url, page);
                tx.animated();
            });
        });
    }
}

fn keep(app: &mut App, thread: &ThreadRef, url: &str, page: Page) {
    let state = app.get_mut::<Links>();
    let links = state.threads.get_mut(thread).map(|known| known.links.iter_mut());
    let Some(link) = links.into_iter().flatten().find(|link| link.url == url) else { return };
    if let Some(png) = page.icon() {
        state.icons.insert(url.to_owned(), state.pictures.load(png));
    }
    link.page = Some(page);
    save(state, thread);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use t3_store::fixtures;

    /// The thread's messages are only there when it is `open`.
    fn app(folder: &Path, open: bool) -> (App, ThreadRef) {
        let mut app = App::default();
        t3_store::register(&mut app);
        register_in(&mut app, folder.to_owned());
        if open {
            let thread = fixtures::fill(&mut app).asking;
            return (app, thread);
        }
        (app, ThreadRef { environment: fixtures::ENVIRONMENT.into(), thread: "asking".into() })
    }

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("t3-links-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        folder
    }

    fn put(app: &mut App, thread: &ThreadRef, id: &str, second: u32, more: Value) {
        let at = format!("2026-01-01T00:00:{second:02}.000Z");
        let mut item = json!({
            "id": id, "messageId": id, "threadId": thread.thread, "ordinal": 1000 + second,
            "status": "completed", "startedAt": at, "updatedAt": at,
        });
        item.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        fixtures::put_item(app, &mut Tx::default(), thread, item);
    }

    fn reply(text: &str, streaming: bool) -> Value {
        json!({ "type": "assistant_message", "text": text, "streaming": streaming })
    }

    fn shown(app: &App, thread: &ThreadRef) -> Vec<(String, String)> {
        of(app, thread).iter().map(|link| (link.title(), link.url.clone())).collect()
    }

    #[test]
    fn only_finished_agent_messages_count_and_each_address_once() {
        let (mut app, thread) = app(&folder("count"), true);
        let user = json!({
            "type": "user_message", "text": "See https://user.dev", "attachments": [],
        });
        put(&mut app, &thread, "user", 1, user);
        let thought = json!({
            "type": "reasoning", "text": "https://thought.dev", "streaming": false,
        });
        put(&mut app, &thread, "thought", 2, thought);
        put(&mut app, &thread, "first", 3, reply("Here: https://a.dev/rep", true));
        assert_eq!(shown(&app, &thread), []);

        put(
            &mut app,
            &thread,
            "first",
            3,
            reply("Here: https://a.dev/report and https://b.dev", false),
        );
        let both = [("b.dev", "https://b.dev/"), ("a.dev", "https://a.dev/report")];
        let both = both.map(|(title, url)| (title.to_owned(), url.to_owned()));
        assert_eq!(shown(&app, &thread), both);

        // Mentioned again later, it moves up and takes its new name.
        put(
            &mut app,
            &thread,
            "second",
            4,
            reply("[A, again](https://a.dev/report) https://a.dev/report", false),
        );
        let moved = [("A, again", "https://a.dev/report"), ("b.dev", "https://b.dev/")];
        let moved = moved.map(|(title, url)| (title.to_owned(), url.to_owned()));
        assert_eq!(shown(&app, &thread), moved);

        // A message from before, as when older ones load, goes under them.
        put(&mut app, &thread, "older", 0, reply("[C](http://c.dev/) [B](https://b.dev/)", false));
        let urls: Vec<_> = of(&app, &thread).iter().map(|link| link.url.as_str()).collect();
        assert_eq!(urls, ["https://a.dev/report", "https://b.dev/", "http://c.dev/"]);
        assert_eq!(of(&app, &thread)[1].title(), "b.dev");
    }

    #[test]
    fn a_link_counts_from_its_last_mention_in_a_message() {
        let mut links = Vec::new();
        let mut read = || {
            let text = "[Report](https://a.dev/) from [B](https://b.dev/) and [C](https://c.dev/). \
                        Again: https://a.dev/";
            let is_new = add(&mut links, 1, web_links(text));
            let urls: Vec<_> = links.iter().map(|link| link.url.clone()).collect();
            assert_eq!(urls, ["https://a.dev/", "https://c.dev/", "https://b.dev/"]);
            assert_eq!(links[0].title(), "Report");
            is_new
        };
        assert!(read());
        // Nothing to save when the same message is read once more, as after a restart.
        assert!(!read());
    }

    #[test]
    fn links_and_their_pages_outlive_the_app() {
        let folder = folder("restart");
        let (mut first, thread) = app(&folder, true);
        put(&mut first, &thread, "first", 1, reply("https://a.dev/report", false));
        let page = Page { title: Some("Q3 report".into()), icon: None };
        keep(&mut first, &thread, "https://a.dev/report", page);
        let expected = [("Q3 report".to_owned(), "https://a.dev/report".to_owned())];
        assert_eq!(shown(&first, &thread), expected);

        // As when it quits right away. The next one never saw the message.
        flush(&first);
        let (mut next, thread) = app(&folder, false);
        next.emit(&mut Tx::default(), intent::Navigate(Route::Thread(thread.clone())));
        assert_eq!(shown(&next, &thread), expected);
        let _ = fs::remove_dir_all(folder);
    }
}

//! Keeps each machine's thread list and the threads that were opened on disk, so they show at once
//! on the next start and can be read while the machine is out of reach. The rules follow
//! `apps/web/src/connection/storage.ts` and `packages/client-runtime/src/platform`.
//!
//! What is read back is marked stale until the server answers, and its snapshot replaces it. All
//! file work happens in order on one thread of its own.

mod disk;
pub use disk::{file_name, replace};
#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use rune::Tx;
use t3_core::{App, EnvironmentId, ThreadRef};

use self::disk::{Disk, SavedList};
use crate::detail::{DetailEvent, DetailState};
use crate::{DetailChanged, ShellChanged, Store, live};

/// How long changes gather before they are written.
const SAVE_AFTER: Duration = Duration::from_secs(10);
/// How long quitting waits for the last writes.
const FLUSH_LIMIT: Duration = Duration::from_secs(2);

type Job = Box<dyn FnOnce(&Disk) + Send>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    List(EnvironmentId),
    Thread(ThreadRef),
}

#[derive(Default)]
pub(crate) struct Saved {
    /// None when nothing is kept, as in tests and examples.
    jobs: Option<Sender<Job>>,
    /// Changed since it was last written.
    unsaved: HashSet<Key>,
    /// Removed while its list may still be on its way from the disk.
    removed: HashSet<EnvironmentId>,
}

impl Saved {
    fn run(&self, job: impl FnOnce(&Disk) + Send + 'static) {
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(Box::new(job));
        }
    }
}

/// Saves lists and threads in `folder` from now on, and shows the lists that are there already.
pub fn keep_on_disk(app: &mut App, folder: PathBuf) {
    let (jobs, inbox) = channel::<Job>();
    app.get_mut::<Store>().triage =
        crate::commands::triage::Outbox::load(folder.join("pending.json"));
    let disk = Disk::new(folder);
    let writer = std::thread::Builder::new().name("t3-saved-threads".into());
    if let Err(error) = writer.spawn(move || inbox.into_iter().for_each(|job| job(&disk))) {
        eprintln!("threads are not kept for offline use: {error}");
        return;
    }
    let handle = app.handle.clone();
    let saved = &mut app.get_mut::<Store>().saved;
    saved.jobs = Some(jobs);
    let Some(handle) = handle else { return };
    saved.run(move |disk| {
        for list in disk.lists() {
            handle.update(move |app: &mut App, tx: &mut Tx| show_list(app, tx, list));
        }
    });
}

fn show_list(app: &mut App, tx: &mut Tx, list: SavedList) {
    let store = app.get_mut::<Store>();
    if store.saved.removed.contains(&list.environment) {
        return;
    }
    let shell = store.environments.entry(list.environment.clone()).or_default();
    if shell.is_loaded() {
        return;
    }
    shell.restore(list.event, list.origin);
    store.triage.restore(&list.environment, shell);
    if shell.label.is_empty() {
        shell.label = list.label;
    }
    app.emit(tx, ShellChanged(list.environment));
}

/// Shows the saved copy of a thread that was just opened, if the server has not sent it by then.
pub(crate) fn read_thread(app: &App, thread: &ThreadRef) {
    let Some(handle) = app.handle.clone() else { return };
    let thread = thread.clone();
    app.get::<Store>().saved.run(move |disk| {
        if let Some(event) = disk.thread(&thread) {
            handle.update(move |app: &mut App, tx: &mut Tx| show_thread(app, tx, thread, event));
        }
    });
}

fn show_thread(app: &mut App, tx: &mut Tx, thread: ThreadRef, event: DetailEvent) {
    let open = app.get_mut::<Store>().details.get_mut(&thread);
    let Some(open) = open.filter(|open| open.via.is_none() && !open.detail.is_loaded()) else {
        return;
    };
    // It is still loading, or stale without a connection.
    let state = open.detail.state.clone();
    open.detail.apply(event);
    open.detail.state = state;
    app.emit(tx, DetailChanged(thread));
}

pub(crate) fn connected(app: &mut App, environment: &EnvironmentId) {
    app.get_mut::<Store>().saved.removed.remove(environment);
}

/// Drops the files of a machine the user removed.
pub(crate) fn forget(app: &mut App, environment: &EnvironmentId) {
    let saved = &mut app.get_mut::<Store>().saved;
    saved.removed.insert(environment.clone());
    let environment = environment.clone();
    saved.run(move |disk| disk.remove(&environment));
}

/// Writes it in a while, together with what changes until then.
pub(crate) fn save_later(app: &mut App, key: Key) {
    let saved = &mut app.get_mut::<Store>().saved;
    if saved.jobs.is_some() && saved.unsaved.insert(key.clone()) {
        wait(app, key);
    }
}

fn wait(app: &mut App, key: Key) {
    let Some(handle) = app.handle.clone() else { return };
    // One shared timer for all machines. A disk write never needs a new frame.
    let pending = key.clone();
    let timer = rune::task::spawn_after("save-threads", SAVE_AFTER, move || {
        handle.update_if(move |app: &mut App, _| {
            if is_working(app, &key) {
                wait(app, key);
            } else {
                save_now(app, &key);
            }
            false
        });
    });
    if timer.is_err() {
        save_now(app, &pending);
    }
}

/// A thread at work changes many times a second, so it is written once it rests, is closed or
/// loses its machine.
fn is_working(app: &App, key: &Key) -> bool {
    let store = app.get::<Store>();
    let Key::Thread(thread) = key else { return false };
    let working =
        |open: &live::Open| open.detail.state == DetailState::Live && open.detail.is_running();
    store.saved.unsaved.contains(key) && store.details.get(thread).is_some_and(working)
}

/// Writes it unless nothing changed since the last time.
pub(crate) fn save_now(app: &mut App, key: &Key) {
    let store = app.get_mut::<Store>();
    if !store.saved.unsaved.remove(key) {
        return;
    }
    match key {
        Key::List(environment) => {
            let Some(shell) = store.environments.get(environment) else { return };
            let (environment, label, list) =
                (environment.clone(), shell.label.clone(), shell.to_saved());
            store.saved.run(move |disk| disk.save_list(&environment, &label, &list));
        }
        Key::Thread(thread) => {
            // One the list does not have was deleted or archived, and its file with it.
            let shell = store.environments.get(&thread.environment);
            let open = store
                .details
                .get(thread)
                .filter(|open| open.via.is_none() && open.detail.is_loaded());
            let Some(open) = open.filter(|_| shell.is_some_and(|it| it.lists(&thread.thread)))
            else {
                return;
            };
            let (thread, copy) = (thread.clone(), open.detail.to_saved(disk::THREAD_LIMIT));
            store.saved.run(move |disk| disk.save_thread(&thread, copy.as_ref()));
        }
    }
}

/// Writes what is not saved yet and waits for it, two seconds at most. Call before quitting.
pub fn flush(app: &mut App) {
    let unsaved: Vec<Key> = app.get::<Store>().saved.unsaved.iter().cloned().collect();
    for key in &unsaved {
        save_now(app, key);
    }
    let (done, written) = channel();
    app.get::<Store>().saved.run(move |_| {
        let _ = done.send(());
    });
    let _ = written.recv_timeout(FLUSH_LIMIT);
}

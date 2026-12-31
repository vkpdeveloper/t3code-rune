//! The files: a folder per machine with `list.json` and one file per thread under `threads`. Each
//! holds a snapshot in the server's own form, so the code that reads the streams reads it back.

use std::collections::HashSet;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use t3_core::{EnvironmentId, ThreadRef};

use crate::detail::{DetailEvent, SavedThread};
use crate::shell::{Origin, SavedShell, ShellEvent};

/// Files of any other version are dropped.
const VERSION: u64 = 1;
const LIST_LIMIT: usize = 32 << 20;
/// A thread followed for long can grow without end. A larger one is not kept: opening it again
/// loads its newest part.
pub(super) const THREAD_LIMIT: usize = 4 << 20;
/// For the threads of all machines together. Those saved longest ago go first.
const THREADS_LIMIT: u64 = 256 << 20;

pub(super) struct Disk {
    folder: PathBuf,
    threads_limit: u64,
}

pub(super) struct SavedList {
    pub environment: EnvironmentId,
    pub label: String,
    pub event: ShellEvent,
    pub origin: Option<Origin>,
}

/// What each file holds. The ids are checked on reading, as a name may stand for two ids on a disk
/// that ignores case.
#[derive(Serialize, Deserialize)]
struct File<S, T> {
    version: u64,
    environment: S,
    /// The machine's label in a list, the thread's id in a thread.
    name: S,
    event: T,
}

impl Disk {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder, threads_limit: THREADS_LIMIT }
    }

    #[cfg(test)]
    pub fn with_threads_limit(self, threads_limit: u64) -> Self {
        Self { threads_limit, ..self }
    }

    fn machine(&self, environment: &str) -> PathBuf {
        self.folder.join(file_name(environment))
    }

    pub(super) fn list_path(&self, environment: &str) -> PathBuf {
        self.machine(environment).join("list.json")
    }

    fn threads_folder(&self, environment: &str) -> PathBuf {
        self.machine(environment).join("threads")
    }

    pub(super) fn thread_path(&self, thread: &ThreadRef) -> PathBuf {
        self.threads_folder(&thread.environment).join(file_name(&thread.thread) + ".json")
    }

    /// The saved list of every machine.
    pub fn lists(&self) -> impl Iterator<Item = SavedList> {
        entries(&self.folder).filter_map(|machine| {
            let path = machine.path().join("list.json");
            read(&path, LIST_LIMIT, |environment, label, event| {
                let origin = SavedShell::origin(&event);
                let event = event.into_event();
                Some(SavedList {
                    environment: environment.into(),
                    label: label.into(),
                    event,
                    origin,
                })
            })
        })
    }

    pub fn thread(&self, thread: &ThreadRef) -> Option<DetailEvent> {
        read(&self.thread_path(thread), THREAD_LIMIT, |environment, id, event| {
            let is_it = *environment == *thread.environment && *id == *thread.thread;
            DetailEvent::read(event).filter(|_| is_it)
        })
    }

    /// Also drops the threads that are no longer in the list.
    pub fn save_list(&self, environment: &str, label: &str, list: &SavedShell) {
        let file = File { version: VERSION, environment, name: label, event: list };
        write(&self.list_path(environment), &file, LIST_LIMIT);
        let listed: HashSet<String> = list.thread_ids().map(|id| file_name(id) + ".json").collect();
        for file in entries(&self.threads_folder(environment)) {
            if !file.file_name().to_str().is_some_and(|name| listed.contains(name)) {
                remove_file(&file.path());
            }
        }
    }

    /// None is a thread too large to keep. An older copy of it would be out of date for good, so
    /// that goes too.
    pub fn save_thread(&self, thread: &ThreadRef, copy: Option<&SavedThread>) {
        let path = self.thread_path(thread);
        let Some(copy) = copy else { return remove_file(&path) };
        let (environment, name) = (&*thread.environment, &*thread.thread);
        write(&path, &File { version: VERSION, environment, name, event: copy }, THREAD_LIMIT);
        self.trim();
    }

    pub fn remove(&self, environment: &str) {
        let folder = self.machine(environment);
        report("remove", &folder, fs::remove_dir_all(&folder));
    }

    fn trim(&self) {
        let threads = entries(&self.folder).flat_map(|it| entries(&it.path().join("threads")));
        let mut files: Vec<_> = threads
            .filter_map(|file| {
                let about = file.metadata().ok()?;
                Some((about.modified().ok()?, about.len(), file.path()))
            })
            .collect();
        let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
        if total <= self.threads_limit {
            return;
        }
        files.sort();
        for (_, size, path) in files {
            if total <= self.threads_limit {
                break;
            }
            remove_file(&path);
            total -= size;
        }
    }
}

/// Ids come from servers, so only plain characters stay as they are. Capitals do not, for disks
/// that ignore case.
pub fn file_name(id: &str) -> String {
    let keep = |byte: u8| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_');
    let escape =
        |byte| if keep(byte) { char::from(byte).to_string() } else { format!("%{byte:02x}") };
    id.bytes().map(escape).collect()
}

fn entries(folder: &Path) -> impl Iterator<Item = fs::DirEntry> + use<> {
    fs::read_dir(folder).into_iter().flatten().flatten()
}

/// Reads a file, or drops it when it is damaged, from another version or not what it should be.
fn read<T, E: DeserializeOwned>(
    path: &Path,
    limit: usize,
    decode: impl FnOnce(&str, &str, E) -> Option<T>,
) -> Option<T> {
    let size = fs::metadata(path).ok()?.len();
    let decoded = if size > limit as u64 {
        None
    } else {
        let bytes = fs::read(path).ok()?;
        serde_json::from_slice::<File<String, E>>(&bytes)
            .ok()
            .filter(|file| file.version == VERSION)
            .and_then(|file| decode(&file.environment, &file.name, file.event))
    };
    if decoded.is_none() {
        remove_file(path);
    }
    decoded
}

/// Replaces the file in one step, readable by this user only. One over the limit is dropped.
fn write(path: &Path, file: &impl Serialize, limit: usize) {
    let mut text = Capped { bytes: Vec::new(), limit };
    if serde_json::to_writer(&mut text, file).is_err() {
        return remove_file(path);
    }
    report("save", path, replace(path, &text.bytes));
}

/// Writes a file in one step, readable by this user only, with the folders it needs.
pub fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        let mut builder = DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(folder)?;
    }
    let temp = path.with_extension("tmp");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    // Rename keeps a process exit from leaving a partial file. This does not sync on power loss.
    options.open(&temp)?.write_all(bytes)?;
    fs::rename(&temp, path)
}

fn remove_file(path: &Path) {
    report("remove", path, fs::remove_file(path));
}

/// Nothing depends on these files, so a failure is only worth a line in the log.
fn report(what: &str, path: &Path, result: io::Result<()>) {
    if let Err(error) = result
        && error.kind() != io::ErrorKind::NotFound
    {
        eprintln!("could not {what} {}: {error}", path.display());
    }
}

/// Text that refuses to grow past its limit, so a huge thread is not written out in full first.
struct Capped {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for Capped {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.bytes.len() + bytes.len() > self.limit {
            return Err(io::Error::other("too large to keep"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

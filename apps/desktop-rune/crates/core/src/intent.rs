//! Requests one feature makes of another without depending on it. Send with [`crate::App::emit`].

use std::sync::Arc;

use crate::{EnvironmentId, Route, ThreadRef};

/// Always change pages through this, so history and focus follow.
///
/// A route that [`Route::is_modal`] opens over the page, which stays as it was. That is told with
/// [`ModalChanged`] instead of this.
pub struct Navigate(pub Route);

/// Begins another new thread in a project, in a tab of its own.
pub struct NewTab {
    pub environment: EnvironmentId,
    pub project: Arc<str>,
}

pub enum DraftTarget {
    /// Open a fresh draft in this project folder on this machine.
    Project { environment: EnvironmentId, project: Arc<str> },
    /// Append to the open composer without replacing any selected text.
    Thread(ThreadRef),
}

/// Prepare a task for the user to review and send.
pub struct ComposeTask {
    pub target: DraftTarget,
    pub context: Vec<(String, String)>,
    pub prompt: String,
}

/// Another page is open over the main one, or none is any more.
pub struct ModalChanged(pub Option<Route>);

/// A delayed link lookup must not replace a newer choice in this window.
#[derive(Default)]
pub struct PanelRevision(std::cell::Cell<u64>);

impl PanelRevision {
    pub fn current(app: &crate::App) -> u64 {
        app.try_get::<Self>().map_or(0, |revision| revision.0.get())
    }

    pub fn advance(app: &crate::App) {
        if let Some(revision) = app.try_get::<Self>() {
            revision.0.set(revision.0.get() + 1);
        }
    }
}

/// Runs a command from a reply in that thread's terminal.
pub struct RunShellCommand {
    pub thread: ThreadRef,
    pub command: String,
}

/// Follows a file link from chat using the current file link preference.
#[derive(Clone)]
pub struct OpenFileLink {
    pub thread: ThreadRef,
    pub path: String,
    pub line: Option<u32>,
    /// Never in the media viewer, as after a click with a modifier or the middle button.
    pub as_file: bool,
}
/// Whether the system rejected Drift's shortcut because another app holds it.
pub struct DriftShortcutTaken(pub bool);

/// Let the shortcut recorder receive the current global chord without starting the microphone.
pub struct RecordingDriftShortcut(pub bool);

/// Shows something in the right panel, opening the panel if it is closed.
pub struct OpenPanel {
    pub thread: ThreadRef,
    pub panel: Panel,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Panel {
    /// One turn's changes, or everything on the thread's branch.
    Diff {
        turn: Option<Arc<str>>,
        path: Option<String>,
    },
    Commit(Arc<str>),
    Files,
    File {
        path: String,
        line: Option<u32>,
    },
    Attachment(AttachedFile),
    Browser {
        url: Option<String>,
    },
    Device,
    Terminal {
        terminal: Option<Arc<str>>,
    },
    Subagent(ThreadRef),
    WorkflowRun {
        environment: EnvironmentId,
        run: Arc<str>,
    },
    PullRequest {
        environment: EnvironmentId,
        url: String,
    },
    Issue {
        environment: EnvironmentId,
        url: String,
    },
}

/// A file on a message, which its server keeps under `id`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AttachedFile {
    pub id: Arc<str>,
    pub name: String,
    pub mime_type: String,
    pub size: u64,
}

/// Shows a picture that has already loaded over the whole window.
pub struct OpenPicture {
    pub thread: Option<ThreadRef>,
    /// The key of the message it is in.
    pub message: String,
    pub name: String,
    pub from: PictureSource,
    pub image: rune::image::Image,
}

/// Shows a picture or video behind a link over the whole window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenMedia {
    pub thread: Option<ThreadRef>,
    /// The key of the message it is in. None for a link anywhere else.
    pub message: Option<String>,
    pub from: PictureSource,
    pub video: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PictureSource {
    /// A web address or a `data:` one.
    Direct(String),
    /// A file on the thread's machine. `relative` ones were written against the workspace.
    Host { path: String, relative: bool },
}

impl PictureSource {
    /// What to call it when nothing else says. Empty for a `data:` address.
    pub fn file_name(&self) -> String {
        let place = match self {
            Self::Direct(url) if url.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("data:")) => {
                return String::new();
            }
            Self::Direct(url) => url.split(['?', '#']).next().unwrap_or(url),
            Self::Host { path, .. } => path,
        };
        place.rsplit(['/', '\\']).next().unwrap_or(place).to_owned()
    }
}

/// Types into a thread's composer at the cursor and focuses it.
pub struct InsertText {
    pub thread: ThreadRef,
    pub text: String,
}

/// Attaches context, such as a review comment or terminal lines, to the next message.
pub struct AddContext {
    pub thread: ThreadRef,
    pub label: String,
    pub body: String,
}

/// Uploads local files as attachments to the next message.
pub struct AttachFiles {
    pub thread: ThreadRef,
    pub paths: Vec<std::path::PathBuf>,
}

/// A captured window and the context that belongs to this picture only.
pub struct AttachSnapshot {
    pub thread: ThreadRef,
    pub path: std::path::PathBuf,
    pub source: serde_json::Value,
}

/// The person sent a picture, which its server keeps under `id`. These are its bytes.
pub struct PictureSent {
    pub environment: EnvironmentId,
    pub id: Arc<str>,
    pub bytes: Arc<[u8]>,
}

/// A picture came in, or its size. What shows it makes room for it.
pub struct PictureArrived;

/// Asks which machine to clone the project of a thread nobody has sent yet onto, then moves the
/// thread there.
pub struct AddToMachine(pub ThreadRef);

/// Opens the dialog that makes a guest link for a thread.
pub struct ShareWithGuest(pub ThreadRef);

/// Opens the pull request dialog for the thread shown when the action was offered.
pub struct LinkPullRequest(pub ThreadRef);

/// Scrolls the timeline to an item and marks it briefly.
pub struct RevealItem {
    pub thread: ThreadRef,
    pub item: Arc<str>,
}

/// A server finished connecting; its client is in `App::environments`.
pub struct Connected(pub EnvironmentId);

pub struct Disconnected(pub EnvironmentId);

/// The desktop pet can take clicks, including its menu's Quit command.
pub struct DesktopPetVisible(pub bool);

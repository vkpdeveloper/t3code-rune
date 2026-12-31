use rune::Tx;

use crate::{App, Route, ThreadRef};

/// The composer owns the unsent thread on Home. Resolve it on demand since changing
/// drafts need not change the route.
pub struct HomeThread(pub fn(&App) -> Option<ThreadRef>);

impl App {
    pub fn workspace_thread(&self) -> Option<ThreadRef> {
        match &self.route {
            Route::Thread(thread) => Some(thread.clone()),
            Route::Home => (self.try_get::<HomeThread>()?.0)(self),
            Route::Page(_) => self.try_get::<PageThread>()?.0.clone(),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct SideThread(pub Option<ThreadRef>);

/// The conversation a page shows, as the bots page does.
#[derive(Default)]
pub struct PageThread(pub Option<ThreadRef>);

/// The thread in the other half of the window, while two are open side by side. The page's own
/// thread is the one the header, the right panel and the terminal belong to.
#[derive(Default)]
pub struct Split {
    pub other: Option<ThreadRef>,
    pub other_is_right: bool,
    /// The tabs are still paired when the page is too narrow to draw both chats.
    pub collapsed: std::cell::Cell<bool>,
}

impl Split {
    pub fn thread(app: &App) -> Option<&ThreadRef> {
        app.try_get::<Self>()?.other.as_ref()
    }

    /// Which side a visible sidebar row represents, including an unsent draft on Home.
    pub fn is_right(app: &App, thread: &ThreadRef, selected: bool) -> Option<bool> {
        let split = app.try_get::<Self>()?;
        let other = split.other.as_ref()?;
        if split.collapsed.get() {
            return None;
        }
        if other == thread {
            return Some(split.other_is_right);
        }
        selected.then_some(!split.other_is_right)
    }

    /// Whether the thread is in either half.
    pub fn shows(app: &App, thread: &ThreadRef) -> bool {
        matches!(&app.route, Route::Thread(open) if open == thread)
            || Self::thread(app) == Some(thread)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChatPane {
    Main,
    Side,
}

/// State owned by each conversation in a window.
#[derive(Default)]
pub struct Panes<T> {
    pub main: T,
    pub side: T,
}

impl ChatPane {
    pub const SIDE_KEY: &str = "side-conversation";

    pub fn focused(tx: &Tx) -> Self {
        if tx.focus_within(Self::SIDE_KEY) { Self::Side } else { Self::Main }
    }

    pub fn of(app: &App, thread: &ThreadRef) -> Self {
        if Self::Side.thread(app) == Some(thread) { Self::Side } else { Self::Main }
    }

    pub fn thread(self, app: &App) -> Option<&ThreadRef> {
        match self {
            Self::Side => app.try_get::<SideThread>()?.0.as_ref(),
            Self::Main => match &app.route {
                Route::Thread(thread) => Some(thread),
                Route::Page(_) => app.try_get::<PageThread>()?.0.as_ref(),
                _ => None,
            },
        }
    }

    pub fn get<T: 'static>(self, app: &App) -> &T {
        let panes = app.get::<Panes<T>>();
        match self {
            Self::Main => &panes.main,
            Self::Side => &panes.side,
        }
    }

    pub fn get_mut<T: 'static>(self, app: &mut App) -> &mut T {
        let panes = app.get_mut::<Panes<T>>();
        match self {
            Self::Main => &mut panes.main,
            Self::Side => &mut panes.side,
        }
    }
}

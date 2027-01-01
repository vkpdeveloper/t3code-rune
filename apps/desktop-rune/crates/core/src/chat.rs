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

/// The conversations in the third and fourth pane of a tab.
#[derive(Default)]
pub struct MoreThreads(pub [Option<ThreadRef>; 2]);

/// The conversation a page shows, as the bots page does.
#[derive(Default)]
pub struct PageThread(pub Option<ThreadRef>);

/// The thread in the other half of the window, while two are open side by side. The page's own
/// thread is the one the header, the right panel and the terminal belong to.
#[derive(Default)]
pub struct Split {
    pub other: Option<ThreadRef>,
    /// The third and fourth thread, when a tab holds more than two. Each keeps its place here while
    /// the others come and go, so `other` can be empty beside them.
    pub more: [Option<ThreadRef>; 2],
    /// In rows and columns, where a thread is not just on the left or on the right.
    pub in_panes: bool,
    pub other_is_right: bool,
    /// The tabs are still paired when the page is too narrow to draw both chats.
    pub collapsed: std::cell::Cell<bool>,
}

impl Split {
    pub fn thread(app: &App) -> Option<&ThreadRef> {
        Self::others(app).next()
    }

    /// All threads on screen beside the page's own.
    pub fn others(app: &App) -> impl Iterator<Item = &ThreadRef> {
        let split = app.try_get::<Self>();
        split.into_iter().flat_map(|split| split.other.iter().chain(split.more.iter().flatten()))
    }

    /// The thread meant for a side pane, which shows it once it is drawn.
    pub fn in_pane(app: &App, pane: ChatPane) -> Option<&ThreadRef> {
        let split = app.try_get::<Self>()?;
        match pane {
            ChatPane::Main => None,
            ChatPane::Side => split.other.as_ref(),
            ChatPane::Third => split.more[0].as_ref(),
            ChatPane::Fourth => split.more[1].as_ref(),
        }
    }

    /// Whether the thread is on screen beside the page's own.
    pub fn holds(app: &App, thread: &ThreadRef) -> bool {
        Self::others(app).any(|other| other == thread)
    }

    /// Which side a visible sidebar row represents, including an unsent draft on Home.
    pub fn is_right(app: &App, thread: &ThreadRef, selected: bool) -> Option<bool> {
        let split = app.try_get::<Self>()?;
        let other = split.other.as_ref()?;
        if split.collapsed.get() || split.in_panes {
            return None;
        }
        if other == thread {
            return Some(split.other_is_right);
        }
        selected.then_some(!split.other_is_right)
    }

    /// Whether the thread is in either half.
    pub fn shows(app: &App, thread: &ThreadRef) -> bool {
        matches!(&app.route, Route::Thread(open) if open == thread) || Self::holds(app, thread)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatPane {
    Main,
    Side,
    Third,
    Fourth,
}

/// State owned by each conversation in a window.
#[derive(Default)]
pub struct Panes<T> {
    pub main: T,
    pub side: T,
    pub more: [T; 2],
}

impl ChatPane {
    pub const SIDE_KEY: &str = "side-conversation";

    pub const ALL: [Self; 4] = [Self::Main, Self::Side, Self::Third, Self::Fourth];
    /// All but the page's own.
    pub const SIDES: [Self; 3] = [Self::Side, Self::Third, Self::Fourth];

    /// The element a side conversation is in. The page's own has none.
    pub fn key(self) -> Option<&'static str> {
        match self {
            Self::Main => None,
            Self::Side => Some(Self::SIDE_KEY),
            Self::Third => Some("third-conversation"),
            Self::Fourth => Some("fourth-conversation"),
        }
    }

    pub fn focused(tx: &Tx) -> Self {
        let within = |pane: &Self| pane.key().is_some_and(|key| tx.focus_within(key));
        Self::SIDES.into_iter().find(within).unwrap_or(Self::Main)
    }

    pub fn of(app: &App, thread: &ThreadRef) -> Self {
        let shows = |pane: &Self| pane.thread(app) == Some(thread);
        Self::SIDES.into_iter().find(shows).unwrap_or(Self::Main)
    }

    /// Whether the thread is on screen in any pane but the page's own.
    pub fn is_side(app: &App, thread: &ThreadRef) -> bool {
        Self::of(app, thread) != Self::Main
    }

    pub fn thread(self, app: &App) -> Option<&ThreadRef> {
        match self {
            Self::Side => app.try_get::<SideThread>()?.0.as_ref(),
            Self::Third => app.try_get::<MoreThreads>()?.0[0].as_ref(),
            Self::Fourth => app.try_get::<MoreThreads>()?.0[1].as_ref(),
            Self::Main => match &app.route {
                Route::Thread(thread) => Some(thread),
                Route::Page(_) => app.try_get::<PageThread>()?.0.as_ref(),
                _ => None,
            },
        }
    }

    /// Gives a side pane a thread, or none.
    pub fn set_thread(self, app: &mut App, thread: Option<ThreadRef>) {
        match self {
            Self::Main => {}
            Self::Side => app.get_mut::<SideThread>().0 = thread,
            Self::Third => app.get_mut::<MoreThreads>().0[0] = thread,
            Self::Fourth => app.get_mut::<MoreThreads>().0[1] = thread,
        }
    }

    pub fn get<T: 'static>(self, app: &App) -> &T {
        self.of_panes(app.get::<Panes<T>>())
    }

    pub fn of_panes<T>(self, panes: &Panes<T>) -> &T {
        match self {
            Self::Main => &panes.main,
            Self::Side => &panes.side,
            Self::Third => &panes.more[0],
            Self::Fourth => &panes.more[1],
        }
    }

    pub fn get_mut<T: 'static>(self, app: &mut App) -> &mut T {
        let panes = app.get_mut::<Panes<T>>();
        match self {
            Self::Main => &mut panes.main,
            Self::Side => &mut panes.side,
            Self::Third => &mut panes.more[0],
            Self::Fourth => &mut panes.more[1],
        }
    }
}

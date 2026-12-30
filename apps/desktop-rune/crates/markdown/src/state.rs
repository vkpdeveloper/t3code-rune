//! What the messages on screen remember between frames.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use rune::Tx;
use rune_kit::{ImageZoom, math};
use t3_core::{App, ThreadRef};

use crate::document::{Doc, Part, Piece};
use crate::media::Media;
use crate::picture::Shot;
use crate::view::{Look, Words};

/// Messages kept before the ones not drawn for longest are dropped.
const KEPT: usize = 256;
/// Source bytes are a proxy for the memory also held by the rewritten text and parsed blocks.
const SOURCE_BUDGET: usize = 8 * 1024 * 1024;
/// Keep the most recent messages even on a screen full of unusually large replies.
const RECENT: usize = 12;

/// A block of a message: its run of Markdown, then its place among the blocks there.
pub type Block = (usize, usize);

/// What a person changed about how one message is shown.
#[derive(Clone, Default)]
pub struct Choices {
    pub revision: u64,
    pub wrap: HashMap<Block, bool>,
    pub folded: HashSet<(Mark, Block)>,
    pub source: HashSet<Block>,
    pub details: HashMap<usize, bool>,
    pub copied: Option<(Mark, Block)>,
}

/// Diffs are counted apart from other code blocks, and tables have their own order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mark {
    Code,
    Diff,
    Table,
    CodePicture,
    DiffPicture,
}

pub struct Message {
    /// Never used again for another message, as the renderer caches by it.
    pub id: u64,
    pub doc: RefCell<Doc>,
    pub hit_test: RefCell<Vec<std::ops::Range<usize>>>,
    drawn: Cell<u64>,
}

pub struct State {
    messages: RefCell<HashMap<String, Rc<Message>>>,
    // Remember a fold or wrap setting without pinning the entire parsed message.
    choices: HashMap<String, Rc<Choices>>,
    defaults: Rc<Choices>,
    /// Cached translated button/tooltip labels keyed by active locale code.
    words: RefCell<Option<(&'static str, Rc<Words>)>>,
    next: Cell<u64>,
    turn: Cell<u64>,
    pub media: Rc<Media>,
    pub math: math::Client,
    pub formulas: u64,
    pub menu: Option<LinkMenu>,
    pub table: Option<TableMenu>,
    pub viewer: Option<Viewer>,
    /// What a picture is being taken of.
    pub picture: Option<Shot>,
    /// A gesture can outlive its picture by a moment, and then moves this.
    pub spare: ImageZoom,
}

pub struct LinkMenu {
    pub key: Rc<str>,
    pub href: String,
    pub thread: Option<ThreadRef>,
}

/// The table whose copy menu is open.
pub struct TableMenu {
    pub button: String,
    pub look: Rc<Look>,
    pub piece: usize,
    pub place: Place,
}

/// A table's block among those of its run of Markdown, then its place among the tables there.
#[derive(Clone, Copy)]
pub struct Place {
    pub block: usize,
    pub nth: usize,
}

/// A diagram shown over the whole window.
pub struct Viewer {
    pub zoom: ImageZoom,
    pub diagram: String,
}

impl State {
    pub fn new(app: &App) -> Self {
        let math = math::Client::default();
        if let Some(handle) = app.handle.clone() {
            math.set_waker(Arc::new(move || {
                handle.update(|app: &mut App, _: &mut Tx| {
                    let state = app.get_mut::<State>();
                    if state.math.changed() {
                        state.formulas += 1;
                    }
                });
            }));
        }
        Self {
            messages: RefCell::default(),
            choices: HashMap::new(),
            defaults: Rc::default(),
            words: RefCell::default(),
            next: Cell::new(1),
            turn: Cell::new(0),
            media: Rc::new(Media::new(app)),
            math,
            formulas: 0,
            menu: None,
            table: None,
            viewer: None,
            picture: None,
            spare: ImageZoom::new(),
        }
    }

    pub fn words(&self, app: &App) -> (&'static str, Rc<Words>) {
        let code = t3_prefs::tr(app).code();
        let mut cached = self.words.borrow_mut();
        if let Some((cached_code, words)) = &*cached
            && *cached_code == code
        {
            return (*cached_code, Rc::clone(words));
        }
        let words = Rc::new(Words::new(app));
        *cached = Some((code, Rc::clone(&words)));
        (code, words)
    }

    pub fn message(&self, key: &str) -> Rc<Message> {
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        let mut messages = self.messages.borrow_mut();
        if let Some(message) = messages.get(key) {
            message.drawn.set(turn);
            return message.clone();
        }
        if messages.len() > RECENT {
            let bytes = messages.values().map(|m| m.doc.borrow().source_bytes()).sum::<usize>();
            if messages.len() >= KEPT || bytes > SOURCE_BUDGET {
                let mut recent: Vec<_> = messages.values().collect();
                recent.sort_unstable_by_key(|m| std::cmp::Reverse(m.drawn.get()));
                let mut total = 0;
                let mut oldest = turn;
                for (index, message) in recent.into_iter().enumerate() {
                    total += message.doc.borrow().source_bytes();
                    if index >= RECENT && (total > SOURCE_BUDGET || index >= KEPT * 3 / 4) {
                        break;
                    }
                    oldest = message.drawn.get();
                }
                messages.retain(|_, m| m.drawn.get() >= oldest);
            }
        }
        let id = self.next.get();
        self.next.set(id + 1);
        let message = Rc::new(Message {
            id,
            doc: RefCell::default(),
            hit_test: RefCell::default(),
            drawn: Cell::new(turn),
        });
        messages.insert(key.to_owned(), message.clone());
        message
    }

    pub fn choices(&self, key: &str) -> &Rc<Choices> {
        self.choices.get(key).unwrap_or(&self.defaults)
    }

    pub fn find(&self, key: &str) -> Option<Rc<Message>> {
        self.messages.borrow().get(key).cloned()
    }
}

pub fn choose(app: &mut App, key: &str, change: impl FnOnce(&mut Choices)) {
    let choices = app.get_mut::<State>().choices.entry(key.to_owned()).or_default();
    let choices = Rc::make_mut(choices);
    change(choices);
    choices.revision += 1;
}

/// Puts `mark` on the clipboard button that was pressed, for a moment.
pub fn copied(app: &mut App, key: &str, mark: (Mark, Block)) {
    choose(app, key, |choices| choices.copied = Some(mark));
    let key = key.to_owned();
    t3_ui::after(app, std::time::Duration::from_millis(1500), move |app, _| {
        choose(app, &key, |choices| {
            choices.copied.take_if(|shown| *shown == mark);
        });
    });
}

/// Runs of Markdown in the order they are drawn, which is how they are numbered.
pub fn piece(parts: &[Part], wanted: usize) -> Option<&Piece> {
    fn walk<'a>(parts: &'a [Part], left: &mut usize) -> Option<&'a Piece> {
        parts.iter().find_map(|part| match part {
            Part::Text(piece) if *left == 0 => Some(piece),
            Part::Text(_) => {
                *left -= 1;
                None
            }
            Part::Details(details) => walk(&details.body, left),
            Part::Alert(alert) => walk(&alert.body, left),
            Part::Attached(_) => None,
        })
    }
    walk(parts, &mut { wanted })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inline::Rules;

    #[test]
    fn evicting_a_large_document_preserves_its_fold_choices() {
        let mut app = App::default();
        app.insert(State::new(&app));
        let first = app.get::<State>().message("first");
        let rules = Rules {
            math: false,
            files: false,
            root: None,
            folder: None,
            page: None,
            ahead: "",
            threads: &|_| None,
        };
        // A fenced block keeps this fixture inexpensive to parse.
        let text = format!("```\n{}\n```", "x".repeat(SOURCE_BUDGET));
        first.doc.borrow_mut().update(&text, false, &rules, 0);
        choose(&mut app, "first", |choices| {
            choices.folded.insert((Mark::Code, (0, 0)));
        });
        let state = app.get::<State>();
        for index in 0..=RECENT {
            state.message(&index.to_string());
        }
        assert!(state.find("first").is_none());
        assert_ne!(first.id, state.message("first").id);
        assert!(state.choices("first").folded.contains(&(Mark::Code, (0, 0))));
    }

    fn test_rules(math: bool) -> Rules<'static> {
        static NO_THREADS: fn(&crate::links::ThreadLink) -> Option<(ThreadRef, String)> = |_| None;
        Rules {
            math,
            files: false,
            root: None,
            folder: None,
            threads: &NO_THREADS,
            page: None,
            ahead: "",
        }
    }

    #[test]
    fn words_cache_reuses_rc_and_invalidates_on_locale_change() {
        let mut app = App::default();
        let state = State::new(&app);
        let (code_a, words_a) = state.words(&app);
        let (code_b, words_b) = state.words(&app);
        assert_eq!(code_a, "en");
        assert_eq!(code_b, "en");
        assert!(Rc::ptr_eq(&words_a, &words_b));

        app.insert(t3_prefs::Translator::load("de", Default::default()));
        let (code_de, words_de) = state.words(&app);
        assert_eq!(code_de, "de");
        assert!(!Rc::ptr_eq(&words_a, &words_de));
        let (_, words_de2) = state.words(&app);
        assert!(Rc::ptr_eq(&words_de, &words_de2));
    }

    #[test]
    fn doc_tracks_has_mermaid_and_has_math_accurately() {
        let rules_math = test_rules(true);
        let rules_no_math = test_rules(false);

        let mut prose = Doc::default();
        prose.update("We discussed mermaid diagrams and prices.", false, &rules_math, 1);
        assert!(!prose.found.has_mermaid);
        assert!(!prose.found.has_math);

        let mut mermaid = Doc::default();
        mermaid.update("```mermaid\ngraph TD\nA-->B\n```", false, &rules_math, 1);
        assert!(mermaid.found.has_mermaid);
        assert!(!mermaid.found.has_math);

        let mut inline_math = Doc::default();
        inline_math.update("Value is $x^2 + 1$.", false, &rules_math, 1);
        assert!(inline_math.found.has_math);

        let mut math_off = Doc::default();
        math_off.update("Value is $x^2 + 1$.", false, &rules_no_math, 2);
        assert!(!math_off.found.has_math);

        let mut math_fence = Doc::default();
        math_fence.update("```latex\n\\frac{1}{2}\n```", false, &rules_math, 1);
        assert!(math_fence.found.has_math);
        assert!(!math_fence.found.has_mermaid);
    }
}

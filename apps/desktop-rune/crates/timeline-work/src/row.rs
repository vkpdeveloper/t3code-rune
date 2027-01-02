//! One step on one line, which opens in place.

use std::sync::Arc;

use rune::{Cursor, Cx, El, Sequence, Transition, Tx, col, row, text};
use t3_core::{App, ThreadRef};
use t3_prefs::{Translator, t};
use t3_store::{Item, ItemBody, Timestamp};
use t3_ui::{Icon, disclosure_chevron, font, icon, motion, working_mark};

use crate::detail::{self, Open};
use crate::entry::{Entry, Progress, changed_lines};
use crate::labels::{Words, one_line};
use crate::look::{self, GAP, LINE, MARK, TEXT, TEXT_MEDIUM};
use crate::state::{self, Work};

/// A row in a list of steps, or a group's only step. `active` while the agent goes on from it,
/// also when the step itself has ended.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    List,
    Alone { active: bool },
}

pub fn draw(app: &App, cx: &mut Cx<App>, thread: &ThreadRef, item: &Arc<Item>, place: Place) -> El {
    let key = state::row_key(thread, &item.id);
    let work = app.get::<Work>();
    let open = work.is_open(&key);
    let root = look::root(app, thread);
    let tr = t3_prefs::tr(app);
    let words = Words { tr: &tr, root: &root };
    let shown = work.row(&key);

    let runs = item.status.is_active();
    let works = (runs || place == Place::Alone { active: true }) && !look::waits(app, thread);
    let is_command = matches!(item.body, ItemBody::CommandExecution(_));
    let spent = item
        .started_at
        .filter(|_| runs && works && is_command && place != Place::List)
        .and_then(|since| look::running_for(app, cx, thread, since));

    // The label can take a while to work out (a long command, a long thought), so it is kept with
    // the row's head until the item changes.
    let version = (item.revision, open, place, works, &spent, tr.code(), &root);
    let head = rune::memo(format!("{key}-line"), version, || {
        let now = Now { open, works, spent: spent.clone() };
        head(app, thread, item, place, &words, &key, now)
    });
    let inside = shown.map(|shown| {
        let entry = Entry::new(item);
        let label = words.label(&entry);
        let open = Open {
            key: &key,
            thread,
            root: &root,
            label: &label,
            row: shown,
            loading: detail::is_loading(app, thread, &item.id),
        };
        detail::draw(app, cx, &open, &words, item)
    });
    let below = inside.unwrap_or_else(rune::el);
    let mark = work.is_pointed_out(&key).then(|| {
        rune::el()
            .key("mark")
            .pin(Some(-6.0), Some(0.0), Some(-6.0), Some(0.0))
            .radius(6.0)
            .fill(app.colors.accent.alpha(0.16))
            .transition(Transition::opacity())
    });
    col().key(key.clone()).w_full().children(mark).child(head).child(motion::expand(
        format!("{key}-below"),
        open,
        below,
    ))
}

fn head(
    app: &App,
    thread: &ThreadRef,
    item: &Arc<Item>,
    place: Place,
    words: &Words,
    key: &str,
    now: Now,
) -> El {
    let entry = Entry::new(item);
    let label = match (&item.body, place) {
        (ItemBody::Reasoning(_), _) if now.open => thought_name(words, entry.progress),
        (_, Place::Alone { .. }) => words.single(&entry),
        _ => words.label(&entry),
    };
    let line = Line {
        key: format!("{key}-line"),
        icon: entry.icon(),
        label,
        progress: entry.progress,
        warns: warns(&item.body),
        opens: detail::has_any(&entry).then_some(now.open),
        at: time_of(item),
        changed: changed_lines([entry.item]),
        now,
    };
    let (thread, id) = (thread.clone(), Arc::clone(&item.id));
    line.build(app, words.tr, move |app, tx| state::toggle(app, tx, &thread, &id))
}

pub fn thought_name(words: &Words, progress: Progress) -> String {
    match progress {
        Progress::Running => words.thinking(),
        _ => words.tr.t_in("noun, a reasoning step", "Thought", &[]),
    }
}

fn warns(body: &ItemBody) -> bool {
    match body {
        ItemBody::SystemNotice(body) => body.level.as_deref().is_some_and(|level| level != "info"),
        ItemBody::Error(body) => &*body.failure.class == "usage_limit",
        _ => false,
    }
}

fn time_of(item: &Item) -> Option<Timestamp> {
    let notice = matches!(item.body, ItemBody::SystemNotice(_));
    (!notice).then(|| item.started_at.unwrap_or(item.updated_at))
}

/// How a line stands at the moment.
pub struct Now {
    pub open: bool,
    /// The mark of work stands in for the icon.
    pub works: bool,
    /// How long it has run, and whether that only just shows.
    pub spent: Option<(String, bool)>,
}

pub struct Line {
    pub key: String,
    pub icon: Icon,
    pub label: String,
    pub progress: Progress,
    pub warns: bool,
    /// Whether it is open now. None when there is nothing to open.
    pub opens: Option<bool>,
    pub at: Option<Timestamp>,
    /// Lines an edit added and removed.
    pub changed: Option<(usize, usize)>,
    pub now: Now,
}

impl Line {
    pub fn build(
        self,
        app: &App,
        tr: &Translator,
        press: impl Fn(&mut App, &mut Tx) + 'static,
    ) -> El {
        let c = &app.colors;
        let failed = self.progress == Progress::Failed;
        let running = self.progress == Progress::Running;
        let mark = match (self.warns, failed, running) {
            (true, ..) => icon(Icon::CircleAlert, 16.0).color(c.attention),
            (_, true, _) => icon(self.icon, 16.0).color(c.error.alpha(0.85)),
            _ if self.now.works => working_mark(16.0, c.link),
            (_, _, true) => icon(self.icon, 16.0).color(c.text_muted),
            _ => icon(self.icon, 16.0).color(c.text_faint),
        };
        // While work goes on only the words change, and the mark keeps its place.
        let state = (self.now.works, self.icon, failed, self.warns);
        let mark = mark.key(format!(
            "mark-{}",
            match state {
                (true, _, false, false) => "works".to_owned(),
                (_, icon, ..) => format!("{}-{failed}", icon.glyph().name),
            }
        ));
        let mark = mark.transition(motion::swap());
        let words = text(one_line(&self.label)).truncate().shrink();
        let words = match (self.warns, running) {
            (true, _) => words.font(TEXT_MEDIUM).color(c.attention),
            (_, true) => words.font(TEXT).color(c.text),
            _ => words.font(TEXT).color(c.text_muted).group_color(c.text),
        };
        // A new label takes the old one's place; the row itself stays.
        let words = words.key(self.label.clone()).transition(motion::step());
        let mut end = row().h(LINE).items_center().gap(8.0);
        if let Some(at) = self.at {
            let time = text(tr.time(at.0)).font(font::SMALL.features("'tnum' 1"));
            end = end.child(motion::reveal_on_hover(time.color(c.text_faint), self.key.clone()));
        }
        let chevron = self.opens.map(|open| {
            let chevron = disclosure_chevron(app, open, 12.0);
            if open { chevron } else { motion::reveal_on_hover(chevron, self.key.clone()) }
        });
        let name = match failed {
            true => t(app, "{label}, tool call failed", &[("label", self.label.as_str().into())]),
            false => self.label.clone(),
        };
        let line = row()
            .key(self.key)
            .w_full()
            .h(LINE)
            .gap(GAP)
            .items_center()
            .radius(6.0)
            .hover_group()
            .label(name)
            .child(row().size(MARK, MARK).center().child(mark))
            .child(
                row()
                    .grow(1.0)
                    .w(0.0)
                    .gap(8.0)
                    .items_center()
                    .child(row().min_w(0.0).shrink().child(words))
                    .children(
                        self.changed.map(|(added, removed)| t3_diff::stat(app, added, removed)),
                    )
                    .children(self.now.spent.map(|(spent, is_new)| {
                        let spent = text(spent).font(font::SMALL.features("'tnum' 1"));
                        let spent = spent.color(c.text_faint).key("spent");
                        // A command that ran before the thread opened has its time there already.
                        if is_new { spent.sequence(Sequence::new(motion::APPEAR)) } else { spent }
                    }))
                    .children(chevron),
            )
            .child(end);
        match self.opens {
            Some(open) => line
                .role("button")
                .expanded(open)
                .focusable(true)
                .press_on_return()
                .focus_ring(1.5, 0.0, c.focus)
                .cursor(Cursor::Pointer)
                .on_press(press),
            None => line,
        }
    }
}

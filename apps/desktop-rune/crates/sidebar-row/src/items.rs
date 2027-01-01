//! The pieces a row is made of, in whatever order the person's layout puts them.

use rune::{El, TextStyle, Tx, row, text};
use t3_core::intent::Panel;
use t3_core::{App, ThreadRef};
use t3_prefs::{server, t};
use t3_requests::Quick;
use t3_ui::{Icon, font, icon, machine_icon};

use crate::layout::{Item, Token};
use crate::pull_requests::{self, has_badge};
use crate::row::Shape;
use crate::status::{Facts, News};
use crate::{Place, RowLook, actions, hold};

/// Everything a row is drawn from.
pub struct RowView<'a> {
    pub app: &'a App,
    pub target: &'a ThreadRef,
    pub facts: Facts<'a>,
    pub look: RowLook,
    pub shape: Shape,
    pub driver: &'a str,
    pub provider_name: &'a str,
    pub machine: Machine<'a>,
    pub terminals: usize,
    pub pressure: Option<String>,
    pub news: Option<News>,
    /// What answers the thread from here.
    pub answers: Vec<Quick>,
    /// One of them is on its way.
    pub answered: bool,
}

#[derive(Hash)]
pub struct Machine<'a> {
    pub label: &'a str,
    pub kind: &'a str,
}

pub fn machine<'a>(app: &'a App, environment: &str) -> Machine<'a> {
    let label = t3_store::machine_label(app, environment).unwrap_or_default();
    let own = server::settings(app, environment).environment_icon.map(|it| it.as_str());
    let reported = || {
        let config = server::config(app, environment)?;
        config.get("environment")?.get("platform")?.get("machine")?.as_str()
    };
    Machine { label, kind: own.or_else(reported).unwrap_or("server") }
}

pub fn provider<'a>(
    app: &'a App,
    target: &ThreadRef,
    thread: &'a t3_store::Thread,
) -> (&'a str, &'a str) {
    let id = if thread.provider_instance_id.is_empty() {
        &thread.model_selection.instance_id
    } else {
        &thread.provider_instance_id
    };
    let provider = server::provider(app, &target.environment, id);
    let driver = provider.map_or(id.as_ref(), |it| it.driver.as_ref());
    let name = provider.and_then(|it| it.display_name.as_deref()).unwrap_or(match driver {
        "claudeAgent" => "Claude",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "cursor" | "grok" => "Grok Build",
        "githubCopilot" => "GitHub Copilot",
        "kiro" => "Kiro",
        "pi" => "Pi",
        "muse" => "Muse Code",
        "antigravity" => "Antigravity",
        _ => id,
    });
    (driver, name)
}

pub fn terminal_label(app: &App, count: usize) -> String {
    t(
        app,
        "{count, plural, one {{count} terminal process running} other {{count} terminal processes running}}",
        &[("count", (count as i64).into())],
    )
}

impl RowView<'_> {
    pub fn warning(&self) -> Option<El> {
        let note = self.pressure.as_ref()?;
        Some(
            icon(Icon::TriangleAlert, 13.0)
                .color(self.app.colors.attention)
                .role("img")
                .label(note.clone())
                .help(note.clone()),
        )
    }

    pub fn has(&self, item: Item) -> bool {
        let thread = self.facts.thread;
        match item {
            Item::Title | Item::Time | Item::Spacer => true,
            Item::ProjectIcon | Item::ProjectName => self.facts.project.is_some(),
            Item::Environment => !self.machine.label.is_empty(),
            Item::Branch => thread.branch.as_ref().is_some_and(|branch| !branch.is_empty()),
            Item::Terminals => self.terminals > 0,
            Item::PullRequest => has_badge(thread),
            Item::Issues => !thread.issues.is_empty(),
            Item::Agents => false,
            Item::Subagents => thread.running_subagent_count.is_some_and(|count| count > 0),
        }
    }

    /// Any item but the title and the time, which the row places itself.
    pub fn item(&self, token: Token) -> Option<El> {
        let (app, thread) = (self.app, self.facts.thread);
        let c = &app.colors;
        if !self.has(token.item) {
            return None;
        }
        Some(match token.item {
            Item::Title | Item::Time => return None,
            Item::Spacer => return Some(row().grow(1.0).min_w(0.0)),
            Item::Terminals => {
                let label = terminal_label(app, self.terminals);
                row()
                    .items_center()
                    .gap(3.0)
                    .role("img")
                    .label(label.clone())
                    .help(label)
                    .child(icon(Icon::SquareTerminal, 12.0).color(c.text_muted))
                    .child(
                        text(self.terminals.to_string())
                            .font(numbers(font::SMALL))
                            .color(c.text_muted),
                    )
            }
            Item::ProjectIcon => {
                t3_images::project(app, &self.target.environment, self.facts.project?, 14.0)
            }
            Item::ProjectName => text(self.facts.project?.title.clone())
                .font(font::SMALL)
                .color(c.text_muted)
                .truncate()
                .shrink(),
            Item::Environment => {
                let glyph = machine_icon(app, self.machine.kind, 12.0);
                self.labelled(glyph, self.machine.label, token.second, false)
            }
            Item::Branch => {
                let glyph = icon(Icon::GitBranch, 12.0).color(c.text_faint);
                self.labelled(glyph, thread.branch.as_deref()?, token.second, true)
            }
            Item::PullRequest => self.pull_request()?,
            Item::Issues => self.issues()?,
            Item::Agents => return None,
            Item::Subagents => self.subagents(),
        })
    }

    /// A glyph with its words, or the glyph alone with the words on hover.
    fn labelled(&self, glyph: El, words: &str, compact: bool, path: bool) -> El {
        let c = &self.app.colors;
        if compact {
            return row().center().child(glyph).role("img").label(words).help(words);
        }
        let words = text(words).font(font::SMALL).color(c.text_faint).shrink().min_w(0.0);
        let words = if path { words.elide_middle() } else { words.truncate() };
        row().gap(4.0).items_center().shrink().min_w(0.0).child(glyph).child(words)
    }

    /// A small link that opens something about the thread beside it.
    fn badge(
        &self,
        key: &str,
        glyph: El,
        words: String,
        label: String,
        open: impl Fn(&mut App, &mut Tx, &ThreadRef) + 'static,
    ) -> El {
        let target = self.target.clone();
        let badge = row()
            .key(key.to_owned())
            .h(16.0)
            .gap(3.0)
            .items_center()
            .radius(4.0)
            .child(glyph)
            .child(text(words).font(numbers(font::SMALL)).color(self.app.colors.text_muted))
            .role("link")
            .label(label.clone())
            .help(label)
            .focusable(true)
            .press_on_return()
            .focus_ring(1.5, 0.0, self.app.colors.focus)
            .on_press(move |app: &mut App, tx: &mut Tx| open(app, tx, &target));
        hold::own_press(badge)
    }

    fn pull_request(&self) -> Option<El> {
        let badge = pull_requests::badge(self.app, self.facts.thread)?;
        let glyph = icon(badge.icon, 12.0).color(badge.color);
        let url = badge.url;
        let open = move |app: &mut App, tx: &mut Tx, thread: &ThreadRef| {
            actions::open_pull_request(app, tx, thread, &url);
        };
        Some(self.badge("pull-request", glyph, badge.text, badge.label, open))
    }

    fn issues(&self) -> Option<El> {
        let issues = &self.facts.thread.issues;
        let first = issues.first()?;
        let key = first.display_key.trim_start_matches('#');
        let words = match issues.len() {
            1 => key.to_owned(),
            count => format!("+{count}"),
        };
        let args =
            [("key", first.display_key.as_str().into()), ("title", first.title.as_str().into())];
        let label = t(self.app, "Issue {key}: {title}", &args);
        let c = &self.app.colors;
        let url = first.url.clone();
        let glyph = icon(Icon::CircleDot, 12.0).color(c.text_faint);
        Some(self.badge("issue", glyph, words, label, move |app, tx, thread| {
            let environment = thread.environment.clone();
            actions::open_beside(app, tx, thread, Panel::Issue { environment, url: url.clone() });
        }))
    }

    fn subagents(&self) -> El {
        let c = &self.app.colors;
        let count = i64::from(self.facts.thread.running_subagent_count.unwrap_or_default());
        let label =
            if count == 1 { "{count} subagent running" } else { "{count} subagents running" };
        let label = t(self.app, label, &[("count", count.into())]);
        row()
            .gap(3.0)
            .items_center()
            .child(icon(Icon::Bot, 12.0).color(c.link))
            .child(text(count.to_string()).font(numbers(font::SMALL)).color(c.text_muted))
            .role("img")
            .label(label.clone())
            .help(label)
    }

    pub fn is_held(&self) -> bool {
        hold::stage(self.app, self.target).is_some_and(|stage| stage != hold::Stage::Emptying)
    }

    /// What the row says at its end: what the person should not miss, how long the agent has been
    /// at work, or when it last did something.
    pub fn corner(&self) -> El {
        let c = &self.app.colors;
        let facts = &self.facts;
        if self.is_held() {
            let words = text(t(self.app, "Keep holding", &[])).font(font::SMALL);
            return words.color(c.text_muted).nowrap();
        }
        if let Some(left) = facts.wakes_in(self.app) {
            return row()
                .gap(4.0)
                .items_center()
                .child(icon(Icon::AlarmClock, 12.0).color(c.text_faint))
                .child(text(left).font(numbers(font::SMALL)).color(c.text_muted));
        }
        let mark = facts.mark(self.app);
        if let Some(mark) = &mark {
            let label = || text(mark.label.clone()).font(font::SMALL_MEDIUM).color(mark.color);
            if mark.in_words {
                return label();
            }
            if matches!(self.look.place, Place::Returned { .. })
                && facts.status == t3_store::ThreadStatus::Ready
                && !facts.woke
            {
                return row()
                    .gap(4.0)
                    .items_center()
                    .child(icon(Icon::Check, 12.0).color(mark.color))
                    .child(label());
            }
        }
        let (words, color) = match facts.since() {
            Some(since) => (facts.duration(self.app, since), c.text_muted),
            None => (facts.ago(self.app), c.text_faint),
        };
        let time = text(words).font(numbers(font::SMALL)).color(color);
        if let Some(mark) = mark
            && self.shape == Shape::Card
            && !(self.look.place == Place::Working && mark.is_working_sign())
        {
            return row().gap(2.0).items_center().child(mark.draw()).child(time);
        }
        time
    }
}

/// Digits of one width, so a running time does not shake its neighbours.
pub fn numbers(style: TextStyle) -> TextStyle {
    style.features("'tnum' 1")
}

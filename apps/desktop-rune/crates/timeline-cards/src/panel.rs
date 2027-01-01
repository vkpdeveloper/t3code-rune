//! The subagents panel: what every helper of a thread does. Those that wait for you come first, with
//! what answers them, then the tree of who works for whom. A press on one shows its latest steps in
//! place of the tree.

mod follow;
mod peek;
mod stop;
mod stuck;

use std::borrow::Cow;

use rune::{Color, Cx, El, GrowthSpec, ScrollSpec, Tx, col, el, row, text};
use rune_kit::Placement;
use t3_core::intent::Navigate;
use t3_core::{App, Route, ThreadRef};
use t3_prefs::{next_ago_change, now_ms, t, t_in, tr};
use t3_store::{DetailState, ModelSelection, RemoteChild, Status, Store, Thread, Timestamp};
use t3_ui::{
    Button, ButtonKind, ButtonSize, Empty, Icon, busy, disclosure_chevron, font, hover_card, icon,
    motion, status_dot,
};

use crate::overview::{self, Agent, AgentStatus, Counts, Member, Overview, Phase};
use crate::subagent::{self, About};
use crate::{clock, names, problem, state, text as plain};

pub(crate) use follow::register;

const INDENT: f32 = 20.0;
const ROW: f32 = 30.0;
const TINY: rune::TextStyle = font::TINY.features("'tnum' 1");

fn for_thread<'a>(store: &'a Store, thread: &'a ThreadRef) -> Overview<'a> {
    let detail = store.detail(thread);
    let shell = store.shell(&thread.environment);
    let runs = detail.map_or(&[][..], |detail| &detail.runs);
    let records = detail.map_or(&[][..], |detail| &detail.subagents);
    let threads = shell.into_iter().flat_map(|shell| shell.threads());
    overview::overview(store, &thread.thread, runs, records, threads)
}

/// The same identities and activity the panel shows, including nested and remote agents.
pub fn subagent_activity(store: &Store, thread: &ThreadRef) -> Vec<(String, bool)> {
    for_thread(store, thread)
        .everyone()
        .map(|agent| (agent.key.clone(), agent.subtree_active))
        .collect()
}

/// The panel as a whole. It has the focus while you peek, so that the arrows and Escape work.
fn panel_key(thread: &ThreadRef) -> String {
    format!("subagents-{}-{}", thread.environment, thread.thread)
}

/// Every agent `thread` started and what each is doing. Fills its parent.
pub fn subagents_panel(
    app: &App,
    cx: &mut Cx<App>,
    thread: &ThreadRef,
    opened: &[ThreadRef],
) -> El {
    let overview = for_thread(app.get::<Store>(), thread);
    if overview.agents.is_empty() {
        return nothing(app, thread);
    }
    let key = panel_key(thread);
    let width = cx.layout_size(&key).map_or(380.0, |[width, _]| width);
    let view = View::new(app, thread, opened, &overview, width);
    let content = match peek::view(&view, cx) {
        Some(peek) => peek,
        None => view.list(cx),
    };
    let (opens, closes, keys) = (thread.clone(), thread.clone(), thread.clone());
    col()
        .key(key)
        .w_full()
        .h_full()
        .min_h(0.0)
        .focusable(true)
        .no_focus_ring()
        .on_key(move |app: &mut App, event: &rune::KeyEvent, tx: &mut Tx| {
            peek::keys(app, tx, &keys, event)
        })
        .on_mount(move |app: &mut App, _: &mut Tx| follow::start(app, &opens))
        .on_unmount(move |app: &mut App, _: &mut Tx| follow::end(app, &closes))
        .child(content)
}

fn nothing(app: &App, thread: &ThreadRef) -> El {
    let store = app.get::<Store>();
    let whole = || col().w_full().h_full().center();
    let state = store.detail(thread).map(|detail| (&detail.state, detail.is_loaded()));
    let expected = store.thread(thread).is_some_and(|t| t.running_subagent_count.unwrap_or(0) > 0);
    match state {
        Some((DetailState::Failed(reason), false)) => {
            let retried = thread.clone();
            let retry = Button::new(t(app, "Retry", &[])).key("subagents-retry").on_press(
                move |app, tx| {
                    t3_store::close_thread(app, &retried);
                    t3_store::open_thread(app, &retried);
                    tx.animated();
                },
            );
            Empty::new(t(app, "Could not load subagents", &[]))
                .description(reason.clone())
                .compact()
                .action(retry)
                .build(app)
        }
        Some((_, true)) if !expected => {
            Empty::new(t(app, "No subagents yet", &[])).icon(Icon::Bot).compact().build(app)
        }
        _ => whole().child(busy(app, t(app, "Loading\u{2026}", &[]))),
    }
}

/// `2 of 12 done · 1 failed`. Who waits or works is on show right below.
fn summary(app: &App, counts: &Counts) -> String {
    let (done, total) = (counts.done.into(), counts.total().into());
    let mut parts = vec![t(app, "{done} of {total} done", &[("done", done), ("total", total)])];
    let rest = [(counts.failed, "{count} failed"), (counts.stopped, "{count} stopped")];
    let rest = rest.into_iter().filter(|(count, _)| *count > 0);
    parts.extend(rest.map(|(count, words)| t(app, words, &[("count", count.into())])));
    parts.join(" \u{b7} ")
}

fn short_status(app: &App, status: AgentStatus) -> String {
    let AgentStatus::Run(run) = status else { return subagent::status_label(app, status) };
    let word = match overview::plain_status(run) {
        Status::Pending => "Queued",
        Status::Running => "Running",
        Status::Waiting => "Waiting",
        Status::Completed => "Done",
        Status::Failed => "Failed",
        Status::Idle => "Idle",
        _ => "Stopped",
    };
    t_in(app, "agent status", word, &[])
}

/// One helper as the panel shows it, whether the thread, another helper or a workflow started it.
struct Helper<'a> {
    key: String,
    depth: usize,
    title: String,
    /// The helper it works for. None when that is the thread itself.
    boss: Option<String>,
    status: AgentStatus,
    active: bool,
    started: Option<Timestamp>,
    ended: Option<Timestamp>,
    updated: Option<Timestamp>,
    environment: &'a str,
    instance: &'a str,
    driver: Option<&'a str>,
    model: Option<&'a str>,
    selection: Option<Cow<'a, ModelSelection>>,
    prompt: Option<&'a str>,
    report: Option<&'a str>,
    /// A workflow took its result from an earlier run.
    cached: bool,
    remote: Option<&'a RemoteChild>,
    thread: Option<&'a Thread>,
    child: Option<ThreadRef>,
    /// None for the members of a workflow, which stop with it.
    agent: Option<&'a Agent<'a>>,
    /// Whether the members of this workflow are on show. None for anything else.
    unfolded: Option<bool>,
}

impl Helper<'_> {
    /// Rune knows its machine only through another one, which lets it read but not answer.
    fn is_read_only(&self, app: &App) -> bool {
        self.remote.is_some_and(|remote| !app.environments.contains_key(&remote.environment_id))
    }

    fn spent(&self, app: &App, compact: bool) -> Option<String> {
        clock::elapsed(app, self.started, self.ended, self.active, compact)
    }
}

enum Line<'a> {
    Helper(Box<Helper<'a>>),
    Phase {
        phase: Phase<'a>,
        index: u32,
        key: String,
        depth: usize,
        open: bool,
    },
    /// Over the teams that are finished.
    Finished {
        open: bool,
    },
}

struct View<'a> {
    app: &'a App,
    parent: &'a ThreadRef,
    opened: &'a [ThreadRef],
    thread: Option<&'a Thread>,
    overview: &'a Overview<'a>,
    width: f32,
}

impl<'a> View<'a> {
    fn new(
        app: &'a App,
        parent: &'a ThreadRef,
        opened: &'a [ThreadRef],
        overview: &'a Overview<'a>,
        width: f32,
    ) -> Self {
        let thread = app.get::<Store>().thread(parent).map(|it| &**it);
        Self { app, parent, opened, thread, overview, width }
    }

    fn list(&self, cx: &Cx<App>) -> El {
        let app = self.app;
        let rows = self.lines(false).into_iter().map(|line| match line {
            Line::Helper(helper) => self.row(&helper),
            Line::Phase { phase, index, key, depth, open } => {
                phase_row(app, &phase, index, &key, depth, open)
            }
            Line::Finished { open } => self.finished(open),
        });
        let list = col()
            .key("subagents-list")
            .role("list")
            .focus_group()
            .label(t(app, "Subagents", &[]))
            .w_full()
            .px(6.0)
            .pb(8.0)
            .growth(GrowthSpec { spring: motion::LAYOUT, ..GrowthSpec::default() })
            .virtualize(ROW)
            .children(rows);
        let scroller = col()
            .key("subagents-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec::default())
            .children(stuck::list(self, cx))
            .child(list);
        col().w_full().h_full().min_h(0.0).child(self.head()).child(scroller)
    }

    /// How far everyone is, and the button that stops them all. It asks first, in its own place.
    fn head(&self) -> El {
        let app = self.app;
        let c = &app.colors;
        let counts = &self.overview.counts;
        let can_stop = stop::count(self.overview);
        let sure_key = format!("{}-stop-all", panel_key(self.parent));
        let asks = can_stop > 0 && state::is_open(app, &sure_key, false);
        let button = |label: &str, key: &str, kind| {
            Button::new(t(app, label, &[]))
                .key(format!("subagents-{key}"))
                .kind(kind)
                .size(ButtonSize::Xs)
        };
        let set = |open: bool| {
            let key = sure_key.clone();
            move |app: &mut App, tx: &mut Tx| state::set_open(app, tx, &key, open)
        };
        let words = if asks {
            let words =
                "{count, plural, one {Stop {count} subagent?} other {Stop {count} subagents?}}";
            t(app, words, &[("count", can_stop.into())])
        } else {
            summary(app, counts)
        };
        let buttons = if asks {
            let (parent, shut) = (self.parent.clone(), set(false));
            let stop =
                button("Stop all", "stop-all-now", ButtonKind::Danger).on_press(move |app, tx| {
                    shut(app, tx);
                    stop::all(app, tx, &parent);
                });
            let keep = button("Keep going", "keep-going", ButtonKind::Ghost).on_press(set(false));
            vec![keep.build(app), stop.build(app)]
        } else if can_stop > 0 {
            let stop = button("Stop all", "stop-all", ButtonKind::GhostMuted).on_press(set(true));
            vec![stop.build(app)]
        } else {
            Vec::new()
        };
        let ink = if asks { c.text } else { c.text_muted };
        let line = row()
            .w_full()
            .h(36.0)
            .gap(6.0)
            .items_center()
            .child(text(words).font(font::SMALL).color(ink).truncate().shrink().min_w(0.0))
            .child(el().grow(1.0))
            .children(buttons);
        let part = |count: usize, ink: Color| {
            (count > 0).then(|| el().h_full().w(0.0).grow(count as f32).fill(ink))
        };
        let bar = row()
            .w_full()
            .h(3.0)
            .radius(1.5)
            .clip_rounded(1.5)
            .fill(c.raised)
            .a11y_hidden()
            .children(part(counts.done, c.accent))
            .children(part(counts.total() - counts.done, Color::TRANSPARENT));
        col()
            .w_full()
            .pl(14.0)
            .pr(8.0)
            .pb(10.0)
            .child(line)
            .child(row().w_full().pr(6.0).child(bar))
    }

    fn finished_key(&self) -> String {
        format!("{}-finished", panel_key(self.parent))
    }

    /// The helpers in the order they stand in. `all` ignores what is folded.
    fn lines(&self, all: bool) -> Vec<Line<'a>> {
        let (agents, live) = (&self.overview.agents, self.overview.live);
        let mut lines = Vec::new();
        for (index, agent) in agents.iter().enumerate() {
            if index == live {
                // With nobody at work, what they did is all there is to see.
                let open = state::is_open(self.app, &self.finished_key(), live == 0);
                lines.push(Line::Finished { open });
                if !open && !all {
                    break;
                }
            }
            self.agent(agent, agent.depth, all, &mut lines);
        }
        lines
    }

    fn helpers(&self) -> Vec<Helper<'a>> {
        let lines = self.lines(true).into_iter();
        lines
            .filter_map(|line| if let Line::Helper(helper) = line { Some(*helper) } else { None })
            .collect()
    }

    fn agent(&self, agent: &'a Agent<'a>, depth: usize, all: bool, lines: &mut Vec<Line<'a>>) {
        let app = self.app;
        let record = agent.record;
        let remote = record.and_then(|record| record.remote_child.as_ref());
        let title = subagent::title(
            app,
            record,
            &[
                agent.thread.map(|thread| thread.title.as_str()),
                remote.and_then(|remote| remote.title.as_deref()),
            ],
        );
        let environment = &self.parent.environment;
        let own = agent
            .thread_id
            .map(|id| ThreadRef { environment: environment.clone(), thread: id.into() });
        let child = record.and_then(|record| subagent::thread_of(app, self.parent, record)).or(own);

        let place: &'a str = remote.map_or(environment, |remote| &remote.environment_id);
        let known = record.and_then(|record| record.model.as_deref()).filter(|m| !m.is_empty());
        let selection = record
            .and_then(|record| record.model_selection.as_ref())
            .or(agent.thread.filter(|_| known.is_none()).map(|thread| &thread.model_selection));
        let instance = selection
            .map(|selection| &selection.instance_id)
            .or(record.map(|record| &record.provider_instance_id))
            .or(agent.thread.map(|thread| &thread.provider_instance_id));
        let parked = agent.status == AgentStatus::Run(Status::Idle)
            && record.is_some_and(|record| record.parked == Some(true));
        let report = record.filter(|_| !agent.restarted).and_then(|record| {
            let AgentStatus::Run(run) = agent.status else { return None };
            plain::report(run, record.result.as_deref(), record.progress.as_deref())
        });

        let key = format!("subagent-{}", agent.key);
        let members = agent.workflow().zip(record);
        let unfolded = members
            .map(|_| all || state::is_open(app, &format!("{key}-members"), agent.subtree_active));
        let helper = Helper {
            key: key.clone(),
            depth,
            boss: boss(lines, depth),
            title,
            status: if parked { AgentStatus::Run(Status::Waiting) } else { agent.status },
            active: agent.active,
            started: agent.started,
            ended: agent.ended,
            updated: agent.updated,
            environment: place,
            instance: instance.map_or("", |instance| instance),
            driver: record.map(|record| &*record.driver),
            model: known.or(selection.map(|it| &*it.model)).filter(|model| !model.is_empty()),
            selection: selection.map(Cow::Borrowed),
            prompt: record.map(|record| record.prompt.as_str()),
            report,
            cached: false,
            remote,
            thread: agent.thread,
            child,
            agent: Some(agent),
            unfolded,
        };
        let (instance, driver) = (helper.instance, helper.driver);
        lines.push(Line::Helper(Box::new(helper)));

        let Some((workflow, record)) = members.filter(|_| unfolded == Some(true)) else { return };
        for phase in overview::phases(record, workflow) {
            let phase_key = phase.index.map(|index| (index, format!("{key}-phase-{index}")));
            let members = phase.members.clone();
            if let Some((index, phase_key)) = phase_key {
                // A member can be done while those it started are not.
                let below = members.iter().filter_map(|member| {
                    let thread = member.agent.child_thread_id.as_deref()?;
                    self.overview.under_members.get(thread)
                });
                let busy = phase.is_running() || below.flatten().any(|agent| !agent.is_finished());
                let open = all || state::is_open(app, &phase_key, busy);
                let depth = depth + 1;
                lines.push(Line::Phase { phase, index, key: phase_key, depth, open });
                if !open {
                    continue;
                }
            }
            for member in members {
                let thread = member.agent.child_thread_id.as_deref();
                let helper = self.member(member, &key, depth + 1, instance, driver);
                lines.push(Line::Helper(Box::new(helper)));
                let below = thread.and_then(|thread| self.overview.under_members.get(thread));
                for agent in below.into_iter().flatten() {
                    self.agent(agent, depth + 1 + agent.depth, all, lines);
                }
            }
        }
    }

    fn member(
        &self,
        member: Member<'a>,
        workflow: &str,
        depth: usize,
        instance: &'a str,
        driver: Option<&'a str>,
    ) -> Helper<'a> {
        let app = self.app;
        let agent = member.agent;
        let active = member.status.is_active();
        let environment = &self.parent.environment;
        let child = agent
            .child_thread_id
            .clone()
            .map(|thread| ThreadRef { environment: environment.clone(), thread });
        let thread =
            child.as_ref().and_then(|child| app.get::<Store>().thread(child)).map(|it| &**it);
        let selection = agent.effort.as_ref().map(|effort| ModelSelection {
            instance_id: instance.into(),
            model: agent.model.clone().unwrap_or_default(),
            options: serde_json::json!({ "effort": effort }),
        });
        Helper {
            key: format!("{workflow}-member-{}", agent.index),
            depth,
            title: agent.label.clone(),
            boss: None,
            status: AgentStatus::of(thread, member.status),
            active,
            started: member.started,
            ended: member.ended,
            updated: member.ended,
            environment,
            instance,
            driver,
            model: agent.model.as_deref(),
            selection: selection.map(Cow::Owned),
            prompt: agent.prompt.as_deref(),
            report: agent.result.as_deref().filter(|_| !active),
            cached: agent.cached == Some(true),
            remote: None,
            thread,
            child,
            agent: None,
            unfolded: None,
        }
    }

    /// What a helper is at, in words, and the color of them.
    fn words(&self, helper: &Helper) -> (String, Color) {
        let app = self.app;
        let c = &app.colors;
        let word = || short_status(app, helper.status);
        if helper.status.needs_user() {
            return (word(), c.attention);
        }
        if let Some((reset, resumes)) = helper.thread.and_then(problem::limit_ends) {
            let time = tr(app).upcoming(reset.0, now_ms());
            let (words, ink) = if resumes {
                ("Resumes {time}", c.text_muted)
            } else {
                ("Usage limit until {time}", c.attention)
            };
            return (t(app, words, &[("time", time.into())]), ink);
        }
        let below = helper.agent.map_or(0, |agent| agent.busy_children);
        let waits = helper.status == AgentStatus::Run(Status::Waiting)
            || helper.thread.is_some_and(|it| it.blocked_on_thread_wait == Some(true));
        if waits && below > 0 {
            return (
                t(app, "Waits for {count} under it", &[("count", below.into())]),
                c.text_muted,
            );
        }
        if helper.active {
            return (self.doing(helper).unwrap_or_else(word), c.text_muted);
        }
        if helper.cached {
            return (t(app, "Cached", &[]), c.text_muted);
        }
        let said = self.said(helper).map(|said| format!("{} \u{b7} {said}", word()));
        let failed = helper.status == AgentStatus::Run(Status::Failed);
        (said.unwrap_or_else(word), if failed { c.error } else { c.text_muted })
    }

    /// The step a helper is at. Only an open conversation has it; the rest say what they reported.
    fn doing(&self, helper: &Helper) -> Option<String> {
        let app = self.app;
        let child = helper.child.as_ref();
        // Helpers on another machine are threads of their own there, and those are followed.
        let listed = child.filter(|_| helper.thread.is_some_and(|thread| thread.is_listed()));
        let line = listed.and_then(|child| t3_activity::line(app, child));
        line.map(|line| line.text.clone())
            .or_else(|| {
                let child = child?;
                let detail = app.get::<Store>().detail(child)?;
                let mut items = detail.items().rev();
                let step = items.find(|item| {
                    t3_timeline_work::is_work(item) && t3_timeline_work::is_shown(item)
                })?;
                t3_timeline_work::spoken_step(app, child, step)
            })
            .or_else(|| self.said(helper))
    }

    /// What a helper reported, or said last.
    fn said(&self, helper: &Helper) -> Option<String> {
        let said = helper.thread.and_then(|thread| thread.latest_visible_message.as_ref());
        let said = said.filter(|message| &*message.role == "assistant").map(|m| m.text.as_str());
        preview(helper.report.or(said))
    }

    fn row(&self, helper: &Helper) -> El {
        let app = self.app;
        let c = &app.colors;
        let key = &helper.key;
        let indent = helper.depth.min(3) as f32 * INDENT;
        let (words, ink) = self.words(helper);
        let small = |value: String, ink: Color| text(value).font(TINY).color(ink);

        let mut actions = Vec::new();
        let title = &helper.title;
        actions.extend(
            helper.agent.and_then(|agent| stop::button(app, self.parent, agent, key, title)),
        );
        if let Some(child) = helper.child.clone() {
            let label = t(app, "Open in main view", &[]);
            actions.push(
                Button::icon(Icon::ArrowUpRight, label.clone())
                    .key(format!("{key}-main"))
                    .ghost()
                    .size(ButtonSize::Micro)
                    .tooltip(label)
                    .on_press(move |app, tx| app.emit(tx, Navigate(Route::Thread(child.clone()))))
                    .build(app),
            );
        }
        let spent = helper.spent(app, true);
        // The actions take the place of the numbers while the pointer is on the row.
        let numbers = |content: El| {
            if actions.is_empty() { content } else { content.group_opacity(1.0, 0.0) }
        };
        let changed = helper.child.as_ref().and_then(|it| follow::changed(app, it, helper.thread));
        let changed = changed.map(|(added, removed)| {
            let added = (added > 0).then(|| (format!("+{added}"), c.success));
            let removed = (removed > 0).then(|| (format!("-{removed}"), c.error));
            [added, removed].into_iter().flatten().collect::<Vec<_>>()
        });
        // About how much of the row all but the name and the state take.
        let wide = |words: &str| words.chars().count() as f32 * 6.2 + 8.0;
        let numbers_room: f32 = changed.iter().flatten().map(|(count, _)| wide(count)).sum();
        let mut taken = numbers_room + spent.as_deref().map_or(0.0, wide);
        if helper.remote.is_some() {
            taken += 98.0;
        }
        if helper.is_read_only(app) {
            taken += 60.0;
        }
        if helper.unfolded.is_some() {
            taken += 28.0;
        }
        let changed = changed.map(|counts| {
            row().gap(4.0).children(counts.into_iter().map(|(count, ink)| small(count, ink)))
        });
        let on = helper.remote.map(|remote| {
            let on = t(app, "on {environment}", &[("environment", (&remote.label).into())]);
            small(on, c.text_muted).key("on").max_w(90.0).truncate()
        });
        let read_only = helper.is_read_only(app).then(|| {
            let why = read_only_words(app, helper);
            small(t(app, "Read only", &[]), c.text_muted).key("read-only").help(why)
        });
        let chevron = helper.unfolded.map(|unfolded| {
            let args = &[("label", title.into())];
            let label = if unfolded {
                t(app, "Collapse {label}", args)
            } else {
                t(app, "Expand {label}", args)
            };
            let toggled = format!("{key}-members");
            Button::icon(Icon::ChevronDown, label)
                .key(format!("{key}-fold"))
                .ghost()
                .size(ButtonSize::Micro)
                .lead_el(disclosure_chevron(app, unfolded, 12.0))
                .expanded(unfolded)
                .on_press(move |app, tx| state::set_open(app, tx, &toggled, !unfolded))
                .build(app)
        });
        let opened = helper.child.as_ref().is_some_and(|child| self.opened.contains(child));
        let opened = opened.then(|| {
            icon(Icon::PanelRight, 12.0).color(c.accent).help(t(app, "Open", &[])).key("opened")
        });

        // A long name leaves room for the state, which is what people look for.
        let room = self.width - 52.0 - indent - taken;
        let state_room = wide(&words).min(room * 0.42);
        let mut line = row()
            .key(key.clone())
            .role("listitem")
            .label(format!("{title}, {words}"))
            .w_full()
            .h(ROW)
            .pl(8.0 + indent)
            .pr(8.0)
            .gap(8.0)
            .items_center()
            .radius(8.0)
            .hover_group()
            .hover_fill(c.hover())
            .children(guides(app, helper.depth))
            .child(lead(app, helper))
            .child(
                text(title.clone())
                    .key("name")
                    .font(font::ROW_MEDIUM)
                    .color(c.text)
                    .truncate()
                    .max_w((room - state_room).max(80.0)),
            )
            .children(opened)
            .children(on)
            .children(read_only)
            .child(
                text(words).key("state").font(font::SMALL).color(ink).truncate().w(0.0).grow(1.0),
            )
            .children(chevron)
            .children(changed.map(|changed| numbers(changed).key("changed")))
            .children(spent.map(|spent| numbers(small(spent, c.text_muted)).key("spent")));
        if !actions.is_empty() {
            let actions = row()
                .gap(2.0)
                .items_center()
                .children(actions)
                .group_opacity(0.0, 1.0)
                .group_focus_within(format!("{key}-trigger"));
            line = line.child(actions.pin(None, Some(ROW / 2.0 - 10.0), Some(6.0), None));
        }
        let (parent, key, child) = (self.parent.clone(), key.clone(), helper.child.clone());
        line = line.focusable(true).press_on_return().focus_ring(1.5, -1.5, c.focus).on_press(
            move |app: &mut App, tx: &mut Tx| {
                let mods = tx.mods();
                // As everywhere, with the key held it opens in the other place at once.
                match &child {
                    Some(child) if mods.cmd || mods.ctrl => {
                        subagent::open(app, tx, &parent, child);
                    }
                    _ => peek::show(app, tx, &parent, &key),
                }
            },
        );
        hover_card(app, &helper.key, line, Placement::LeftStart, || self.about(helper))
    }

    fn about(&self, helper: &Helper) -> El {
        let app = self.app;
        subagent::about(
            app,
            About {
                title: &helper.title,
                environment: helper.environment,
                instance: helper.instance,
                driver: helper.driver,
                model: helper.model,
                selection: helper.selection.as_deref(),
                status: helper.status,
                elapsed: helper.spent(app, false),
                updated: helper.updated.filter(|_| !helper.active).map(|at| {
                    let now = now_ms();
                    clock::redraw_at(app, next_ago_change(at.0, now));
                    tr(app).ago(at.0, now)
                }),
                report: helper.report,
                parent: self.thread.filter(|_| helper.agent.is_some()),
                child: helper.thread.filter(|_| helper.agent.is_some()),
            },
        )
    }

    /// The line the finished teams fold into.
    fn finished(&self, open: bool) -> El {
        let app = self.app;
        let agents = self.overview.agents[self.overview.live..].iter();
        let failed = agents.clone().filter(|it| it.status == AgentStatus::Run(Status::Failed));
        let failed = failed.count();
        let words = t(app, "{count} finished", &[("count", agents.len().into())]);
        let failed = (failed > 0).then(|| {
            let words = t(app, "{count} failed", &[("count", failed.into())]);
            text(words).font(TINY).color(app.colors.error)
        });
        fold_row(app, &self.finished_key(), 0, open, words, failed)
    }
}

/// The nearest helper above the next line that stands one step to the left of it.
fn boss(lines: &[Line], depth: usize) -> Option<String> {
    let mut above = lines.iter().rev().filter_map(|line| match line {
        Line::Helper(helper) => Some(helper),
        _ => None,
    });
    let boss = above.find(|helper| helper.depth < depth)?;
    Some(boss.title.clone())
}

fn read_only_words(app: &App, helper: &Helper) -> String {
    let label = helper.remote.map_or("", |remote| remote.label.as_str());
    t(app, "Connect to {environment} to answer or stop it.", &[("environment", label.into())])
}

/// A line down from each helper above, to those who work for it.
fn guides(app: &App, depth: usize) -> impl Iterator<Item = El> + use<> {
    let ink = app.colors.hairline;
    (0..depth.min(3)).map(move |level| {
        let x = 11.0 + level as f32 * INDENT;
        let line = el().absolute(x, 0.0).w(1.0).h_full().fill(ink).a11y_hidden();
        line.key(format!("guide-{level}"))
    })
}

/// The state as a mark: a ring for those that have not begun, a square for the stopped.
fn lead(app: &App, helper: &Helper) -> El {
    let c = &app.colors;
    let limited = helper.agent.is_some_and(|agent| agent.limited);
    let mark = match helper.status {
        _ if limited => status_dot(c.attention, 8.0),
        AgentStatus::Run(Status::Pending | Status::Idle) => {
            el().size(8.0, 8.0).radius(4.0).border(1.5, c.text_faint)
        }
        AgentStatus::Run(Status::Interrupted | Status::Cancelled) => {
            el().size(8.0, 8.0).radius(2.0).fill(c.text_faint)
        }
        status => status_dot(color(app, status), 8.0),
    };
    row().size(8.0, 8.0).a11y_hidden().child(mark)
}

fn phase_row(app: &App, phase: &Phase, index: u32, key: &str, depth: usize, open: bool) -> El {
    let title = match phase.title {
        Some(title) => title.to_owned(),
        None => t(app, "Phase {index}", &[("index", (index + 1).into())]),
    };
    let running = phase.is_running();
    let ended = phase.ended().filter(|_| !running);
    let spent = clock::elapsed(app, phase.started(), ended, running, true);
    let count = format!("{}/{}", phase.settled(), phase.members.len());
    let ends = [Some(count), spent].into_iter().flatten();
    let ends = ends.map(|words| text(words).font(TINY).color(app.colors.text_muted));
    fold_row(app, key, depth, open, title, ends)
}

fn fold_row(
    app: &App,
    key: &str,
    depth: usize,
    open: bool,
    title: String,
    ends: impl IntoIterator<Item = El>,
) -> El {
    let c = &app.colors;
    let toggled = key.to_owned();
    row()
        .key(key.to_owned())
        .role("button")
        .label(title.clone())
        .expanded(open)
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, -1.5, c.focus)
        .w_full()
        .h(28.0)
        .pl(6.0 + depth.min(3) as f32 * INDENT)
        .pr(8.0)
        .gap(6.0)
        .items_center()
        .radius(8.0)
        .hover_fill(c.hover())
        .children(guides(app, depth))
        .on_press(move |app: &mut App, tx: &mut Tx| state::set_open(app, tx, &toggled, !open))
        .child(disclosure_chevron(app, open, 12.0))
        .child(
            text(title).font(font::TINY_MEDIUM).color(c.text_muted).truncate().shrink().grow(1.0),
        )
        .children(ends)
}

/// The provider's mark with the agent's state on its corner.
fn avatar(
    app: &App,
    environment: &str,
    instance: &str,
    driver: Option<&str>,
    status: AgentStatus,
) -> El {
    let c = &app.colors;
    let ink = color(app, status);

    // The ring keeps the dot apart from the mark.
    let dot = row().absolute(16.0, 16.0).size(10.0, 10.0).center().radius(5.0).fill(c.canvas);
    row()
        .size(24.0, 24.0)
        .center()
        .radius(12.0)
        .fill(c.raised)
        .a11y_hidden()
        .child(names::mark(app, environment, instance, driver, 14.0))
        .child(dot.child(status_dot(ink, 6.0)))
}

/// What an agent said last, without the line that names the model it got.
fn preview(said: Option<&str>) -> Option<String> {
    let said = said?.trim_start();
    let asked = said.get(..16).is_some_and(|head| head.eq_ignore_ascii_case("requested model "));
    let rest = asked.then(|| {
        let (_, rest) = said.split_once("the provider reported running ")?;
        rest.split_once(". ").or_else(|| rest.split_once(".\n")).map(|(_, rest)| rest)
    });
    plain::card_detail(rest.flatten().or(Some(said)))
}

fn color(app: &App, status: AgentStatus) -> Color {
    let c = &app.colors;
    let AgentStatus::Run(run) = status else { return c.attention };
    match run {
        Status::Completed => c.success,
        Status::Failed => c.error,
        status if status.is_active() => c.accent,
        _ => c.text_muted,
    }
}

fn facts(app: &App, agent: &Agent) -> El {
    let status = agent.status;
    let elapsed = if agent.active {
        clock::elapsed(app, agent.started, None, true, false)
    } else {
        agent.started.zip(agent.ended).map(|(start, end)| tr(app).duration(end.0 - start.0))
    };
    row()
        .gap(4.0)
        .items_center()
        .child(text(short_status(app, status)).font(TINY).color(color(app, status)))
        .children(
            elapsed.map(|time| text(format!("· {time}")).font(TINY).color(app.colors.text_muted)),
        )
}

pub fn agent_header(app: &App, owner: &ThreadRef, child: &ThreadRef, title: &str) -> El {
    let store = app.get::<Store>();
    let record = store
        .detail(owner)
        .into_iter()
        .flat_map(|d| &d.subagents)
        .filter(|it| subagent::thread_of(app, owner, it).as_ref() == Some(child))
        .reduce(|known, next| if overview::is_newer(next, known) { next } else { known });
    let thread = store
        .thread(child)
        .map(|it| &**it)
        .or_else(|| store.detail(child).filter(|it| it.is_loaded()).map(|it| &it.thread));
    let agent =
        overview::agent(format!("thread:{}", child.thread), 0, Some(&child.thread), thread, record);
    let instance = thread
        .map(|it| &*it.provider_instance_id)
        .or_else(|| record.map(|it| &*it.provider_instance_id))
        .unwrap_or_default();
    let icon =
        avatar(app, &child.environment, instance, record.map(|it| &*it.driver), agent.status);
    let stop = stop::button(app, owner, &agent, &format!("subagent-{}", agent.key), title);
    row()
        .grow(1.0)
        .min_w(0.0)
        .gap(6.0)
        .items_center()
        .child(icon)
        .child(
            text(title.to_owned())
                .font(font::SMALL_MEDIUM)
                .color(app.colors.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .help_when_truncated(title.to_owned()),
        )
        .child(facts(app, &agent))
        .children(stop)
}

pub fn provider_info(app: &App, child: &ThreadRef, thread: &Thread) -> El {
    let selection = &thread.model_selection;
    let env = &child.environment;
    let instance = &selection.instance_id;
    let model = names::model(app, env, instance, &selection.model);
    let effort = names::picked_effort(app, env, selection);
    let agent = overview::agent(String::new(), 0, Some(&child.thread), Some(thread), None);
    row()
        .gap(6.0)
        .items_center()
        .child(names::mark(app, env, instance, None, 16.0))
        .child(
            text(model.clone())
                .font(font::SMALL_MEDIUM)
                .color(app.colors.text)
                .truncate()
                .shrink()
                .help_when_truncated(model),
        )
        .children(effort.map(|label| text(label).font(font::SMALL).color(app.colors.text_muted)))
        .child(el().grow(1.0))
        .child(facts(app, &agent))
}

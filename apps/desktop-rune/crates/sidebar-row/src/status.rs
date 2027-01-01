//! What one thread's row says right now, gathered once per frame so the row can be memoised on it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use rune::{Color, El, Icon as Glyph, el, row};
use t3_core::{App, EnvironmentId, ThreadRef};
use t3_prefs::{next_ago_change, t, t_in, tr};
use t3_store::{Project, Status, Store, Thread, ThreadStatus, Timestamp};
use t3_ui::{Icon, icon, motion};

use crate::snooze_times::{wake_label, wake_minutes};
use crate::state::Rows;

const SECOND: i64 = 1000;
const MINUTE: i64 = 60 * SECOND;
/// More letters than the widest sidebar shows.
const NEWS: usize = 120;
/// How long a check stands where the working sign was.
const CHECKED: i64 = 2_400;

pub struct Facts<'a> {
    pub thread: &'a Arc<Thread>,
    pub project: Option<&'a Arc<Project>>,
    pub status: ThreadStatus,
    pub unread: bool,
    pub woke: bool,
    /// Its run ended well a moment ago, in front of the person.
    pub finished: bool,
    pub snoozed: bool,
    pub snooze_blocker: Option<&'static str>,
    pub now: Timestamp,
}

/// The one sign a row carries. A thread with nothing new has none.
pub struct Mark {
    sign: Sign,
    pub color: Color,
    pub label: String,
    /// The label takes the place of the time, for what the person should not miss.
    pub in_words: bool,
}

/// Where the row says the rest in words, a dot is enough.
enum Sign {
    Dot,
    Half,
    /// For a moment after the work is done.
    Check,
    Icon(Icon),
}

const CHECK: Glyph = Glyph::svg(
    "t3-check-disc",
    r#"<svg viewBox="0 0 16 16"><path fill="currentColor" fill-rule="evenodd" d="M8 1a7 7 0 1 0 0 14A7 7 0 1 0 8 1zM4.33 8.97 7.14 11.78 11.71 6.63 10.29 5.37 7.06 9.02 5.67 7.63z"/></svg>"#,
);

const HALF: Glyph = Glyph::svg(
    "t3-half-circle",
    r#"<svg viewBox="0 0 16 16"><circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M8 4.6a3.4 3.4 0 0 1 0 6.8z" fill="currentColor"/></svg>"#,
);

pub fn working_icon(color: Color) -> El {
    rune::icon(&HALF, 14.0).color(color)
}

impl Mark {
    pub fn is_working_sign(&self) -> bool {
        matches!(self.sign, Sign::Half)
    }

    /// 16 wide and high.
    pub fn draw(&self) -> El {
        let (key, drawn) = match self.sign {
            Sign::Dot => ("dot", el().size(8.0, 8.0).radius(4.0).fill(self.color)),
            Sign::Half => ("half", working_icon(self.color)),
            Sign::Check => ("check", rune::icon(&CHECK, 14.0).color(self.color)),
            Sign::Icon(which) => (which.glyph().name, icon(which, 14.0).color(self.color)),
        };
        let lands = matches!(self.sign, Sign::Check);
        let drawn = drawn.key(key).transition(if lands { motion::check() } else { motion::swap() });
        let place = row().size(16.0, 16.0).center().child(drawn);
        place.role("img").label(self.label.clone()).help(self.label.clone())
    }
}

/// Which threads were at work when last drawn. Only what is on screen is looked at, and a thread
/// that finished out of sight has nothing to show when it comes back.
#[derive(Default)]
pub struct Finishing(HashMap<ThreadRef, Option<Timestamp>>);

impl Finishing {
    fn until(&self, target: &ThreadRef) -> Option<Timestamp> {
        self.0.get(target).copied().flatten()
    }

    /// Until when `thread` shows that it just finished.
    fn observe(&mut self, target: &ThreadRef, now: Timestamp, work: Work) -> Option<Timestamp> {
        match (work, self.0.get(target).copied()) {
            (Work::Active, Some(None)) | (Work::Other, None) => None,
            (Work::Active, _) => {
                self.0.insert(target.clone(), None);
                None
            }
            (Work::Done(ended), Some(None)) if now.0 - ended.0 < MINUTE => {
                let until = now.plus(CHECKED);
                self.0.insert(target.clone(), Some(until));
                Some(until)
            }
            (Work::Done(_), Some(Some(until))) if now < until => Some(until),
            (Work::Done(_), None) => None,
            _ => {
                self.0.remove(target);
                None
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Work {
    Active,
    /// The last run completed, and when.
    Done(Timestamp),
    Other,
}

fn just_finished(app: &App, target: &ThreadRef, thread: &Thread, status: ThreadStatus) -> bool {
    let Some(rows) = app.try_get::<Rows>() else { return false };
    let work = match (status, thread.latest_run_completed_at) {
        (ThreadStatus::Preparing | ThreadStatus::Working, _) => Work::Active,
        (ThreadStatus::Ready, Some(ended)) if thread.status == Status::Completed => {
            Work::Done(ended)
        }
        _ => Work::Other,
    };
    let mut finishing = rows.finishing.borrow_mut();
    let before = finishing.until(target);
    let until = finishing.observe(target, Timestamp::now(), work);
    if until.is_some() && until != before {
        // The check fades into the usual sign.
        t3_ui::after(app, Duration::from_millis(CHECKED as u64), |_, tx| tx.animated());
    }
    until.is_some()
}

/// Whether a thread drawn at work has stopped since. News from a server lands without motion
/// unless someone asks for it, and the check should be seen to land.
pub fn has_news(app: &App, environment: &EnvironmentId) -> bool {
    let (store, finishing) = (app.get::<Store>(), app.get::<Rows>().finishing.borrow());
    let mut working = finishing.0.iter().filter(|(_, until)| until.is_none());
    working.any(|(thread, _)| {
        thread.environment == *environment
            && !matches!(store.status(thread), ThreadStatus::Preparing | ThreadStatus::Working)
    })
}

pub fn facts<'a>(app: &'a App, target: &ThreadRef) -> Option<Facts<'a>> {
    let store = app.get::<Store>();
    let shell = store.shell(&target.environment)?;
    let thread = store.thread(target)?;
    let now = Timestamp::now();
    let seen_since = |at: Timestamp| {
        [thread.last_visited_at, thread.latest_run_completed_at]
            .into_iter()
            .flatten()
            .any(|it| it >= at)
    };
    let woke = shell.woke_at(thread, now).is_some_and(|at| !thread.is_settled() && !seen_since(at));
    let status = shell.status(thread);
    Some(Facts {
        thread,
        project: shell.project(&thread.project_id),
        status,
        finished: just_finished(app, target, thread, status),
        unread: thread.is_unread(),
        woke,
        snoozed: shell.is_snoozed(thread, now),
        snooze_blocker: shell.snooze_blocker(thread, now),
        now,
    })
}

impl Facts<'_> {
    pub fn mark(&self, app: &App) -> Option<Mark> {
        let c = &app.colors;
        let status = |context: &str, label: &str| t_in(app, context, label, &[]);
        let named = |label: &str| status("thread status", label);
        let goal = self.thread.goal.as_ref().is_some_and(|goal| &*goal.status == "active");
        let plain = |sign, color, label| (sign, color, label, false);
        let words = |sign, color, label| (sign, color, label, true);
        let (sign, color, label, in_words) = match self.status {
            ThreadStatus::Preparing => {
                plain(Sign::Icon(Icon::CircleDashed), c.link, t(app, "Setting up", &[]))
            }
            ThreadStatus::Working if goal => {
                let label = status("thread status: working on a goal", "Goal");
                plain(Sign::Icon(Icon::Target), c.link, label)
            }
            ThreadStatus::Working => plain(Sign::Half, c.link, named("Working")),
            ThreadStatus::Waiting => {
                plain(Sign::Icon(Icon::CircleDotDashed), c.text_muted, named("Waiting"))
            }
            ThreadStatus::Approval => {
                let label = status("thread status: needs approval", "Approval");
                words(Sign::Dot, c.attention, label)
            }
            ThreadStatus::Input => {
                let label = status("thread status: needs user input", "Input");
                words(Sign::Dot, c.attention, label)
            }
            ThreadStatus::Action => {
                let context = "thread status: the agent waits until the user does something outside the thread";
                words(Sign::Dot, c.attention, status(context, "Needs you"))
            }
            ThreadStatus::Request => {
                let label = status("thread status: guest request", "Request");
                words(Sign::Dot, c.attention, label)
            }
            ThreadStatus::Limited => {
                let label = status("thread status: usage limited", "Limited");
                words(Sign::Dot, c.attention, label)
            }
            ThreadStatus::Failed => words(Sign::Dot, c.error, named("Failed")),
            ThreadStatus::Offline => {
                words(Sign::Icon(Icon::Unplug), c.text_muted, t(app, "Offline", &[]))
            }
            ThreadStatus::Ready if self.finished => plain(Sign::Check, c.success, named("Done")),
            ThreadStatus::Ready if self.woke => {
                let label = status("thread status: woke from snooze", "Woke");
                plain(Sign::Icon(Icon::AlarmClock), c.link, label)
            }
            ThreadStatus::Ready if self.unread => plain(Sign::Dot, c.success, named("Done")),
            ThreadStatus::Ready => return None,
        };
        Some(Mark { sign, color, label, in_words })
    }

    /// Where the running duration in the corner counts from.
    pub fn since(&self) -> Option<Timestamp> {
        match self.status {
            ThreadStatus::Preparing | ThreadStatus::Working => self.thread.working_since(),
            ThreadStatus::Waiting => self.thread.latest_run_completed_at,
            _ => None,
        }
    }

    fn is_in_words(&self) -> bool {
        !matches!(self.status, ThreadStatus::Ready) && !self.status.is_busy()
    }

    /// Whether the row asks for nothing, so its title is as quiet as a read message.
    pub fn is_calm(&self) -> bool {
        match self.status {
            ThreadStatus::Preparing | ThreadStatus::Working | ThreadStatus::Waiting => true,
            ThreadStatus::Ready => !self.unread && !self.woke,
            _ => false,
        }
    }

    /// What the agent last said while it works or since the person last looked, or what it waits
    /// for. Plain words on one line.
    pub fn news(&self) -> Option<String> {
        let thread = self.thread;
        let said = match self.status {
            ThreadStatus::Waiting => {
                let tasks = &thread.pending_background_tasks;
                let awaited = tasks.iter().find(|task| task.awaited == Some(true));
                awaited?.description.as_deref()?
            }
            ThreadStatus::Working | ThreadStatus::Ready if self.unread || thread.is_working() => {
                let since = thread.working_since();
                let message = thread.latest_visible_message.as_ref().filter(|message| {
                    &*message.role == "assistant"
                        && since.is_none_or(|since| message.updated_at >= since)
                });
                &message?.text
            }
            _ => return None,
        };
        let line = said.lines().map(|line| line.trim_start_matches(['#', '>', '-', '*', ' ']));
        let line = line.map(str::trim).find(|line| !line.is_empty())?;
        let plain = line.chars().filter(|letter| !matches!(letter, '`' | '*'));
        Some(plain.take(NEWS).collect())
    }

    /// When the thread last did something, or settled.
    fn time(&self) -> Timestamp {
        let settled = self.thread.settled_at.filter(|_| self.thread.is_settled());
        settled.unwrap_or_else(|| self.thread.active_at())
    }

    pub fn ago(&self, app: &App) -> String {
        tr(app).ago_short(self.time().0, self.now.0)
    }

    pub fn duration(&self, app: &App, since: Timestamp) -> String {
        tr(app).working(self.now.0 - since.0)
    }

    pub fn wakes_in(&self, app: &App) -> Option<String> {
        let until = self.thread.snoozed_until.filter(|_| self.snoozed)?;
        Some(wake_label(&tr(app), until, self.now))
    }

    /// Changes exactly when the time on the row reads differently, with how long until it does.
    pub fn tick(&self) -> (i64, Option<i64>) {
        if let Some(until) = self.thread.snoozed_until.filter(|_| self.snoozed) {
            let left = wake_minutes(until, self.now);
            let shown = match left {
                ..60 => left,
                60..1440 => left.div_ceil(60) + 100,
                _ => left.div_ceil(1440) + 1000,
            };
            return (shown as i64, Some(MINUTE - self.now.0.rem_euclid(MINUTE)));
        }
        if let Some(since) = self.since() {
            let past = (self.now.0 - since.0).max(0);
            let unit = if past < MINUTE { SECOND } else { MINUTE };
            return (past / unit + if unit == MINUTE { 100 } else { 0 }, Some(unit - past % unit));
        }
        if self.is_in_words() && !self.thread.is_settled() {
            return (0, None);
        }
        let at = self.time().0;
        let wait = next_ago_change(at, self.now.0);
        ((self.now.0 - at + wait) / MINUTE, Some(wait))
    }
}

/// How urgent a member is for the heading of a folded group, lowest first.
pub fn urgency(facts: &Facts) -> Option<u8> {
    Some(match facts.status {
        ThreadStatus::Input | ThreadStatus::Action => 0,
        ThreadStatus::Approval => 1,
        ThreadStatus::Request | ThreadStatus::Limited => 2,
        ThreadStatus::Failed => 3,
        ThreadStatus::Preparing | ThreadStatus::Working => 4,
        ThreadStatus::Waiting => 5,
        ThreadStatus::Ready if facts.unread => 6,
        ThreadStatus::Ready | ThreadStatus::Offline => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_run_seen_at_work_ends_in_a_check_and_only_once() {
        let thread = ThreadRef { environment: "here".into(), thread: "a".into() };
        let start = Timestamp(1_000_000);
        let mut finishing = Finishing::default();
        let mut see = |ms: i64, work| finishing.observe(&thread, start.plus(ms), work).is_some();
        // Done before it was ever on screen.
        assert!(!see(0, Work::Done(start)));
        assert!(!see(10, Work::Active));
        assert!(see(20, Work::Done(start.plus(20))));
        assert!(see(20 + CHECKED - 1, Work::Done(start.plus(20))));
        assert!(!see(20 + CHECKED, Work::Done(start.plus(20))));
        assert!(!see(20 + CHECKED + 1, Work::Done(start.plus(20))));
        // The next run starts within the moment, then fails.
        assert!(!see(9_000, Work::Active));
        assert!(see(9_010, Work::Done(start.plus(9_010))));
        assert!(!see(9_020, Work::Active));
        assert!(!see(9_030, Work::Other));
        assert!(!see(9_040, Work::Done(start.plus(9_010))));
        // It ended while this row was out of sight.
        assert!(!see(10_000, Work::Active));
        assert!(!see(10_000 + 2 * MINUTE, Work::Done(start.plus(10_500))));
    }
}

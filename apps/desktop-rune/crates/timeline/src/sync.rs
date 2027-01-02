//! A quick load stays silent. Once visible, the line stays long enough to read.

use rune::{Cx, El, row, text};
use t3_core::{App, ChatPane, ThreadRef};
use t3_prefs::t;
use t3_store::{DetailState, Store};
use t3_ui::{Icon, font, icon};

use crate::state::Timeline;

pub const HEIGHT: f32 = 24.0;
const DELAY_MS: i64 = 400;
const MIN_VISIBLE_MS: i64 = 400;
const LOADING: &str = "Loading messages...";
const SYNCING: &str = "Syncing messages...";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Idle,
    Pending(i64),
    Failed,
    Shown {
        label: &'static str,
        until: i64,
    },
}

impl Status {
    fn follow(self, state: Option<&DetailState>, cached: bool, now: i64) -> Self {
        match state {
            Some(DetailState::Loading) => {
                self.step(Some(if cached { SYNCING } else { LOADING }), now)
            }
            Some(DetailState::Live) => self.step(None, now),
            // Without a saved conversation the existing full-page error offers Retry.
            Some(DetailState::Failed(_)) if cached => Self::Failed,
            _ => Self::Idle,
        }
    }

    fn step(self, label: Option<&'static str>, now: i64) -> Self {
        match (self, label) {
            (Self::Idle | Self::Failed, Some(_)) => Self::Pending(now + DELAY_MS),
            (Self::Pending(at), Some(_)) if now < at => self,
            (Self::Shown { label, .. }, Some(next)) if label == next => self,
            (_, Some(label)) => Self::Shown { label, until: now + MIN_VISIBLE_MS },
            (Self::Shown { until, .. }, None) if now < until => self,
            (_, None) => Self::Idle,
        }
    }
}

pub fn line(app: &App, cx: &Cx<App>, thread: &ThreadRef) -> Option<El> {
    let status = &ChatPane::of(app, thread).get::<Timeline>(app).sync;
    let store = app.get::<Store>();
    let now = cx.unix_ms();
    // A saved preview supplies rows but only the live subscription knows when they are current.
    let detail = store.detail(thread).filter(|_| store.thread(thread).is_some());
    let cached = store.timeline(thread).is_some_and(|detail| detail.is_loaded());
    let next = status.get().follow(detail.map(|detail| &detail.state), cached, now);
    status.set(next);
    let (role, mark, label) = match next {
        Status::Idle => return None,
        Status::Pending(at) => {
            cx.wake_at_unix(at);
            return None;
        }
        Status::Failed => ("alert", Icon::CircleAlert, "Could not sync messages"),
        Status::Shown { label, until } => {
            if now < until {
                cx.wake_at_unix(until);
            }
            ("status", Icon::RefreshCw, label)
        }
    };
    let color = app.colors.text_muted;
    Some(
        row()
            .role(role)
            .items_center()
            .h(HEIGHT)
            .gap(6.0)
            .child(icon(mark, 14.0).color(color))
            .child(text(t(app, label, &[])).font(font::SMALL).color(color).truncate().shrink()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_sync_marks_saved_messages_until_reconnect_or_retry() {
        let failed = DetailState::Failed("busy".into());
        let shown = Status::Shown { label: SYNCING, until: 800 };
        assert_eq!(shown.follow(Some(&failed), false, 450), Status::Idle);
        assert_eq!(shown.follow(Some(&failed), true, 450), Status::Failed);
        assert_eq!(Status::Failed.follow(Some(&DetailState::Live), true, 500), Status::Idle);
        let retry = Status::Failed.follow(Some(&DetailState::Loading), true, 500);
        assert_eq!(retry, Status::Pending(900));
        assert_eq!(retry.follow(Some(&DetailState::Live), true, 510), Status::Idle);
        assert_eq!(shown.follow(Some(&DetailState::Stale), true, 510), Status::Idle);
        assert_eq!(shown.follow(None, false, 510), Status::Idle);
    }

    #[test]
    fn a_quick_load_never_shows_and_a_slow_one_does_not_flash() {
        let waiting = Status::Idle.step(Some(LOADING), 0);
        assert_eq!(waiting.step(Some(LOADING), 399), Status::Pending(400));
        assert_eq!(waiting.step(None, 399), Status::Idle);
        let shown = waiting.step(Some(LOADING), 400);
        assert_eq!(shown, Status::Shown { label: LOADING, until: 800 });
        assert_eq!(shown.step(None, 401), shown);
        assert_eq!(shown.step(None, 800), Status::Idle);
    }

    #[test]
    fn cached_messages_change_the_label_without_restarting_the_wait() {
        let waiting = Status::Idle.step(Some(LOADING), 0).step(Some(SYNCING), 300);
        let shown = waiting.step(Some(SYNCING), 400);
        assert_eq!(shown, Status::Shown { label: SYNCING, until: 800 });
        assert_eq!(shown.step(Some(SYNCING), 950).step(None, 951), Status::Idle);
    }
}

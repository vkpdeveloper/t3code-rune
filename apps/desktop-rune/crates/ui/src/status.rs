use rune::{Align, Beat, Color, Easing, El, Icon as Glyph, Sequence, Tx, col, el, row, text};
use rune_kit::{Progress, ProgressCircle};
use t3_core::App;

use crate::badge::Tone;
use crate::button::{Button, ButtonSize};
use crate::font;
use crate::icons::{Icon, icon};
use crate::motion;

/// What a list or page says when it has nothing to show.
///
/// ```ignore
/// Empty::new("No threads yet").icon(Icon::MessageSquare).action(new_thread_button).build(app)
/// ```
#[must_use]
pub struct Empty {
    title: String,
    description: Option<String>,
    icon: Option<Icon>,
    tone: Tone,
    compact: bool,
    actions: Vec<Button>,
}

impl Empty {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            description: None,
            icon: None,
            tone: Tone::Neutral,
            compact: false,
            actions: Vec::new(),
        }
    }

    pub fn description(mut self, text: impl Into<String>) -> Self {
        self.description = Some(text.into());
        self
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    /// For side panels and cards.
    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    pub fn action(mut self, button: Button) -> Self {
        self.actions.push(button);
        self
    }

    /// Centres itself in the room its parent gives it.
    pub fn build(self, app: &App) -> El {
        let c = &app.colors;
        let mark = self.icon.map(|mark| {
            let ink = if self.tone == Tone::Neutral { c.text_faint } else { self.tone.color(app) };
            icon(mark, if self.compact { 22.0 } else { 28.0 }).color(ink)
        });
        let title = if self.compact { font::HEADING } else { font::TITLE };
        let words = col()
            .gap(6.0)
            .center_y()
            .child(text(self.title).font(title).color(c.text_strong).wrap().align(Align::Center))
            .children(self.description.map(|line| {
                text(line).font(font::BODY).color(c.text_muted).wrap().align(Align::Center)
            }));
        let actions = (!self.actions.is_empty()).then(|| {
            row().gap(8.0).children(self.actions.into_iter().map(|button| button.build(app)))
        });
        let content = col()
            .max_w(384.0)
            .shrink()
            .gap(if self.compact { 12.0 } else { 16.0 })
            .center_y()
            .children(mark)
            .child(words)
            .children(actions);
        col().w_full().grow(1.0).center().padding(24.0).child(content)
    }
}

/// What failed, why, and a button to try again.
pub fn error_state(
    app: &App,
    title: impl Into<String>,
    reason: impl Into<String>,
    retry: impl Fn(&mut App, &mut Tx) + 'static,
) -> El {
    let retry = Button::new("Try again").key("retry").lead(Icon::RefreshCw).on_press(retry);
    Empty::new(title)
        .description(reason)
        .icon(Icon::TriangleAlert)
        .tone(Tone::Error)
        .compact()
        .action(retry)
        .build(app)
}

/// A one-line message in a tinted box, with an optional button at its end.
pub fn notice(app: &App, tone: Tone, message: impl Into<String>, action: Option<Button>) -> El {
    let c = &app.colors;
    let ink = tone.color(app);
    let mark = match tone {
        Tone::Success => Icon::CircleCheck,
        Tone::Warning => Icon::TriangleAlert,
        Tone::Error => Icon::CircleAlert,
        _ => Icon::Info,
    };
    row()
        .w_full()
        .gap(10.0)
        .px(12.0)
        .py(8.0)
        .items_center()
        .radius(8.0)
        .fill(ink.alpha(0.1))
        .child(icon(mark, 16.0).color(ink))
        .child(text(message.into()).font(font::ROW).color(c.text).wrap().shrink().grow(1.0))
        .children(action.map(|button| button.size(ButtonSize::Xs).build(app)))
}

/// A quarter turn at the start of every second. It follows the clock and not its own start, so
/// every one on screen turns together, and one that replaces another goes on where that one was.
/// The renderer turns it without drawing the view again, and rests between the turns.
const WORKING: Glyph = Glyph::svg(
    "t3-working",
    r#"<svg viewBox="0 0 16 16"><circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" stroke-width="1.6"/><path d="M8 4.6a3.4 3.4 0 0 1 0 6.8z" fill="currentColor"><animateTransform attributeName="transform" type="rotate" values="0 8 8;90 8 8;90 8 8;180 8 8;180 8 8;270 8 8;270 8 8;360 8 8;360 8 8" keyTimes="0;0.075;0.25;0.325;0.5;0.575;0.75;0.825;1" calcMode="spline" keySplines="0.2 0 0 1;0 0 1 1;0.2 0 0 1;0 0 1 1;0.2 0 0 1;0 0 1 1;0.2 0 0 1;0 0 1 1" dur="4s" repeatCount="indefinite"/></path></svg>"#,
);

const DONE: Glyph = Glyph::svg(
    "t3-check-disc",
    r#"<svg viewBox="0 0 16 16"><path fill="currentColor" fill-rule="evenodd" d="M8 1a7 7 0 1 0 0 14A7 7 0 1 0 8 1zM4.33 8.97 7.14 11.78 11.71 6.63 10.29 5.37 7.06 9.02 5.67 7.63z"/></svg>"#,
);

/// The mark of an agent at work, which [`done_mark`] takes the place of. Under Reduce Motion it
/// holds still. What stands beside it says what goes on.
pub fn working_mark(size: f32, color: Color) -> El {
    rune::icon(&WORKING, size).color(color)
}

pub fn done_mark(size: f32, color: Color) -> El {
    rune::icon(&DONE, size).color(color)
}

/// The dot of work that stands still until the person answers, 16 wide and high. A ring leaves it
/// once if it `begins` to wait now.
pub fn waiting_mark(app: &App, begins: bool) -> El {
    const RING: &[Beat] = &[
        Beat::new(0.0).opacity(0.7),
        Beat::new(0.6).opacity(0.0).scale(2.5).easing(Easing::EASE_OUT),
    ];
    let ink = app.colors.attention;
    let dot = || el().size(8.0, 8.0).radius(4.0);
    let ring = || dot().absolute(4.0, 4.0).border(1.5, ink).sequence(Sequence::new(RING));
    let dot = dot().absolute(4.0, 4.0).fill(ink).transition(motion::pop());
    el().size(16.0, 16.0).children(begins.then(ring)).child(dot)
}

/// The mark of something loading. It holds still.
pub fn busy_mark(app: &App, size: f32) -> El {
    icon(Icon::LoaderCircle, size).color(app.colors.text_muted).role("progressbar").label("Loading")
}

/// [`busy_mark`] with what is being waited for.
pub fn busy(app: &App, label: impl Into<String>) -> El {
    row()
        .gap(8.0)
        .items_center()
        .role("status")
        .child(busy_mark(app, 14.0))
        .child(text(label.into()).font(font::BODY).color(app.colors.text_muted).truncate().shrink())
}

/// A bar as wide as its parent, filled to `value` from 0 to 1.
pub fn progress(app: &App, label: impl Into<String>, value: f32) -> El {
    Progress::new(Some(value.clamp(0.0, 1.0))).label(label).build(&app.kit).w_full()
}

/// A ring filled to `value` from 0 to 1, for a context meter or an upload.
pub fn progress_ring(app: &App, label: impl Into<String>, value: f32, size: f32) -> El {
    ProgressCircle::new(value.clamp(0.0, 1.0))
        .label(label)
        .size(size)
        .thickness(2.0)
        .build(&app.kit)
}

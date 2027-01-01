//! Marking parts of the page, picking its elements and drawing on it, then handing all of it to the
//! chat with a comment. Follows `apps/desktop/src/preview/PickPreload.ts`.

use std::sync::Arc;

use rune::{Cursor, Drag, El, Key, KeyEvent, Phase, PointerEvent, Shape, TextEdit, Tx};
use rune::{col, el, row};
use t3_core::{App, ThreadRef, intent};
use t3_prefs::t;
use t3_store::Id;
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, text_area};

use crate::note::{self, EDGE, Element, LINE, Marks, Point, Rect};
use crate::state::{Browser, browser, browser_mut, failed};
use crate::stream::Size;
use crate::surface::Placed;
use crate::web_tabs::{self, PictureFor};
use crate::{adjust, capture};

pub const COMMENT: &str = "browser-annotation-comment";
pub const COVER: &str = "browser-annotation";
/// A press that hardly moves marks nothing.
const LEAST: f32 = 6.0;
const CARD: [f32; 2] = [320.0, 96.0];

/// What a note needs from features this crate cannot name. See [`connect_notes`].
#[derive(Clone, Copy)]
pub struct NoteTools {
    /// The microphone for the comment, where there is voice input.
    pub microphone: fn(&App, &ThreadRef, &Id) -> Option<El>,
    /// How the recording goes, or why it failed.
    pub recording: fn(&App, &Id) -> Option<El>,
    /// Ends the recording and calls back once its words are in the comment, at once without one.
    pub after_words: fn(&mut App, &mut Tx, &Id, Then),
    /// Discards the recording. False when there is none.
    pub hush: fn(&mut App, &Id) -> bool,
    /// Sends the note as a message of its own.
    pub send: fn(&mut App, &mut Tx, &ThreadRef, Written),
}

/// What to do once the words are there.
pub type Then = Box<dyn Fn(&mut App, &mut Tx)>;

/// A finished note.
pub struct Written {
    pub label: String,
    pub body: String,
    pub picture: std::path::PathBuf,
}

/// Gives notes their microphone and the way to the agent. Without it they are only attached.
pub fn connect_notes(app: &mut App, tools: NoteTools) {
    app.insert(tools);
}

fn tools(app: &App) -> Option<NoteTools> {
    app.try_get::<NoteTools>().copied()
}

/// The comment of a note that is still open.
pub fn comment<'a>(app: &'a App, note: &Id) -> Option<&'a TextEdit> {
    let open = browser(app).annotation.as_ref()?;
    (open.id == *note).then_some(&open.comment)
}

pub fn comment_mut<'a>(app: &'a mut App, note: &Id) -> Option<&'a mut TextEdit> {
    let open = browser_mut(app).annotation.as_mut()?;
    (open.id == *note).then_some(&mut open.comment)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tool {
    /// These two only where the app can ask the page what is at a point.
    Adjust,
    Select,
    #[default]
    Region,
    Draw,
    Erase,
}

const TOOLS: [(Tool, &str, &str, &str); 5] = [
    (Tool::Adjust, "a", "Adjust", "Change an element by hand (A)"),
    (Tool::Select, "v", "Select", "Select elements (V)"),
    (Tool::Region, "r", "Region", "Draw a region (R)"),
    (Tool::Draw, "d", "Draw", "Draw freehand (D)"),
    (Tool::Erase, "e", "Erase", "Remove an annotation target (E)"),
];

enum Live {
    Region(Point, Point),
    Stroke(Vec<Point>),
}

/// Asks the page what is under the pointer, one question at a time.
#[derive(Default)]
struct Aim {
    asked: Option<(Id, Press)>,
    /// Where the pointer went since.
    next: Option<(Point, Press)>,
    /// The element under the pointer.
    over: Option<Rect>,
}

#[derive(Clone, Copy, PartialEq)]
enum Press {
    No,
    Yes { adds: bool },
}

/// In page points, so it stays on the same part of the page when the panel changes size.
#[derive(Default)]
pub struct Annotation {
    id: Id,
    tool: Tool,
    marks: Marks,
    live: Option<Live>,
    aim: Aim,
    /// The page as it looked when the last mark was made.
    frame: Option<Arc<[u8]>>,
    pub request: Option<Id>,
    comment: TextEdit,
}

#[derive(Clone, Copy, PartialEq)]
enum To {
    Chat,
    Agent,
}

pub fn toggle(app: &mut App, tx: &mut Tx) {
    if browser(app).annotation.is_some() {
        return close(app);
    }
    let tool = if picks(app) { Tool::Adjust } else { Tool::default() };
    let id = t3_store::new_id();
    browser_mut(app).annotation = Some(Annotation { id, tool, ..Annotation::default() });
    tx.focus_when_shown(COVER, false);
}

fn close(app: &mut App) {
    adjust::let_go(app);
    browser_mut(app).annotation = None;
    settle(app);
}

/// A note can go away with its tab. Nobody should be listening for it then.
pub fn settle(app: &mut App) {
    let Browser { annotation, noted, .. } = browser_mut(app);
    let now = annotation.as_ref().map(|note| note.id.clone());
    if *noted == now {
        return;
    }
    if let Some((before, tools)) = std::mem::replace(noted, now).zip(tools(app)) {
        (tools.hush)(app, &before);
    }
}

/// A page the server draws can only be asked whether text goes where the pointer is.
fn picks(app: &App) -> bool {
    web_tabs::shown(app).is_some()
}

fn needs_picks(tool: Tool) -> bool {
    matches!(tool, Tool::Adjust | Tool::Select)
}

fn use_tool(app: &mut App, tool: Tool) {
    adjust::let_go(app);
    if let Some(note) = &mut browser_mut(app).annotation {
        (note.tool, note.aim) = (tool, Aim::default());
    }
}

fn mark(app: &mut App, tx: &mut Tx, placed: Placed, page: Size, drag: &Drag) {
    let [x, y] = placed.to_page(page, drag.x, drag.y);
    let point = [x.clamp(0.0, page.width), y.clamp(0.0, page.height)];
    let adds = tx.mods().shift;
    let Some(note) = &mut browser_mut(app).annotation else { return };
    match (drag.phase, note.tool) {
        // That tool has a cover of its own.
        (Phase::Down, Tool::Adjust) => {}
        (Phase::Down, Tool::Select) => aim(app, point, Press::Yes { adds }),
        (Phase::Down, Tool::Erase) => note.marks.erase(point),
        (Phase::Down, Tool::Region) => note.live = Some(Live::Region(point, point)),
        (Phase::Down, Tool::Draw) => note.live = Some(Live::Stroke(vec![point])),
        (Phase::Move, _) => match &mut note.live {
            Some(Live::Region(_, to)) => *to = point,
            Some(Live::Stroke(points)) => points.push(point),
            None => {}
        },
        (Phase::Up, _) => {
            let made = match note.live.take() {
                _ if drag.cancelled() => false,
                Some(Live::Region(from, _)) => {
                    let region = spanning(from, point);
                    let made = region[2] >= LEAST && region[3] >= LEAST;
                    note.marks.regions.extend(made.then_some(region));
                    made
                }
                Some(Live::Stroke(points)) => {
                    let made = points.len() > 1;
                    note.marks.strokes.extend(made.then_some(points));
                    made
                }
                None => false,
            };
            if made {
                look(app, tx);
            }
        }
    }
}

fn spanning([ax, ay]: Point, [bx, by]: Point) -> Rect {
    [ax.min(bx), ay.min(by), (ax - bx).abs(), (ay - by).abs()]
}

/// Keeps the page as it looks now, for the note's picture.
fn look(app: &mut App, tx: &mut Tx) {
    if web_tabs::is_drawn(app) {
        return web_tabs::take_picture(app, PictureFor::Annotation);
    }
    let live = browser(app).live.as_ref();
    let frame = live.and_then(|live| live.painter.as_ref()?.sink.latest());
    pictured(app, tx, frame);
}

/// The page as it looks with its marks, which the comment waits for.
pub fn pictured(app: &mut App, tx: &mut Tx, frame: Option<Arc<[u8]>>) {
    let Some(note) = &mut browser_mut(app).annotation else { return };
    // Only the first time, so the keys that change tools keep working between marks.
    if note.frame.is_none() {
        tx.focus_when_shown(COMMENT, false);
    }
    note.frame = frame.or(note.frame.take());
}

fn aim(app: &mut App, at: Point, press: Press) {
    let Some(note) = &mut browser_mut(app).annotation else { return };
    // A press waits its turn, and a move does not push it out.
    if press == Press::No && note.aim.next.is_some_and(|(_, press)| press != Press::No) {
        return;
    }
    note.aim.next = Some((at, press));
    ask(app);
}

fn ask(app: &mut App) {
    let Some(note) = &mut browser_mut(app).annotation else { return };
    if note.aim.asked.is_some() {
        return;
    }
    let Some((at, press)) = note.aim.next.take() else { return };
    let request = t3_store::new_id();
    note.aim.asked = Some((request.clone(), press));
    if let Some(page) = web_tabs::shown(app) {
        page.pick(request, at);
    }
}

/// The page said what is at the point it was asked about.
pub fn picked(app: &mut App, tx: &mut Tx, request: &Id, found: Option<&serde_json::Value>) {
    let Some(note) = &mut browser_mut(app).annotation else { return };
    let Some((_, press)) = note.aim.asked.take_if(|(asked, _)| asked == request) else { return };
    let element = found.and_then(Element::read);
    note.aim.over = element.as_ref().map(|element| element.rect);
    if let (Press::Yes { adds }, Some(element)) = (press, element) {
        note.marks.pick(element, adds);
        look(app, tx);
    }
    ask(app);
}

pub fn mark_for_scene(app: &mut App, tx: &mut Tx, regions: Vec<Rect>, strokes: Vec<Vec<Point>>) {
    let marks = Marks { regions, strokes, ..Marks::default() };
    browser_mut(app).annotation =
        Some(Annotation { id: t3_store::new_id(), marks, ..Annotation::default() });
    look(app, tx);
}

pub fn picture_size(app: &App) -> Option<(u32, u32)> {
    let frame = browser(app).annotation.as_ref()?.frame.clone()?;
    crate::frames::decode(frame).ok().map(|(width, height, _)| (width, height))
}

fn submit(app: &mut App, tx: &mut Tx, to: To) {
    let ready = |note: &&Annotation| note.frame.is_some() && !note.marks.is_empty();
    let Some(note) = browser(app).annotation.as_ref().filter(ready) else { return };
    let id = note.id.clone();
    let Some(tools) = tools(app) else { return finish(app, tx, &id, To::Chat) };
    let of = id.clone();
    (tools.after_words)(app, tx, &id, Box::new(move |app, tx| finish(app, tx, &of, to)));
}

fn finish(app: &mut App, tx: &mut Tx, id: &Id, to: To) {
    let page = web_tabs::page_size(app)
        .or_else(|| browser(app).live.as_ref().and_then(|live| live.viewport));
    let (Some(thread), Some(page)) = (browser(app).shown.clone(), page) else {
        return;
    };
    let (address, title) = browser(app).tab().map_or((String::new(), None), |tab| {
        let url = crate::address::without_credentials(tab.url().unwrap_or_default());
        (url, tab.title().map(str::to_owned))
    });
    let Some(note) = browser_mut(app).annotation.take_if(|note| note.id == *id) else { return };
    settle(app);
    tx.animated();
    let Some(frame) = note.frame else { return };
    let comment = note.comment.text.trim();
    let name = format!("annotation-{}", t3_prefs::now_ms());
    let body = note::body(&name, &address, title.as_deref(), comment, &note.marks);
    let label = if comment.is_empty() {
        title.unwrap_or_else(|| crate::address::host(&address))
    } else {
        comment.lines().next().unwrap_or_default().chars().take(60).collect()
    };
    let ink = app.colors.accent.premul_srgb(1.0).map(|part| (part * 255.0).round() as u8);
    let marks = note.marks;
    let draw = move || note::picture(frame, page, &marks, [ink[0], ink[1], ink[2]]);
    capture::save_png(app, draw, move |app, tx, saved| {
        let picture = match saved {
            Ok(path) => path,
            Err(why) => return failed(app, tx, "Unable to capture screenshot", &why.to_string()),
        };
        match tools(app).filter(|_| to == To::Agent) {
            Some(tools) => (tools.send)(app, tx, &thread, Written { label, body, picture }),
            None => {
                let paths = vec![picture];
                app.emit(tx, intent::AttachFiles { thread: thread.clone(), paths });
                app.emit(tx, intent::AddContext { thread, label, body });
            }
        }
    });
}

pub fn on_key(app: &mut App, event: &KeyEvent, _: &mut Tx) -> bool {
    match &event.key {
        Key::Escape => close(app),
        Key::Text(typed) if !event.mods.cmd && !event.mods.ctrl && !event.mods.alt => {
            let tool = TOOLS.iter().find(|(_, key, ..)| typed.eq_ignore_ascii_case(key));
            let Some((tool, ..)) = tool.filter(|(tool, ..)| !needs_picks(*tool) || picks(app))
            else {
                return false;
            };
            use_tool(app, *tool);
        }
        _ => return false,
    }
    true
}

/// Covers the page while marking, so the page gets none of the presses.
pub fn overlay(app: &App, note: &Annotation, placed: Placed, page: Size) -> El {
    if note.tool == Tool::Adjust {
        return adjust::overlay(app, placed, page, toolbar(app, note));
    }
    let c = &app.colors;
    let cover = el()
        .key(COVER)
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .focusable(true)
        .on_key(on_key)
        .cursor(if note.tool == Tool::Erase { Cursor::Pointer } else { Cursor::Crosshair })
        // A page in a web view gets the presses wherever nothing is drawn over it.
        .fill(c.canvas.alpha(0.01))
        .on_drag(move |app: &mut App, drag: &mut Drag, tx: &mut Tx| {
            mark(app, tx, placed, page, drag);
        });
    let cover = if note.tool == Tool::Select {
        cover.on_pointer_move_local(move |app: &mut App, at: PointerEvent, tx: &mut Tx| {
            tx.live_only();
            aim(app, placed.to_page(page, at.x, at.y), Press::No);
        })
    } else {
        cover
    };
    let on_screen = |[x, y, width, height]: Rect| {
        let ([x, y], scale) = (placed.to_room(page, x, y), placed.scale(page));
        [x, y, width * scale[0], height * scale[1]]
    };
    let region = match &note.live {
        Some(Live::Region(from, to)) => Some(spanning(*from, *to)),
        _ => None,
    };
    let elements = note.marks.elements.iter().map(|element| element.rect);
    let regions = note.marks.regions.iter().copied().chain(region);
    let boxes = elements.chain(regions).chain(note.aim.over).enumerate().map(|(index, rect)| {
        let [x, y, width, height] = on_screen(rect);
        el().key(format!("mark-{index}"))
            .absolute(x, y)
            .size(width, height)
            .radius(3.0)
            .border(EDGE, c.accent)
            .fill(c.accent.alpha(0.1))
    });
    let drawing = match &note.live {
        Some(Live::Stroke(points)) => Some(points),
        _ => None,
    };
    let width = LINE * placed.scale(page)[0];
    let lines = note.marks.strokes.iter().chain(drawing).fold(Shape::new(), |shape, points| {
        let points: Vec<_> = points.iter().map(|[x, y]| placed.to_room(page, *x, *y)).collect();
        shape.stroke(points, width, c.accent)
    });
    let lines = el().key("lines").absolute(0.0, 0.0).w_full().h_full().shape(lines);
    let cover = cover.children(boxes).child(lines).child(toolbar(app, note));
    match note.marks.bounds().filter(|_| note.frame.is_some()) {
        Some(bounds) => cover.child(card(app, note, on_screen(bounds))),
        None => cover,
    }
}

fn toolbar(app: &App, note: &Annotation) -> El {
    let offered = TOOLS.into_iter().filter(|(tool, ..)| !needs_picks(*tool) || picks(app));
    let tools = offered.map(|(tool, key, label, tip)| {
        Button::new(t(app, label, &[]))
            .key(format!("tool-{key}"))
            .kind(ButtonKind::Ghost)
            .size(ButtonSize::Compact)
            .tooltip(t(app, tip, &[]))
            .pressed(note.tool == tool)
            .on_press(move |app, _| use_tool(app, tool))
            .build(app)
    });
    // Takes the presses between its buttons, so none marks the page behind it.
    let bar = row().key("tools").padding(3.0).gap(2.0).on_press(|_: &mut App, _: &mut Tx| {});
    let bar = t3_ui::surface(app, bar, 8.0).children(tools);
    row().pin(Some(8.0), Some(8.0), Some(8.0), None).justify_center().child(bar)
}

/// `marked` is what the note is about, on screen.
fn card(app: &App, note: &Annotation, [x, y, _, height]: Rect) -> El {
    let c = &app.colors;
    let hint = t(app, "Describe the change…", &[]);
    let field = text_area(&note.comment, hint.clone(), 1, 4)
        .placeholder(hint)
        .on_edit_opt(|app: &mut App| {
            browser_mut(app).annotation.as_mut().map(|note| &mut note.comment)
        })
        .on_key_preview(|app: &mut App, event, tx| match event.key {
            Key::Enter if !event.mods.shift => {
                let sends = event.mods.cmd || event.mods.ctrl;
                submit(app, tx, if sends { To::Agent } else { To::Chat });
                true
            }
            Key::Escape => {
                let id = browser(app).annotation.as_ref().map(|note| note.id.clone());
                if !id.zip(tools(app)).is_some_and(|(id, tools)| (tools.hush)(app, &id)) {
                    close(app);
                }
                true
            }
            _ => false,
        })
        .build(&app.kit);
    let button = |label: &str, key: &str, kind: ButtonKind| {
        Button::new(t(app, label, &[])).key(key).kind(kind).size(ButtonSize::Xs)
    };
    let cancel = button("Cancel", "cancel", ButtonKind::Ghost).on_press(toggle).build(app);
    let tools = tools(app);
    let kind = if tools.is_some() { ButtonKind::Outline } else { ButtonKind::Primary };
    let attach = button("Attach to chat", "attach", kind)
        .lead(Icon::MessageSquarePlus)
        .on_press(|app, tx| submit(app, tx, To::Chat))
        .build(app);
    let send = tools.map(|_| {
        button("Send", "send", ButtonKind::Primary)
            .on_press(|app, tx| submit(app, tx, To::Agent))
            .build(app)
    });
    let thread = browser(app).shown.as_ref();
    let microphone =
        tools.zip(thread).and_then(|(it, thread)| (it.microphone)(app, thread, &note.id));
    let recording = tools.and_then(|it| (it.recording)(app, &note.id));
    let words = el().key(COMMENT).grow(1.0).shrink().min_w(0.0).child(field);

    let room = browser(app).room;
    let width = CARD[0].min(room[0] - 16.0);
    let below = y + height + 8.0;
    let top = if below + CARD[1] > room[1] { y - CARD[1] - 8.0 } else { below };
    let top = top.min(room[1] - CARD[1] - 8.0).max(8.0);
    col()
        .key("card")
        .absolute(x.min(room[0] - width - 8.0).max(8.0), top)
        .w(width)
        .padding(8.0)
        .gap(8.0)
        .radius(10.0)
        .fill(c.overlay)
        .border(1.0, c.overlay_border)
        .on_press(|_: &mut App, _: &mut Tx| {})
        .child(row().w_full().gap(4.0).items_start().child(words).children(microphone))
        .children(recording)
        .child(row().gap(6.0).justify_end().child(cancel).child(attach).children(send))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_press_is_answered_even_while_the_pointer_moves_on() {
        let mut app = App::default();
        let mut tx = Tx::default();
        app.insert(Browser::default());
        let note = Annotation { id: "note".into(), tool: Tool::Select, ..Annotation::default() };
        browser_mut(&mut app).annotation = Some(note);
        let asked = |app: &App| {
            let note = browser(app).annotation.as_ref().unwrap();
            note.aim.asked.as_ref().map(|(id, _)| id.clone())
        };
        let found = json!({
            "label": "a", "tag": "a", "selector": "a", "html": "<a>", "styles": "",
            "rect": [1.0, 2.0, 3.0, 4.0],
        });
        aim(&mut app, [1.0, 1.0], Press::No);
        let first = asked(&app).unwrap();
        aim(&mut app, [2.0, 2.0], Press::Yes { adds: false });
        aim(&mut app, [3.0, 3.0], Press::No);
        assert_eq!(asked(&app), Some(first.clone()), "one question at a time");
        picked(&mut app, &mut tx, &first, None);
        let press = asked(&app).unwrap();
        picked(&mut app, &mut tx, &first, Some(&found));
        picked(&mut app, &mut tx, &press, Some(&found));
        let note = browser(&app).annotation.as_ref().unwrap();
        assert_eq!((note.marks.elements.len(), note.aim.over), (1, Some([1.0, 2.0, 3.0, 4.0])));
    }
}

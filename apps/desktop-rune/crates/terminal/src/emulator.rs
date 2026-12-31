//! One terminal's screen and history. Output is parsed off the UI thread, which only reads the
//! cells it is about to draw.

use std::ops::Range;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;
use t3_ghostty::{
    Bitmap, Grain, Heard, Image, KeyPress, Match, Mode, MouseAction, MouseButton, MousePlace,
    Picture, Pointer, Scroll, Scrollbar, Terminal,
};

use crate::palette::Theme;
use crate::sequence::Cut;

const SCROLLBACK: usize = 10_000;
/// A program that holds back drawing for longer than this has likely forgotten to end it.
const HOLD: Duration = Duration::from_secs(1);
/// The server looks once a second for what runs in a shell, and takes a while on a busy machine.
const NOTICED: Duration = Duration::from_secs(3);
/// A shell's line editor turns this on (bracketed paste) as it starts to read a command.
const PROMPT: &[u8] = b"\x1b[?2004h";
/// Turns off what only a running program can want: the Kitty keyboard protocol, xterm's
/// `modifyOtherKeys`, and reports of the mouse and focus. Shows the cursor.
const TIDY: &[u8] = b"\x1b[=0u\x1b[>4m\x1b[?9;1000;1002;1003;1004l\x1b[?25h";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: usize,
    pub rows: usize,
}

impl Size {
    pub const DEFAULT: Self = Self { cols: 80, rows: 24 };

    fn smaller(self, other: Option<Self>) -> Self {
        let other = other.unwrap_or(self);
        Self { cols: self.cols.min(other.cols), rows: self.rows.min(other.rows) }
    }
}

/// A lock whose holders take turns. The thread that parses takes it again and again, and without
/// this the UI could wait for as long as output keeps coming.
pub struct FairMutex<T> {
    value: Mutex<T>,
    next: Mutex<()>,
}

impl<T> FairMutex<T> {
    pub fn new(value: T) -> Self {
        Self { value: Mutex::new(value), next: Mutex::new(()) }
    }

    pub fn lock(&self) -> MutexGuard<'_, T> {
        let _next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
        self.value.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What output asked for besides changing the screen.
#[derive(Debug, Default, PartialEq)]
pub struct Effects {
    /// The emulator's answers to the program's questions.
    pub reply: String,
    pub bell: bool,
    pub copy: Option<String>,
}

pub struct Engine {
    term: Terminal,
    theme: Theme,
    /// Device pixels per cell, for programs that ask.
    cell: (u16, u16),
    pub title: Option<String>,
    cut: Cut,
    /// What this window has room for, and the smallest grid of everyone watching.
    room: Size,
    shared: Option<Size>,
    /// Where to resume after a lost connection.
    generation: Option<String>,
    sequence: Option<u64>,
    /// Counts new screens, whose rows have nothing to do with those of the last one.
    pub life: u64,
    /// When the last prompt began, if it did with modes on that a program had set and not turned
    /// off. It may also be a program that is starting.
    untidy: Option<Instant>,
}

fn new_term(size: Size, cell: (u16, u16), theme: &Theme) -> Terminal {
    let mut term = Terminal::new(size.cols as u16, size.rows as u16, SCROLLBACK);
    term.resize(size.cols as u16, size.rows as u16, (cell.0.into(), cell.1.into()));
    term.set_colors(&theme.colors(), theme.dark);
    term
}

impl Engine {
    pub fn new(theme: Theme) -> Self {
        let cell = (8, 16);
        Self {
            term: new_term(Size::DEFAULT, cell, &theme),
            theme,
            cell,
            title: None,
            cut: Cut::Ground,
            room: Size::DEFAULT,
            shared: None,
            generation: None,
            sequence: None,
            life: 0,
            untidy: None,
        }
    }

    pub fn size(&self) -> Size {
        Size { cols: self.term.columns().into(), rows: self.term.rows().into() }
    }

    pub fn room(&self) -> Size {
        self.room
    }

    pub fn cell(&self) -> (u16, u16) {
        self.cell
    }

    /// What the program is to hear of it, if it asked to.
    pub fn fit(&mut self, room: Size, cell: (u16, u16)) -> String {
        self.cell = cell;
        self.room = Size { cols: room.cols.clamp(2, 1000), rows: room.rows.clamp(1, 500) };
        self.resize()
    }

    fn resize(&mut self) -> String {
        let Size { cols, rows } = self.room.smaller(self.shared);
        let cell = (self.cell.0.into(), self.cell.1.into());
        text(self.term.resize(cols as u16, rows as u16, cell).reply)
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// What the program is to hear of it, if it asked to.
    pub fn set_theme(&mut self, theme: Theme) -> Option<&'static str> {
        if theme == self.theme {
            return None;
        }
        let turned = theme.dark != self.theme.dark;
        self.theme = theme;
        self.term.set_colors(&self.theme.colors(), self.theme.dark);
        let tells = turned && self.term.mode(Mode::ReportColorScheme);
        tells.then_some(if self.theme.dark { "\x1b[?997;1n" } else { "\x1b[?997;2n" })
    }

    /// Follows the grid the server settled on, from a snapshot or an activity event.
    pub fn share(&mut self, event: &Value) {
        let side = |key: &str| event.get(key).and_then(Value::as_u64).map(|n| n as usize);
        if let (Some(cols @ 2..), Some(rows @ 1..)) = (side("cols"), side("rows")) {
            self.shared = Some(Size { cols, rows });
            self.resize();
        }
    }

    pub fn cursor(&self) -> Option<(&str, u64)> {
        Some((self.generation.as_deref()?, self.sequence?))
    }

    /// Returns the history still to be printed. A full snapshot starts over; an incremental one
    /// carries on.
    pub fn begin<'a>(&mut self, snapshot: &'a Value) -> &'a str {
        let text = |key: &str| snapshot.get(key).and_then(Value::as_str);
        let sequence = snapshot.get("sequence").and_then(Value::as_u64);
        let history = text("history").unwrap_or_default();
        let continues = snapshot.get("incremental").and_then(Value::as_bool) == Some(true)
            && text("sessionGeneration").is_some()
            && text("sessionGeneration") == self.generation.as_deref();
        self.share(snapshot);
        if continues {
            let known = sequence.is_some() && sequence <= self.sequence;
            self.sequence = sequence.max(self.sequence);
            return if known { "" } else { history };
        }
        self.reset();
        self.generation = text("sessionGeneration").map(str::to_owned);
        self.sequence = sequence;
        let state = snapshot.get("historySequenceState").and_then(Value::as_u64);
        self.cut = Cut::from_wire(state.unwrap_or(0));
        history
    }

    pub fn reset(&mut self) {
        self.term = new_term(self.room.smaller(self.shared), self.cell, &self.theme);
        self.life += 1;
        self.untidy = None;
        self.cut = Cut::Ground;
        self.generation = None;
        self.sequence = None;
    }

    /// Whether output with this number is new.
    pub fn accept(&mut self, sequence: Option<u64>) -> bool {
        let Some(sequence) = sequence else { return true };
        if self.sequence.is_some_and(|last| sequence <= last) {
            return false;
        }
        self.sequence = Some(sequence);
        true
    }

    /// Output that continues a history cut inside a control sequence.
    pub fn uncut<'a>(&mut self, data: &'a str) -> std::borrow::Cow<'a, str> {
        if self.cut == Cut::Ground { data.into() } else { self.cut.skip(data) }
    }

    pub fn advance(&mut self, bytes: &[u8]) -> Effects {
        let selected = self.selected_end();
        let mut effects = Effects::default();
        let mut rest = bytes;
        while let Some(at) = rest.windows(PROMPT.len()).position(|part| part == PROMPT) {
            let (before, prompt) = rest.split_at(at);
            self.read(before, &mut effects);
            self.untidy = self.in_use().then(Instant::now);
            // Programs turn it on once and off as they end, and so do shells around each command.
            // On already, it was left so by a program that did neither.
            if self.bracketed_paste() && !self.full_screen() {
                self.clean_up();
            }
            self.read(PROMPT, &mut effects);
            rest = &prompt[PROMPT.len()..];
        }
        self.read(rest, &mut effects);
        if selected.is_some() && selected != self.selected_end() {
            self.term.clear_selection();
        }
        effects
    }

    fn read(&mut self, bytes: &[u8], effects: &mut Effects) {
        let Heard { reply, bell, copy, title } = self.term.write(bytes);
        effects.reply += &text(reply);
        effects.bell |= bell;
        effects.copy = copy.or(effects.copy.take());
        if title {
            self.title = Some(self.term.title()).filter(|title| !title.trim().is_empty());
        }
    }

    /// Whether modes are on that only a running program uses.
    fn in_use(&self) -> bool {
        self.term.kitty_keyboard()
            || self.term.mouse()
            || self.term.mode(Mode::FocusEvents)
            || !self.term.mode(Mode::CursorVisible)
    }

    /// Whether a program would have been noticed by now, had it been the one to start that prompt.
    pub fn needs_tidying(&self) -> bool {
        self.untidy.is_some_and(|since| since.elapsed() > NOTICED)
    }

    /// Nothing but the shell runs. A program that ended without cleaning up has left it a terminal
    /// in which Control+L types `8;5u` and the mouse types coordinates.
    pub fn tidy(&mut self) {
        // Half a sequence may have arrived, whose rest would be printed after this. It can wait.
        if self.term.between_sequences() {
            self.clean_up();
        }
    }

    fn clean_up(&mut self) {
        if self.untidy.take().is_some() && self.in_use() {
            self.term.write(TIDY);
        }
    }

    /// When a program holds back drawing (a synchronized update) and never says it is done.
    pub fn held_until(&self) -> Option<Instant> {
        self.term.held().map(|since| since + HOLD)
    }

    pub fn release(&mut self) {
        self.term.release();
    }

    pub fn picture(&mut self) -> Picture<'_> {
        self.term.picture()
    }

    pub fn images(&self) -> Vec<Image> {
        self.term.images()
    }

    pub fn bitmap(&self, id: u32) -> Option<Bitmap> {
        self.term.bitmap(id)
    }

    /// Whether a full screen program is up.
    pub fn full_screen(&self) -> bool {
        self.term.alternate()
    }

    /// Whether the program takes the mouse.
    pub fn mouse(&self) -> bool {
        self.term.mouse()
    }

    /// Whether it hears of the pointer moving with nothing held.
    pub fn hover(&self) -> bool {
        self.term.mode(Mode::MouseAny)
    }

    /// Whether scrolling presses the arrow keys, as pagers expect.
    pub fn wheel_presses_keys(&self) -> bool {
        self.full_screen() && self.term.mode(Mode::AlternateScroll)
    }

    pub fn bracketed_paste(&self) -> bool {
        self.term.mode(Mode::BracketedPaste)
    }

    pub fn focus_events(&self) -> bool {
        self.term.mode(Mode::FocusEvents)
    }

    pub fn scrollbar(&self) -> Scrollbar {
        self.term.scrollbar()
    }

    pub fn scroll(&mut self, scroll: Scroll) {
        self.term.scroll(scroll);
    }

    pub fn scroll_page(&mut self, up: bool) {
        let rows = self.size().rows as isize;
        self.scroll(Scroll::By(if up { -rows } else { rows }));
    }

    /// The row of the buffer a visible one shows.
    pub fn row_at(&self, visible: usize) -> usize {
        self.scrollbar().offset + visible
    }

    pub fn press(&mut self, at: Pointer, grain: Grain) {
        self.term.press(at, grain);
    }

    pub fn drag(&mut self, to: Pointer, block: bool) -> bool {
        self.term.drag(to, block)
    }

    pub fn select_all(&mut self) {
        self.term.select_all();
    }

    pub fn clear_selection(&mut self) {
        self.term.clear_selection();
    }

    pub fn has_selection(&self) -> bool {
        self.term.has_selection()
    }

    pub fn selected_text(&self) -> Option<String> {
        self.term.selected_text().filter(|text| !text.is_empty())
    }

    /// The end of the selected text, enough to notice output overwriting it.
    fn selected_end(&self) -> Option<String> {
        self.term.selected_end(self.size().rows)
    }

    /// The selected rows, counted from the top of the history as people count them.
    pub fn selected_lines(&self) -> Option<(usize, usize)> {
        let Range { start, end } = self.term.selected_rows()?;
        Some((start + 1, end))
    }

    /// Looks for text in the screen and history, from the newest line up. Doing so again takes in
    /// new output, and no text ends it.
    pub fn find(&mut self, text: &str) {
        self.term.find(text);
        if !text.is_empty() && self.term.found().1.is_none() {
            self.term.find_next(true);
        }
    }

    pub fn find_next(&mut self, older: bool) {
        self.term.find_next(older);
    }

    /// How many matches there are, and which one is current, counted from the oldest.
    pub fn found(&self) -> (usize, Option<usize>) {
        self.term.found()
    }

    pub fn matches(&mut self) -> Vec<Match> {
        self.term.matches()
    }

    /// A row's characters, and whether its line goes on in the next row.
    pub fn row(&self, row: usize) -> Option<(Vec<t3_ghostty::Cell>, bool)> {
        self.term.row(row)
    }

    pub fn link(&self, row: usize, column: usize) -> Option<String> {
        self.term.link(row, column)
    }

    pub fn key(&mut self, press: &KeyPress) -> String {
        text(self.term.key(press))
    }

    /// The flag says the report holds raw bytes, not text.
    pub fn mouse_input(
        &mut self,
        action: MouseAction,
        button: Option<MouseButton>,
        place: MousePlace,
        mods: t3_ghostty::Mods,
        held: bool,
    ) -> (String, bool) {
        let bytes = self.term.mouse_input(action, button, place, mods, held);
        if bytes.is_ascii() || self.term.mode(Mode::MouseUtf8) {
            return (text(bytes), false);
        }
        (bytes.into_iter().map(char::from).collect(), true)
    }

    /// Makes the history smaller in memory. Says whether there is more to do.
    pub fn compress(&mut self) -> bool {
        self.term.compress()
    }

    #[cfg(test)]
    pub fn all_text(&self) -> String {
        self.term.all_text()
    }
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use rune::Color;
    use serde_json::json;

    pub fn engine() -> Engine {
        let c = Color::srgb(0xffffff);
        Engine::new(Theme {
            text: c,
            background: Color::srgb(0),
            cursor: c,
            selection: c,
            found: c,
            link: c,
            dark: true,
        })
    }

    /// `x` counts columns, and its fraction is the place in one.
    fn pointer(x: f64, row: u16) -> Pointer {
        let y = f64::from(row) * 16.0 + 8.0;
        Pointer { column: x as u16, row, x: x * 8.0, y, cell_width: 8, height: 384 }
    }

    #[test]
    fn resumes_where_it_left_off() {
        let mut engine = engine();
        let full = json!({ "history": "one ", "sequence": 4, "sessionGeneration": "g" });
        let history = engine.begin(&full).to_owned();
        engine.advance(history.as_bytes());
        assert!(engine.accept(Some(5)));
        assert!(!engine.accept(Some(5)));
        engine.advance(b"two ");
        assert_eq!(engine.cursor(), Some(("g", 5)));

        let more = json!({
            "history": "three", "sequence": 7, "sessionGeneration": "g", "incremental": true
        });
        let history = engine.begin(&more).to_owned();
        engine.advance(history.as_bytes());
        assert_eq!(engine.all_text(), "one two three");
        assert_eq!(engine.begin(&more), "");

        let restarted = json!({ "history": "new", "sequence": 1, "sessionGeneration": "h" });
        let history = engine.begin(&restarted).to_owned();
        engine.advance(history.as_bytes());
        assert_eq!(engine.all_text(), "new");
    }

    #[test]
    fn output_clears_a_selection_only_when_it_changes_the_selected_text() {
        let mut engine = engine();
        engine.advance(b"hello\r\n");
        engine.press(pointer(1.1, 0), Grain::Line);
        assert_eq!(engine.selected_text().as_deref(), Some("hello"));
        engine.advance(b"more\r\n");
        assert_eq!(engine.selected_text().as_deref(), Some("hello"));
        engine.advance(b"\x1b[Hjelly");
        assert!(!engine.has_selection());
    }

    #[test]
    fn a_word_grows_by_words_and_a_block_stays_square() {
        let mut engine = engine();
        engine.advance(b"one two three\r\nfour five six\r\n");
        engine.press(pointer(5.1, 0), Grain::Word);
        assert_eq!(engine.selected_text().as_deref(), Some("two"));
        engine.drag(pointer(9.9, 0), false);
        assert_eq!(engine.selected_text().as_deref(), Some("two three"));
        engine.press(pointer(0.1, 0), Grain::Cell);
        assert!(!engine.has_selection());
        engine.drag(pointer(3.9, 1), true);
        assert_eq!(engine.selected_text().as_deref(), Some("one\nfour"));
        assert_eq!(engine.selected_lines(), Some((1, 2)));
    }

    #[test]
    fn answers_and_asks() {
        let mut engine = engine();
        assert_eq!(engine.advance(b"\x1b[6n").reply, "\x1b[1;1R");
        assert!(engine.advance(b"\x1b[c").reply.starts_with("\x1b[?62;"));
        assert_eq!(engine.advance(b"\x1b]11;?\x07").reply, "\x1b]11;rgb:0000/0000/0000\x07");
        assert_eq!(engine.advance(b"\x1b[14t").reply, "\x1b[4;384;640t");
        assert!(engine.advance(b"\x07").bell);
        engine.advance(b"\x1b]2;build\x07");
        assert_eq!(engine.title.as_deref(), Some("build"));
        let effects = engine.advance(b"\x1b]52;c;aGk=\x07");
        assert_eq!(effects.copy.as_deref(), Some("hi"));
    }

    #[test]
    fn a_program_that_asked_hears_when_the_theme_turns_light() {
        let mut engine = engine();
        let light = Theme { dark: false, ..*engine.theme() };
        let dark = *engine.theme();
        assert_eq!(engine.set_theme(light), None);
        engine.advance(b"\x1b[?2031h");
        assert_eq!(engine.set_theme(dark), Some("\x1b[?997;1n"));
        assert_eq!(engine.advance(b"\x1b[?996n").reply, "\x1b[?997;1n");
    }

    #[test]
    fn the_smallest_window_sets_the_grid() {
        let mut engine = engine();
        engine.fit(Size { cols: 120, rows: 40 }, (8, 16));
        engine.share(&json!({ "cols": 90, "rows": 50 }));
        assert_eq!(engine.size(), Size { cols: 90, rows: 40 });
    }

    #[test]
    fn a_shell_gets_a_clean_terminal_back_from_a_program_that_died() {
        const RUN: &[u8] = b"\x1b[?2004h$ \x1b[?2004l";
        let mut engine = engine();
        engine.advance(RUN);
        engine.advance(b"\x1b[?2004h\x1b[>1u\x1b[?1003h\x1b[?25l");
        engine.tidy();
        assert!(engine.in_use(), "it still runs");
        engine.advance(b"Killed\r\n\x1b[?2004h$ ");
        assert!(!engine.in_use());

        // This looks the same until the server says that nothing runs.
        engine.advance(RUN);
        engine.advance(b"\x1b[>1u\x1b[?2004h");
        assert!(engine.in_use());
        engine.tidy();
        assert!(!engine.in_use());

        // A shell that turns the protocol on for itself keeps it.
        engine.advance(RUN);
        engine.advance(b"\x1b[?2004h$ \x1b[=5u");
        engine.tidy();
        assert!(engine.in_use());
    }

    #[test]
    fn cleaning_up_waits_for_the_rest_of_a_sequence() {
        let mut engine = engine();
        engine.advance(b"\x1b[?2004h$ \x1b[?2004l\x1b[>1u\x1b[?2004h");
        // What `clear` prints, in two pieces.
        engine.advance(b"\x1b[H\x1b[2J\x1b[3");
        engine.tidy();
        engine.advance(b"Jdone");
        assert_eq!(engine.all_text().trim(), "done");
        engine.tidy();
        assert!(!engine.in_use());
    }

    #[test]
    fn programs_show_pictures() {
        let mut engine = engine();
        // Two pixels, red and half see-through blue, over four columns and two rows.
        engine.advance(b"\r\n\x1b_Ga=T,f=32,s=2,v=1,c=4,r=2;/wAA/wAA/4A=\x1b\\");
        engine.picture();
        let images = engine.images();
        assert_eq!((images.len(), images[0].place), (1, [0, 16, 32, 32]));
        assert_eq!(images[0].part, [0, 0, 2, 1]);
        let bitmap = engine.bitmap(images[0].id).unwrap();
        assert_eq!((bitmap.width, bitmap.height), (2, 1));
        assert_eq!(bitmap.rgba, [255, 0, 0, 255, 0, 0, 255, 128]);
        // A program that asks whether it can.
        let asked = engine.advance(b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\");
        assert_eq!(asked.reply, "\x1b_Gi=31;OK\x1b\\");
    }

    #[test]
    fn finds_from_the_newest_line_up() {
        let mut engine = engine();
        let lines: String = (0..100).map(|n| format!("Line {n}\r\n")).collect();
        engine.advance(lines.as_bytes());
        engine.find("line 9");
        assert_eq!(engine.found(), (11, Some(10)));
        engine.find_next(true);
        assert_eq!(engine.found(), (11, Some(9)));
        let current: Vec<_> = engine.matches().into_iter().filter(|it| it.current).collect();
        assert_eq!((current[0].start, current[0].end), ((98, 0), (98, 5)));
        engine.advance(b"line 99\r\n");
        engine.find("line 9");
        assert_eq!(engine.found(), (12, Some(9)));
        engine.find("");
        assert_eq!(engine.found(), (0, None));
    }

    #[test]
    fn clear_wipes_the_screen_and_scrollback_after_binary_output() {
        let mut engine = engine();
        let mut cache = crate::rows::RowCache::default();
        let metrics = crate::rows::Metrics {
            w: 8.0,
            h: 16.0,
            px: 1.0,
            style: rune::TextStyle::new(12.0, 400.0),
        };
        let marks = crate::rows::Marks::default();
        engine.fit(Size { cols: 80, rows: 14 }, (8, 16));
        engine.advance(b"$ ls\r\nicon.png\r\n$ cat icon.png\r\n");
        // Reproduce the exact PNG tail triggers: 7-bit SPA (`ESC V`), stray `ESC )` + UTF-8
        // continuation byte `0x96` (C1 SPA) and `0x9a` (C1 DECID), and multi-line output.
        for _ in 0..20 {
            let effects = engine.advance(
                b"\x1bVbinary\r\n\x1b\xef\xbf\xbd)\xef\xbf\xbd\xcd\x96\xcd\x9agarbage\r\n",
            );
            assert!(effects.reply.is_empty());
            cache.frame(&mut engine, metrics, &marks);
        }
        engine.advance(b"\x1b[H\x1b[2J\x1b[3J$ ");
        let frame = cache.frame(&mut engine, metrics, &marks);
        assert_eq!(engine.scrollbar(), Scrollbar { total: 14, offset: 0, rows: 14 });
        assert_eq!(engine.all_text(), "$");
        assert_eq!(frame.caret, Some((2, 0)));
        assert_eq!(frame.rows.len(), 14);
    }
}

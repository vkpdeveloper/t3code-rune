//! libghostty-vt, Ghostty's terminal without its window: what a program printed becomes a screen
//! with history, and what a person does becomes the bytes the program expects.
//!
//! All unsafe code is in this crate. A [`Terminal`] owns everything it was made with and lends out
//! nothing that outlives a call, so the library's rules about stale references hold by themselves.

mod images;
mod input;
mod picture;
mod select;
#[allow(dead_code)]
mod sys;

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{NonNull, null, null_mut};
use std::time::Instant;

pub use images::{Bitmap, Image};
pub use input::{Key, KeyAction, KeyPress, Mods, MouseAction, MouseButton, MousePlace, paste};
pub use picture::{
    Cell, Colors, Cursor, CursorStyle, Ink, Picture, RowId, RowView, Style, Underline, Wide,
};
pub use select::{Grain, Match, Pointer};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// What output asked for besides changing the screen.
#[derive(Debug, Default)]
pub struct Heard {
    /// Answers to the program's questions, for its input.
    pub reply: Vec<u8>,
    pub bell: bool,
    pub copy: Option<String>,
    pub title: bool,
}

/// The modes a terminal has to know about. Those that only change the screen or the bytes of a key
/// stay inside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Mode {
    CursorVisible = 25,
    MouseX10 = 9,
    MouseNormal = 1000,
    MouseButton = 1002,
    MouseAny = 1003,
    FocusEvents = 1004,
    MouseUtf8 = 1005,
    AlternateScroll = 1007,
    BracketedPaste = 2004,
    SynchronizedOutput = 2026,
    GraphemeClusters = 2027,
    ReportColorScheme = 2031,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
    Top,
    Bottom,
    /// Rows towards the newest output, or towards the oldest when negative.
    By(isize),
    /// This row of the history and screen comes first.
    To(usize),
}

/// Where the visible rows are among all of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scrollbar {
    pub total: usize,
    pub offset: usize,
    pub rows: usize,
}

/// What the library calls back into while it reads output.
struct Host {
    heard: Heard,
    columns: u16,
    rows: u16,
    cell: (u32, u32),
    dark: bool,
    render: sys::GhosttyRenderState,
    /// Since when a program keeps the screen as it is, to change it in one go.
    held: Option<Instant>,
}

/// Where the byte stream is in a 7-bit control sequence, so [`Terminal::write`] can shield
/// libghostty-vt from two quirks hit when binary data is printed:
/// - ISO 6429 `SPA` (`ESC V`) marks cells protected so `clear` (`CSI 2 J`) and `CSI K` leave them
///   on screen until a full reset.
/// - Outside `Ground` and `Osc`, libghostty-vt executes raw bytes `0x80..=0x9f` (including UTF-8
///   continuation bytes) as 8-bit C1 controls (`0x96` SPA, `0x9a` DECID, etc.).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum VtState {
    #[default]
    Ground,
    Escape,
    EscapeIntermediate,
    Csi,
    Osc,
    /// `DCS`, `SOS`, `PM`, or `APC`.
    String,
    /// Saw `ESC` inside `Osc` or `String`, where `\` finishes the sequence (`ST`).
    StringEscape,
}

pub struct Terminal {
    raw: sys::GhosttyTerminal,
    /// From a box, and only reached through this pointer: the library keeps a copy of it.
    host: NonNull<Host>,
    picture: picture::Handles,
    input: input::Handles,
    select: select::Handles,
    vt: VtState,
}

// SAFETY: the library has no thread of its own and ties nothing to the thread that made it. It only
// asks that calls on one terminal do not overlap, which `&mut self` and the lack of `Sync` ensure.
unsafe impl Send for Terminal {}

/// For options that take the address of a `bool`.
static YES: bool = true;

/// Everything here fails only without memory or on a wrong argument.
fn check(result: sys::GhosttyResult) {
    assert_eq!(result, sys::GHOSTTY_SUCCESS, "libghostty-vt refused a call");
}

/// `None` where the library says there is no value.
fn found(result: sys::GhosttyResult) -> Option<()> {
    (result == sys::GHOSTTY_SUCCESS).then_some(())
}

fn string(text: &[u8]) -> sys::GhosttyString {
    sys::GhosttyString { ptr: text.as_ptr(), len: text.len() }
}

/// # Safety
/// The string's memory must be readable for `'a`.
unsafe fn bytes<'a>(string: sys::GhosttyString) -> &'a [u8] {
    if string.len == 0 {
        return &[];
    }
    unsafe { std::slice::from_raw_parts(string.ptr, string.len) }
}

/// Calls again with more room if there was too little.
fn collect(mut encode: impl FnMut(*mut u8, usize, *mut usize) -> sys::GhosttyResult) -> Vec<u8> {
    let mut out = vec![0; 128];
    let mut len = 0;
    let mut result = encode(out.as_mut_ptr(), out.len(), &mut len);
    if result == sys::GHOSTTY_OUT_OF_SPACE {
        out.resize(len, 0);
        result = encode(out.as_mut_ptr(), out.len(), &mut len);
    }
    out.truncate(if found(result).is_some() { len } else { 0 });
    out
}

impl From<Rgb> for sys::GhosttyColorRgb {
    fn from(Rgb { r, g, b }: Rgb) -> Self {
        Self { r, g, b }
    }
}

impl From<sys::GhosttyColorRgb> for Rgb {
    fn from(sys::GhosttyColorRgb { r, g, b }: sys::GhosttyColorRgb) -> Self {
        Self { r, g, b }
    }
}

impl Terminal {
    /// Keeps about `history` lines above the screen.
    pub fn new(columns: u16, rows: u16, history: usize) -> Self {
        images::read_png();
        let mut raw = null_mut();
        // SAFETY: every pointer passed here is valid for its call, and `host` until `drop`.
        unsafe {
            check(sys::ghostty_terminal_new(null(), &mut raw, columns, rows));
            let picture = picture::Handles::new();
            let host = Box::new(Host {
                heard: Heard::default(),
                columns,
                rows,
                cell: (1, 1),
                dark: true,
                render: picture.state,
                held: None,
            });
            let host = NonNull::from(Box::leak(host));
            let mut this = Self {
                raw,
                host,
                picture,
                input: input::Handles::new(),
                select: select::Handles::new(raw),
                vt: VtState::Ground,
            };
            this.set(sys::GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, &usize::MAX);
            this.set(sys::GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES, &history);
            this.set(sys::GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT, &images::ROOM);
            // One emoji is one character, however many parts it has.
            let clusters = mode_config(Mode::GraphemeClusters, true);
            this.set(sys::GHOSTTY_TERMINAL_OPT_MODE_DEFAULT, &clusters);
            this.listen();
            this
        }
    }

    fn listen(&mut self) {
        let on = |option, call: *const c_void| {
            // SAFETY: each option is paired with a function of the type it documents.
            check(unsafe { sys::ghostty_terminal_set(self.raw, option, call) });
        };
        on(sys::GHOSTTY_TERMINAL_OPT_USERDATA, self.host.as_ptr().cast());
        on(sys::GHOSTTY_TERMINAL_OPT_WRITE_PTY, on_reply as *const c_void);
        on(sys::GHOSTTY_TERMINAL_OPT_BELL, on_bell as *const c_void);
        on(sys::GHOSTTY_TERMINAL_OPT_TITLE_CHANGED, on_title as *const c_void);
        on(sys::GHOSTTY_TERMINAL_OPT_SIZE, on_size as *const c_void);
        on(sys::GHOSTTY_TERMINAL_OPT_COLOR_SCHEME, on_scheme as *const c_void);
        on(sys::GHOSTTY_TERMINAL_OPT_DEVICE_ATTRIBUTES, on_attributes as *const c_void);
        on(sys::GHOSTTY_TERMINAL_OPT_CLIPBOARD_WRITE, on_copy as *const c_void);
        on(sys::GHOSTTY_TERMINAL_OPT_RENDER_HOLD, on_hold as *const c_void);
    }

    /// `T` must be the type the option documents.
    fn set<T>(&mut self, option: sys::GhosttyTerminalOption, value: &T) {
        // SAFETY: the library copies the value during the call.
        check(unsafe { sys::ghostty_terminal_set(self.raw, option, (&raw const *value).cast()) });
    }

    /// `T` must be the type the data documents.
    fn get<T>(&self, data: sys::GhosttyTerminalData, mut value: T) -> Option<T> {
        // SAFETY: the library writes one `T` during the call.
        found(unsafe { sys::ghostty_terminal_get(self.raw, data, (&raw mut value).cast()) })?;
        Some(value)
    }

    fn host(&mut self) -> &mut Host {
        // SAFETY: from a box that lives until `drop`. The library uses it only inside calls that
        // take `&mut self`, so never while this borrow lasts.
        unsafe { self.host.as_mut() }
    }

    fn write_raw(&mut self, output: &[u8]) {
        if !output.is_empty() {
            // SAFETY: the bytes are only read during the call.
            unsafe { sys::ghostty_terminal_vt_write(self.raw, output.as_ptr(), output.len()) };
        }
    }

    /// Reads what a program printed.
    pub fn write(&mut self, output: &[u8]) -> Heard {
        if self.vt != VtState::Ground && self.between_sequences() {
            self.vt = VtState::Ground;
        }
        let mut start = 0;
        let mut i = 0;
        while i < output.len() {
            match self.vt {
                VtState::Ground => match output[i..].iter().position(|&b| b == 0x1b) {
                    Some(offset) => {
                        self.vt = VtState::Escape;
                        i += offset + 1;
                    }
                    None => break,
                },
                VtState::Osc => {
                    match output[i..].iter().position(|&b| matches!(b, 0x07 | 0x18 | 0x1a | 0x1b)) {
                        Some(offset) => {
                            i += offset;
                            self.vt = if output[i] == 0x1b {
                                VtState::StringEscape
                            } else {
                                VtState::Ground
                            };
                            i += 1;
                        }
                        None => break,
                    }
                }
                VtState::String => {
                    match output[i..]
                        .iter()
                        .position(|&b| matches!(b, 0x18 | 0x1a | 0x1b | 0x80..=0x9f))
                    {
                        Some(offset) => {
                            i += offset;
                            match output[i] {
                                0x1b => {
                                    self.vt = VtState::StringEscape;
                                    i += 1;
                                }
                                0x18 | 0x1a => {
                                    self.vt = VtState::Ground;
                                    i += 1;
                                }
                                _ => {
                                    // Cancel before a raw C1 / UTF-8 continuation byte so
                                    // libghostty-vt does not execute it as an 8-bit C1 control.
                                    self.write_raw(&output[start..i]);
                                    self.write_raw(&[0x18]);
                                    self.vt = VtState::Ground;
                                    i += 1;
                                    start = i;
                                }
                            }
                        }
                        None => break,
                    }
                }
                VtState::StringEscape => {
                    if output[i] == b'\\' {
                        self.vt = VtState::Ground;
                        i += 1;
                    } else {
                        self.vt = VtState::Escape;
                    }
                }
                VtState::Escape | VtState::EscapeIntermediate | VtState::Csi => {
                    let byte = output[i];
                    match (self.vt, byte) {
                        (VtState::Escape, b'V') => {
                            // Drop ISO 6429 SPA (`ESC V`) so protected cells cannot block `clear`.
                            self.write_raw(&output[start..i]);
                            self.write_raw(&[0x18]);
                            self.vt = VtState::Ground;
                            i += 1;
                            start = i;
                        }
                        (_, 0x80..=0xff) => {
                            // Non-ASCII bytes cannot appear in 7-bit ESC/CSI; return to ground
                            // first so UTF-8 continuation bytes in `0x80..=0x9f` are not C1.
                            self.write_raw(&output[start..i]);
                            self.write_raw(&[0x18]);
                            self.vt = VtState::Ground;
                            start = i;
                            i += 1;
                        }
                        (_, 0x18 | 0x1a) => {
                            self.vt = VtState::Ground;
                            i += 1;
                        }
                        (_, 0x1b) => {
                            self.vt = VtState::Escape;
                            i += 1;
                        }
                        (VtState::Escape, 0x20..=0x2f) => {
                            self.vt = VtState::EscapeIntermediate;
                            i += 1;
                        }
                        (VtState::Escape, b'[') => {
                            self.vt = VtState::Csi;
                            i += 1;
                        }
                        (VtState::Escape, b']') => {
                            self.vt = VtState::Osc;
                            i += 1;
                        }
                        (VtState::Escape, b'P' | b'X' | b'^' | b'_') => {
                            self.vt = VtState::String;
                            i += 1;
                        }
                        (VtState::Escape | VtState::EscapeIntermediate, 0x30..=0x7e) => {
                            self.vt = VtState::Ground;
                            i += 1;
                        }
                        (VtState::Csi, 0x40..=0x7e) => {
                            self.vt = VtState::Ground;
                            i += 1;
                        }
                        _ => {
                            i += 1;
                        }
                    }
                }
            }
        }
        self.write_raw(&output[start..]);
        std::mem::take(&mut self.host().heard)
    }

    /// `cell` is a cell's size in device pixels. What this makes the terminal tell the program, if
    /// that asked to hear of it, comes back.
    pub fn resize(&mut self, columns: u16, rows: u16, cell: (u32, u32)) -> Heard {
        let host = self.host();
        (host.columns, host.rows, host.cell) = (columns, rows, cell);
        // SAFETY: only takes values.
        check(unsafe { sys::ghostty_terminal_resize(self.raw, columns, rows, cell.0, cell.1) });
        std::mem::take(&mut self.host().heard)
    }

    pub fn columns(&self) -> u16 {
        self.get(sys::GHOSTTY_TERMINAL_DATA_COLS, 0).unwrap_or(1)
    }

    pub fn rows(&self) -> u16 {
        self.get(sys::GHOSTTY_TERMINAL_DATA_ROWS, 0).unwrap_or(1)
    }

    /// A cell's size in device pixels.
    fn cell(&self) -> (u32, u32) {
        // SAFETY: as in `host`, for reading.
        unsafe { self.host.as_ref() }.cell
    }

    /// The colours of cells that name none, and what programs that ask are told.
    pub fn set_colors(&mut self, colors: &Colors, dark: bool) {
        type Color = sys::GhosttyColorRgb;
        let palette: [Color; 256] = colors.palette.map(Color::from);
        self.set(sys::GHOSTTY_TERMINAL_OPT_COLOR_FOREGROUND, &Color::from(colors.text));
        self.set(sys::GHOSTTY_TERMINAL_OPT_COLOR_BACKGROUND, &Color::from(colors.background));
        if let Some(cursor) = colors.cursor {
            self.set(sys::GHOSTTY_TERMINAL_OPT_COLOR_CURSOR, &Color::from(cursor));
        }
        self.set(sys::GHOSTTY_TERMINAL_OPT_COLOR_PALETTE, &palette);
        self.host().dark = dark;
    }

    pub fn mode(&self, mode: Mode) -> bool {
        self.get(sys::GHOSTTY_TERMINAL_DATA_MODE, mode_config(mode, false))
            .is_some_and(|config| config.value)
    }

    pub fn set_mode(&mut self, mode: Mode, on: bool) {
        self.set(sys::GHOSTTY_TERMINAL_OPT_MODE, &mode_config(mode, on));
    }

    /// Whether a full screen program has a screen of its own up.
    pub fn alternate(&self) -> bool {
        self.get(sys::GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN, 0)
            == Some(sys::GHOSTTY_TERMINAL_SCREEN_ALTERNATE)
    }

    /// Whether a program wants to hear of the mouse.
    pub fn mouse(&self) -> bool {
        self.get(sys::GHOSTTY_TERMINAL_DATA_MOUSE_TRACKING, false) == Some(true)
    }

    /// Whether a program turned on the Kitty keyboard protocol.
    pub fn kitty_keyboard(&self) -> bool {
        self.get(sys::GHOSTTY_TERMINAL_DATA_KITTY_KEYBOARD_FLAGS, 0_u8).is_some_and(|on| on != 0)
    }

    /// Whether what was read so far does not end inside a control sequence or a character.
    pub fn between_sequences(&self) -> bool {
        self.get(sys::GHOSTTY_TERMINAL_DATA_VT_GROUND, false) == Some(true)
    }

    pub fn title(&self) -> String {
        let title = self.get(sys::GHOSTTY_TERMINAL_DATA_TITLE, string(&[]));
        // SAFETY: valid until the next change to the terminal, which needs `&mut self`.
        title
            .map(|title| String::from_utf8_lossy(unsafe { bytes(title) }).into())
            .unwrap_or_default()
    }

    pub fn scrollbar(&self) -> Scrollbar {
        let none = sys::GhosttyTerminalScrollbar { total: 0, offset: 0, len: 0 };
        let bar = self.get(sys::GHOSTTY_TERMINAL_DATA_SCROLLBAR, none).unwrap_or(none);
        Scrollbar { total: bar.total as usize, offset: bar.offset as usize, rows: bar.len as usize }
    }

    pub fn scroll(&mut self, scroll: Scroll) {
        type Value = sys::GhosttyTerminalScrollViewportValue;
        let nowhere = Value { _padding: [0; 2] };
        let (tag, value) = match scroll {
            Scroll::Top => (sys::GHOSTTY_TERMINAL_SCROLL_VIEWPORT_TOP, nowhere),
            Scroll::Bottom => (sys::GHOSTTY_TERMINAL_SCROLL_VIEWPORT_BOTTOM, nowhere),
            Scroll::By(delta) => (sys::GHOSTTY_TERMINAL_SCROLL_VIEWPORT_DELTA, Value { delta }),
            Scroll::To(row) => (sys::GHOSTTY_TERMINAL_SCROLL_VIEWPORT_ROW, Value { row }),
        };
        let behavior = sys::GhosttyTerminalScrollViewport { tag, value };
        // SAFETY: the tag says which field of the union was set.
        check(unsafe { sys::ghostty_terminal_scroll_viewport(self.raw, behavior) });
    }

    /// Since when a program holds the screen still while it draws.
    pub fn held(&self) -> Option<Instant> {
        // SAFETY: as in `host`, for reading.
        unsafe { self.host.as_ref() }.held
    }

    /// Ends a hold for a program that does not.
    pub fn release(&mut self) {
        self.set_mode(Mode::SynchronizedOutput, false);
        self.host().held = None;
    }

    /// Compresses some of the history, which reads as before. Says whether there is more to do.
    pub fn compress(&mut self) -> bool {
        let step = sys::GHOSTTY_TERMINAL_COMPRESSION_MODE_INCREMENTAL;
        let mut result = sys::GHOSTTY_TERMINAL_COMPRESSION_RESULT_COMPLETE;
        // SAFETY: `result` outlives the call.
        check(unsafe { sys::ghostty_terminal_compress(self.raw, step, &mut result) });
        result == sys::GHOSTTY_TERMINAL_COMPRESSION_RESULT_PENDING
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // SAFETY: nothing uses these after this, and the host goes last: freeing the terminal could
        // still call it.
        unsafe {
            self.select.free(self.raw);
            self.input.free();
            sys::ghostty_terminal_free(self.raw);
            self.picture.free();
            drop(Box::from_raw(self.host.as_ptr()));
        }
    }
}

fn mode_config(mode: Mode, value: bool) -> sys::GhosttyTerminalModeConfig {
    // `ghostty_mode_new`: the number itself, for a mode that is not an ANSI one.
    sys::GhosttyTerminalModeConfig { mode: mode as u16, value }
}

/// # Safety
/// `userdata` must be the pointer from `Terminal::host`, during a call that has `&mut Terminal`.
unsafe fn host<'a>(userdata: *mut c_void) -> &'a mut Host {
    unsafe { &mut *userdata.cast::<Host>() }
}

unsafe extern "C" fn on_reply(
    _: sys::GhosttyTerminal,
    user: *mut c_void,
    data: *const u8,
    len: usize,
) {
    let data = unsafe { bytes(sys::GhosttyString { ptr: data, len }) };
    unsafe { host(user) }.heard.reply.extend_from_slice(data);
}

unsafe extern "C" fn on_bell(_: sys::GhosttyTerminal, user: *mut c_void) {
    unsafe { host(user) }.heard.bell = true;
}

unsafe extern "C" fn on_title(_: sys::GhosttyTerminal, user: *mut c_void) {
    unsafe { host(user) }.heard.title = true;
}

unsafe extern "C" fn on_size(
    _: sys::GhosttyTerminal,
    user: *mut c_void,
    size: *mut sys::GhosttySizeReportSize,
) -> bool {
    let Host { columns, rows, cell, .. } = *unsafe { host(user) };
    let (cell_width, cell_height) = cell;
    unsafe { *size = sys::GhosttySizeReportSize { rows, columns, cell_width, cell_height } };
    true
}

unsafe extern "C" fn on_scheme(
    _: sys::GhosttyTerminal,
    user: *mut c_void,
    scheme: *mut sys::GhosttyColorScheme,
) -> bool {
    let dark = unsafe { host(user) }.dark;
    let answer =
        if dark { sys::GHOSTTY_COLOR_SCHEME_DARK } else { sys::GHOSTTY_COLOR_SCHEME_LIGHT };
    unsafe { *scheme = answer };
    true
}

/// As Ghostty answers: a VT220 with colours that lets programs write to the clipboard.
unsafe extern "C" fn on_attributes(
    _: sys::GhosttyTerminal,
    _: *mut c_void,
    attributes: *mut sys::GhosttyDeviceAttributes,
) -> bool {
    let mut features = [0; 64];
    features[..2].copy_from_slice(&[22, 52]);
    let answer = sys::GhosttyDeviceAttributes {
        primary: sys::GhosttyDeviceAttributesPrimary {
            conformance_level: 62,
            features,
            num_features: 2,
        },
        secondary: sys::GhosttyDeviceAttributesSecondary {
            device_type: 1,
            firmware_version: 10,
            rom_cartridge: 0,
        },
        tertiary: sys::GhosttyDeviceAttributesTertiary { unit_id: 0 },
    };
    unsafe { *attributes = answer };
    true
}

unsafe extern "C" fn on_copy(
    _: sys::GhosttyTerminal,
    user: *mut c_void,
    write: *const sys::GhosttyClipboardWrite,
) {
    let write = unsafe { &*write };
    let contents = if write.contents_len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(write.contents, write.contents_len) }
    };
    let text =
        contents.iter().find(|content| unsafe { bytes(content.mime) }.starts_with(b"text/plain"));
    let result = match text {
        Some(content) => {
            let text = String::from_utf8_lossy(unsafe { bytes(content.data) }).into_owned();
            unsafe { host(user) }.heard.copy = Some(text);
            sys::GHOSTTY_CLIPBOARD_WRITE_RESULT_SUCCESS
        }
        None => sys::GHOSTTY_CLIPBOARD_WRITE_RESULT_UNSUPPORTED,
    };
    let size = size_of::<sys::GhosttyClipboardWriteReply>();
    let answer = sys::GhosttyClipboardWriteReply { size, result, remember: false };
    if let Some(reply) = write.reply {
        unsafe { reply(write, &answer) };
    }
}

/// The picture is taken as the hold begins: that is what the program wants left on screen.
unsafe extern "C" fn on_hold(terminal: sys::GhosttyTerminal, user: *mut c_void, held: bool) {
    let host = unsafe { host(user) };
    if held {
        check(unsafe { sys::ghostty_render_state_update(host.render, terminal) });
    }
    host.held = held.then(Instant::now);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spa_and_utf8_in_sequences_do_not_block_clear_or_fire_c1() {
        // 7-bit SPA (`ESC V`), whole, split across writes, and after an unclosed OSC/APC.
        for chunks in [
            vec![b"\x1bVhello".as_slice()],
            vec![b"\x1b".as_slice(), b"Vhello".as_slice()],
            vec![b"\x1b]2;unclosed\x1bVhello".as_slice()],
            vec![b"\x1b_unclosed\x1b".as_slice(), b"Vhello".as_slice()],
        ] {
            let mut term = Terminal::new(80, 10, 100);
            for chunk in chunks {
                term.write(chunk);
            }
            assert_eq!(term.all_text(), "hello");
            term.write(b"\x1b[H\x1b[2J\x1b[3J");
            assert_eq!(term.all_text(), "");
        }

        // UTF-8 continuation bytes in `0x80..=0x9f` (`0xcd 0x96` = U+0356, `0xcd 0x9a` = U+035a)
        // must not execute as 8-bit C1 SPA or DECID when they follow a stray sequence opener.
        for prefix in [
            b"\x1b".as_slice(),
            b"\x1b)".as_slice(),
            b"\x1b[".as_slice(),
            b"\x1bP".as_slice(),
            b"\x1b_".as_slice(),
            b"\x1b^".as_slice(),
            b"\x1bX".as_slice(),
        ] {
            let mut term = Terminal::new(80, 10, 100);
            let mut heard = term.write(prefix);
            heard.reply.extend(term.write(b"\xcd\x96\xcd\x9ahello").reply);
            assert!(
                heard.reply.is_empty(),
                "unexpected C1 reply for {prefix:?}: {:?}",
                heard.reply
            );
            term.write(b"\x1b[H\x1b[2J\x1b[3J");
            assert_eq!(term.all_text(), "", "protected cells stuck for {prefix:?}");
        }
    }

    #[test]
    fn valid_utf8_osc_decsca_and_da1_stay_intact() {
        let mut term = Terminal::new(80, 10, 100);
        // `日本` contains bytes 0x97 and 0x9c; OSC titles must keep UTF-8 intact across splits.
        term.write(b"\x1b]2;\xe6\x97\xa5\xe6\x9c\xac\x1b");
        term.write(b"\\ok");
        assert_eq!(term.title(), "日本");
        assert_eq!(term.all_text(), "ok");

        // Regular DA1 (`CSI c`) still replies.
        assert!(term.write(b"\x1b[c").reply.starts_with(b"\x1b[?62;"));

        // DEC selective erase (`DECSCA` + `DECSED`) still protects against `CSI ? 2 J`, while
        // standard `CSI 2 J` (`clear`) clears it.
        term.write(b"\x1b[H\x1b[2J\x1b[1\"qkeep\x1b[0\"qdrop\x1b[?2J");
        assert_eq!(term.all_text(), "keep");
        term.write(b"\x1b[H\x1b[2J");
        assert_eq!(term.all_text(), "");
    }
}

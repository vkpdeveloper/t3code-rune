//! How each kind of work is drawn and named. Three hues hold up for every kind of color blindness
//! in both looks (checked against each other, not by eye) and a fourth did not, so the other kinds
//! are greys that differ in lightness or in texture.

use rune::{Color, LineCap, Shape};
use t3_core::App;
use t3_prefs::t;
use t3_ui::rgb;

use crate::map::Kind;

pub fn color(app: &App, kind: Kind) -> Color {
    let (dark, light) = match kind {
        Kind::Command => (0x338ced, 0x257de0),
        Kind::Edit => (0xe76624, 0xe0641f),
        Kind::Read => (0x00a888, 0x00a07f),
        Kind::Think => (0x6e6e79, 0x8a8a94),
        Kind::Answer => (0xd4d4d8, 0x3f3f46),
        Kind::Helper | Kind::Other | Kind::Wait => (0xa1a1aa, 0x6b6b75),
    };
    rgb(if app.colors.is_dark() { dark } else { light })
}

pub fn name(app: &App, kind: Kind) -> String {
    let words = match kind {
        Kind::Command => "Commands",
        Kind::Think => "Thinking",
        Kind::Read => "Reading",
        Kind::Edit => "Editing",
        Kind::Answer => "Writing",
        Kind::Helper => "Subagents",
        Kind::Other => "Other steps",
        Kind::Wait => "Waiting for you",
    };
    t(app, words, &[])
}

/// Draws a bar at `[x, y, width, height]`.
pub fn paint(shape: Shape, rect: [f32; 4], kind: Kind, color: Color) -> Shape {
    let [x, y, width, height] = rect;
    let radius = (width / 3.0).min(if height > 12.0 { 3.0 } else { 2.0 });
    if width < 5.0 || !matches!(kind, Kind::Helper | Kind::Other | Kind::Wait) {
        return shape.rounded_rect(rect, radius, color);
    }
    let shape = shape.rounded_rect(rect, radius, color.alpha(0.22));
    let (right, bottom) = (x + width, y + height);
    match kind {
        // Slanted lines, cut where the bar ends.
        Kind::Wait => {
            let lines = ((width + height) / 5.0) as usize;
            (1..=lines).fold(shape, |shape, line| {
                let top = x + line as f32 * 5.0;
                let over = (top - right).max(0.0);
                let under = (x - (top - height)).max(0.0);
                let (from, to) = ([top - over, y + over], [top - height + under, bottom - under]);
                shape.line(from, to, 1.5, LineCap::Butt, color)
            })
        }
        Kind::Helper => (0..(width / 5.0) as usize).fold(shape, |shape, line| {
            shape.rect([x + 2.0 + line as f32 * 5.0, y, 1.5, height], color)
        }),
        _ => (0..(height / 5.0).ceil() as usize).fold(shape, |shape, line| {
            shape.rect([x, y + 1.5 + line as f32 * 5.0, width, 1.5], color)
        }),
    }
}

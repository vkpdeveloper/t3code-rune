//! The small pictures under the open one. A press goes straight to any of them.

use rune::{Current, Cursor, El, SurfaceFit, Tx, el, row};
use t3_core::App;
use t3_prefs::t;
use t3_ui::{Icon, icon};

use crate::media::{self, Picture};
use crate::viewer::{self, Media};

const SIZE: [f32; 2] = [60.0, 44.0];
const PITCH: f32 = SIZE[0] + 8.0;
/// Room for the ring around the open one.
const RING: f32 = 4.0;
pub(crate) const HEIGHT: f32 = SIZE[1] + 2.0 * RING;

/// Where the row starts, so that the open one is in the middle. Near its ends the row stops at
/// the edge, and a short row is in the middle itself.
fn start(index: usize, count: usize, width: f32) -> f32 {
    let long = count as f32 * PITCH - (PITCH - SIZE[0]);
    let room = width - 2.0 * RING;
    if long <= room {
        return (width - long) / 2.0;
    }
    let middle = (width - SIZE[0]) / 2.0 - index as f32 * PITCH;
    middle.clamp(width - RING - long, RING)
}

pub(crate) fn view(app: &App, items: &[Media], index: usize, width: f32) -> El {
    // What one more screen on each side holds, so none is missing while the row moves.
    let near = (width / PITCH).ceil() as usize + 1;
    let shown = index.saturating_sub(near)..(index + near + 1).min(items.len());
    let all = shown.map(|at| small(app, &items[at], at, at == index));
    let start = start(index, items.len(), width);
    el().key("strip")
        .size(width, HEIGHT)
        .clip_x()
        .child(el().key("row").absolute(0.0, RING).offset(start, 0.0).children(all))
}

fn small(app: &App, item: &Media, at: usize, open: bool) -> El {
    let c = &app.colors;
    let [w, h] = SIZE;
    let picture = (!item.video).then(|| {
        match media::image(app, &item.source, Some(viewer::thumbnail_side(SIZE))) {
            Picture::Ready(image) => Some(image),
            _ => media::any_loaded(app, &item.source),
        }
    });
    let inside = picture
        .flatten()
        .map(|image| el().key("pixels").size(w, h).pixels_fit(image.pixels(), SurfaceFit::Fill));
    let mark = item.video.then(|| {
        row().key("play").size(w, h).center().child(icon(Icon::Play, 16.0).color(c.text_strong))
    });
    let ring = open.then(|| {
        el().key("ring")
            .absolute(-RING, -RING)
            .size(w + 2.0 * RING, h + 2.0 * RING)
            .radius(12.0)
            .border(2.0, c.text_strong)
            .inert()
    });
    let frame = el()
        .key("frame")
        .size(w, h)
        .radius(8.0)
        .clip_rounded(8.0)
        .fill(c.raised)
        .children(inside)
        .children(mark)
        .group_opacity(if open { 1.0 } else { 0.5 }, if open { 1.0 } else { 0.85 });
    let small = el()
        .key(format!("small-{at}"))
        .absolute(at as f32 * PITCH, 0.0)
        .size(w, h)
        .hover_group()
        .role("button")
        .label(t!(app, "Preview {name}", name = &item.name))
        .cursor(Cursor::Pointer)
        .on_press(move |app: &mut App, tx: &mut Tx| viewer::jump(app, tx, at))
        .child(frame)
        .children(ring);
    if open { small.current(Current::True) } else { small }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_row_keeps_the_open_one_in_the_middle_and_leaves_no_gap_at_its_ends() {
        let width = 1000.0;
        assert_eq!(start(0, 50, width), RING);
        assert_eq!(start(25, 50, width) + 25.0 * PITCH + SIZE[0] / 2.0, width / 2.0);
        let end = start(49, 50, width) + 49.0 * PITCH + SIZE[0];
        assert_eq!(end, width - RING);
        // Two of them sit in the middle, whichever is open.
        assert_eq!(start(0, 2, width), start(1, 2, width));
    }
}

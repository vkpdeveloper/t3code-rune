//! Icons in front of links, and pictures inside table cells.

use std::rc::Rc;

use rune::{Color, Cursor, El, InlineAlign, InlineBox, PointerPress, SurfaceFit, Tx, el, icon};
use rune_kit::{InlineBoxItem, InlineDecorations, InlineTextCtx};
use t3_core::App;
use t3_ui::Icon;

use crate::links::{self, Target};
use crate::media::icon_key;
use crate::open::{self, place};
use crate::view::Look;

const SIZE: f32 = 14.0;
const SPACE: f32 = 3.5;
const THUMB: [f32; 2] = [180.0, 96.0];

pub fn decorate(look: &Rc<Look>, ctx: &InlineTextCtx<'_>, text: &str) -> InlineDecorations {
    let mut out = InlineDecorations::new();
    if ctx.heading_level().is_some() {
        let mark = el().key(place(&look.key, &slug(text))).size(1.0, 1.0);
        out.push_box_at(0, InlineBox::new(0.0, 1.0), mark);
    }
    for (start, end, href) in ctx.links() {
        if start >= end {
            continue;
        }
        let target = links::target(href);
        let lead = match &target {
            Target::File(file) | Target::NamedFile(file) => t3_ui::file_icon(&file.path, SIZE),
            Target::Thread(_) => mark(Icon::MessageSquare, look.colors.text_muted),
            Target::Web(url) if look.references.contains(url) => continue,
            Target::Web(url) => match site(look, url) {
                Some(lead) => lead,
                None => continue,
            },
            Target::Image(source) => {
                if let Some((slot, picture)) = thumbnail(look, source) {
                    let item = InlineBoxItem::replace(*start..*end, slot, picture);
                    out.push_inline_box(item.copy_replaced(false));
                }
                continue;
            }
            Target::Fragment(_) => continue,
        };
        let slot = InlineBox::new(SIZE + SPACE, SIZE).align(InlineAlign::TextCenter);
        let mut icon = el().size(SIZE + SPACE, SIZE).child(lead);
        if let (Some(thread), Target::File(file) | Target::NamedFile(file)) =
            (look.thread.as_ref(), target)
        {
            let thread = thread.clone();
            icon = icon.drag_preview_label(file.name()).drag_out(move |app: &App| {
                let root = open::root(app, Some(&thread))?;
                let path = crate::paths::join(&root, &file.path);
                t3_files::drag_file(app, &thread, &path)
            });
        }
        if links::change(href).is_some() {
            icon = change_icon(icon, look, href);
        }
        out.push_box_at(*start, slot.keep_with_next(true), icon);
    }
    out
}

// The inline box sits outside the clickable text. Keep one accessible link for both.
fn change_icon(icon: El, look: &Look, href: &str) -> El {
    let (thread, url) = (look.thread.clone(), href.to_owned());
    let (menu_thread, menu_url, key) = (thread.clone(), url.clone(), look.key.clone());
    icon.a11y_hidden()
        .cursor(Cursor::Pointer)
        .help(href)
        .pointer_buttons([rune::PointerButton::Middle])
        .on_press(move |app: &mut App, tx: &mut Tx| open::web(app, tx, thread.as_ref(), None, &url))
        .on_secondary_press(move |app: &mut App, at: PointerPress, tx: &mut Tx| {
            open::link_menu(app, tx, menu_thread.as_ref(), &key, &menu_url, [at.x, at.y]);
        })
}

fn mark(which: Icon, color: Color) -> El {
    t3_ui::icon(which, SIZE).color(color)
}

/// The mark of a code host, else the site's own icon, else a globe.
fn site(look: &Look, url: &str) -> Option<El> {
    let host = links::web_host(url)?;
    if let Some(brand) = links::code_host(host).and_then(t3_ui::host_mark) {
        let tint = brand.tint(look.colors.is_dark()).map_or(look.colors.text, t3_ui::rgb);
        return Some(icon(brand.glyph(), SIZE).color(tint).a11y_hidden());
    }
    Some(match look.media.get(&icon_key(host)) {
        Some(image) => {
            let picture = el().size(SIZE, SIZE).pixels_fit(image.pixels(), SurfaceFit::Fit);
            picture.radius(2.0).a11y_hidden()
        }
        None => mark(Icon::Globe, look.colors.text_muted),
    })
}

fn thumbnail(look: &Rc<Look>, source: &str) -> Option<(InlineBox, El)> {
    let image = look.media.get(&look.picture_key(source))?;
    let [w, h] = image.size()?.map(|side| side.max(1) as f32);
    let scale = (THUMB[0] / w).min(THUMB[1] / h).min(1.0);
    let (w, h) = (w * scale, h * scale);
    let (look, source) = (look.clone(), source.to_owned());
    // It takes the place of the link's words, and with them of what pressing them did.
    let picture = el()
        .size(w, h)
        .pixels(image.pixels())
        .radius(4.0)
        .cursor(Cursor::Pointer)
        .on_press(move |app: &mut App, tx: &mut Tx| open::enlarge(app, tx, &look, &source, ""));
    Some((InlineBox::new(w, h).align(InlineAlign::TextCenter), picture))
}

/// A heading's name in links, as GitHub makes it.
fn slug(heading: &str) -> String {
    let heading = heading.trim().to_lowercase();
    let kept = heading.chars().filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'));
    kept.map(|c| if c == ' ' { '-' } else { c }).collect()
}

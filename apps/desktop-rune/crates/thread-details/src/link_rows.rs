//! The pages agents linked to in the thread, the last one posted first.

use rune::{El, PointerButton, SurfaceFit, Tx, col, el, row, text};
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_ui::{Icon, font, host_icon, motion};

use crate::items::shows;
use crate::links::{self, Link};
use crate::row::{self as rows, lines, more, pressable, section};
use crate::state::{fold, set_shown, shown};
use crate::{issues, pulls};

const PAGE: usize = 4;

/// Without the pull requests and issues that have a row of their own.
fn listed<'a>(app: &'a App, thread: &ThreadRef) -> Vec<&'a Link> {
    let links = links::of(app, thread);
    if links.is_empty() || !shows(app, "branch") {
        return links.iter().collect();
    }
    let mut own_rows = pulls::addresses(app, thread);
    own_rows.extend(issues::addresses(app, thread));
    links.iter().filter(|link| !own_rows.iter().any(|it| is_part_of(&link.url, it))).collect()
}

/// Whether `url` is the page at `address` or one under it, such as its files or a comment.
fn is_part_of(url: &str, address: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let address = address.trim_end_matches('/');
    let is_under = path.get(..address.len()).is_some_and(|it| it.eq_ignore_ascii_case(address));
    is_under && matches!(path.as_bytes().get(address.len()), None | Some(b'/'))
}

pub(crate) fn on_screen<'a>(app: &'a App, thread: &ThreadRef) -> Vec<&'a Link> {
    let mut links = listed(app, thread);
    links.truncate(shown(app, &fold(thread, "links"), PAGE));
    links
}

pub(crate) fn section_of(app: &App, thread: &ThreadRef) -> Option<El> {
    let links = listed(app, thread);
    if links.is_empty() {
        return None;
    }
    let list = fold(thread, "links");
    let count = shown(app, &list, PAGE);
    let hidden = links.len().saturating_sub(count);
    let rows = links.iter().enumerate().map(|(index, link)| {
        motion::expand(format!("link-{}", link.url), index < count, line(app, thread, link))
    });
    let mut body: Vec<El> = rows.collect();
    if links.len() > PAGE {
        let next = if hidden > 0 { count + PAGE } else { PAGE };
        let press = move |app: &mut App, tx: &mut Tx| set_shown(app, tx, &list, next);
        body.push(more(app, "links", hidden == 0, hidden.min(PAGE), press));
    }
    Some(section(app, &t(app, "Links", &[]), Vec::new(), body))
}

fn line(app: &App, thread: &ThreadRef, link: &Link) -> El {
    let c = &app.colors;
    let title = link.title();
    let words = col()
        .min_w(0.0)
        .shrink()
        .grow(1.0)
        .gap(2.0)
        .child(text(title.clone()).font(font::ROW_MEDIUM).color(c.text_prose).truncate())
        .child(text(link.url.clone()).font(font::TINY).color(c.text_muted).truncate());
    let body = row()
        .w_full()
        .px(10.0)
        .py(6.0)
        .gap(10.0)
        .items_center()
        .radius(8.0)
        .help(lines([Some(title.clone()), Some(link.url.clone())]))
        .help_side(rune::Side::Left)
        .child(mark(app, link))
        .child(words);
    let (thread, url) = (thread.clone(), link.url.clone());
    pressable(app, body, format!("{title}, {url}"), move |app: &mut App, tx: &mut Tx| {
        t3_markdown::open_address(app, tx, &thread, &url);
    })
    .role("link")
    .pointer_buttons([PointerButton::Middle])
}

/// The mark of a code host, else the page's own icon, else a globe, as a link in chat has.
fn mark(app: &App, link: &Link) -> El {
    let host = t3_markdown::web_host(&link.url).and_then(t3_markdown::code_host);
    match (host, links::icon(app, link)) {
        (Some(host), _) => host_icon(app, host, 16.0),
        (None, Some(icon)) => {
            el().size(16.0, 16.0).radius(2.0).pixels_fit(icon.pixels(), SurfaceFit::Fit)
        }
        (None, None) => rows::mark(app, Icon::Globe),
    }
    .a11y_hidden()
}

#[cfg(test)]
mod tests {
    use super::is_part_of;

    #[test]
    fn a_pull_request_covers_its_own_pages_only() {
        let pull = "https://github.com/acme/atlas/pull/12";
        for same in ["", "/", "/files", "#discussion_r1", "?w=1"] {
            assert!(is_part_of(&format!("{pull}{same}"), pull), "{same}");
        }
        assert!(is_part_of("https://github.com/Acme/Atlas/pull/12", pull));
        assert!(!is_part_of("https://github.com/acme/atlas/pull/123", pull));
        assert!(!is_part_of("https://github.com/acme/atlas", pull));
    }
}

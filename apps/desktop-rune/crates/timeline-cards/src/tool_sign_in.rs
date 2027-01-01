//! The sign-in a tool waits for: a row on the message box when the agent just added it, or an offer
//! beside the notice.

use rune::{El, Tx, col, row, text};
use t3_composer_layer::{Action, Item as Row, Order};
use t3_core::{App, EnvironmentId, ThreadRef};
use t3_prefs::{server, t, t_in};
use t3_settings_tools as tools;
use t3_store::{Item, NewMessage, Store, SystemNotice};
use t3_ui::{Icon, Toast, font, icon, text_button, toast};

use crate::asks;
use crate::line::{self, Line};
use crate::state::{self, Cards, cards};

/// The agent session a notice came from, and the server it names.
struct Asked<'a> {
    thread: ThreadRef,
    session: &'a str,
    server: &'a str,
}

/// A fork shows notices of the thread it came from, which is where the session is.
fn asked<'a>(thread: &ThreadRef, item: &'a Item, notice: &'a SystemNotice) -> Option<Asked<'a>> {
    let thread =
        ThreadRef { environment: thread.environment.clone(), thread: item.thread_id.clone() };
    let server = notice.mcp_sign_in.as_ref()?["server"].as_str()?;
    Some(Asked { thread, session: item.provider_thread_id.as_deref()?, server })
}

fn is_requested(notice: &SystemNotice) -> bool {
    notice.mcp_sign_in.as_ref().is_some_and(|it| it["requested"] == true)
}

fn is_signed_in(app: &App, asked: &Asked, item: &Item) -> bool {
    tools::signed_in_since(app, &asked.thread, asked.server, item.updated_at)
        || tools::is_tool_signed_in(app, &asked.thread.environment, asked.server)
}

/// The line that stays for a server the agent added. None for any other notice.
pub(crate) fn line(
    app: &App,
    thread: &ThreadRef,
    item: &Item,
    notice: &SystemNotice,
) -> Option<El> {
    let asked = asked(thread, item, notice).filter(|_| is_requested(notice))?;
    let c = &app.colors;
    let environment = thread.environment.clone();
    let key = format!("tool-sign-in-{}", item.id);
    let named = [("server", asked.server.into())];
    let signed_in = is_signed_in(app, &asked, item);
    let label = if signed_in { "Signed in to {server}" } else { "Sign in to {server}" };
    let label = t(app, label, &named);
    let done = signed_in.then(|| icon(Icon::Check, 14.0).color(c.success));
    let words = row()
        .min_w(0.0)
        .gap(6.0)
        .items_center()
        .child(line::words(app, label.clone()))
        .children(done);
    // Put off, or asked for in the thread this one was forked from: it can still be done here.
    let detail = app.get::<Store>().detail(thread);
    let is_asked = || detail.is_some_and(|detail| asks::is_asked(detail, item));
    let later = (!signed_in && !is_asked()).then(|| {
        let words = t(app, "Sign in", &[]);
        text_button(app, format!("{key}-go"), words, begin(&asked)).label(label.clone())
    });
    let line = Line::new(key.clone(), line::mark(app, Icon::Globe), words, label);
    let line = line.end_opt(later).build(app);
    let ask = move |app: &mut App, _: &mut Tx| tools::ask_tool_sign_ins(app, &environment);
    Some(col().key(format!("{key}-row")).w_full().on_mount(ask).child(line))
}

/// The row on the message box. None once the person is signed in.
pub(crate) fn row_of(
    app: &App,
    thread: &ThreadRef,
    item: &Item,
    notice: &SystemNotice,
) -> Option<Row> {
    let asked = asked(thread, item, notice).filter(|_| is_requested(notice))?;
    if is_signed_in(app, &asked, item) {
        return None;
    }
    let key = format!("tool-sign-in-{}", item.id);
    find_out(app, &thread.environment, &key);
    let named = [("server", asked.server.into())];
    let about = match tools::tool_summary(app, &thread.environment, asked.server) {
        Some(place) => t(app, "Opens your browser, for {place}", &[("place", place.into())]),
        None => t(app, "Opens your browser", &[]),
    };
    let waits = state::is_busy(app, &key).then(|| t(app, "Sending...", &[]));
    let (of, busy) = (thread.clone(), key.clone());
    let words = t(app, "I am not signing in to {server} now. Go on without it.", &named);
    let later = Action::new(t(app, "Not now", &[]), move |app, tx| {
        put_off(app, tx, &of, &busy, &words);
    });
    let sign_in = Action::new(t(app, "Sign in", &[]), begin(&asked));
    let title = t(app, "Sign in to {server}", &named);
    let row = Row::new(key, Order::Asks, Icon::Globe, title)
        .detail(about)
        .action(later.no_number().disabled_because(waits.clone()))
        .action(sign_in.main().disabled_because(waits));
    Some(row)
}

/// Asks once whether it is signed in already, as someone may have done it elsewhere.
fn find_out(app: &App, environment: &EnvironmentId, key: &str) {
    let Some(handle) = app.handle.as_ref().filter(|_| !app.get::<Cards>().asked.contains(key))
    else {
        return;
    };
    let (environment, key) = (environment.clone(), key.to_owned());
    handle.update(move |app: &mut App, _| {
        if cards(app).asked.insert(key) {
            tools::ask_tool_sign_ins(app, &environment);
        }
    });
}

/// The server knows no answer to a sign-in, so the agent hears it as a message. That message also
/// puts the row away, on every device.
fn put_off(app: &mut App, tx: &mut Tx, thread: &ThreadRef, key: &str, words: &str) {
    if !state::begin(app, tx, key) {
        return;
    }
    let key = key.to_owned();
    t3_store::send_message(app, tx, thread, NewMessage::text(words), move |app, tx, result| {
        state::end(app, tx, &key);
        if result.is_err() {
            let title = t(app, "Failed to send message.", &[]);
            toast(app, tx, Toast::error(title));
        }
    });
}

/// What goes at the end of a notice that names a server which needs a sign-in.
pub(crate) fn offer(
    app: &App,
    thread: &ThreadRef,
    item: &Item,
    notice: &SystemNotice,
) -> Option<El> {
    let asked = asked(thread, item, notice)?;
    let c = &app.colors;
    let environment = thread.environment.clone();
    let settings = server::settings(app, &environment);
    let own = tools::is_own_tool(app, &environment, asked.server);
    let done = |words: String, color| Some(text(words).font(font::SMALL_MEDIUM).color(color));
    if tools::signed_in_since(app, &asked.thread, asked.server, item.updated_at) {
        return done(t(app, "Signed in", &[]), c.success);
    }
    if !own && settings.disabled_agent_mcp_servers.iter().any(|off| off == asked.server) {
        let context = "an MCP server agents no longer load";
        return done(t_in(app, context, "Turned off", &[]), c.text_muted);
    }
    let key = format!("tool-sign-in-{}", item.id);
    let named = [("server", asked.server.into())];
    let sign_in = text_button(app, format!("{key}-go"), t(app, "Sign in", &[]), begin(&asked))
        .label(t(app, "Sign in to {server}", &named));
    let name = asked.server.to_owned();
    let dismissed = settings.dismissed_mcp_sign_ins.iter().any(|it| it == asked.server);
    // Codex splits names at dots, so its own server with one cannot be turned off.
    let refuse = if !own && !asked.server.contains('.') {
        let label = t_in(app, "stops agents loading an MCP server", "Turn off", &[]);
        let off = move |app: &mut App, tx: &mut Tx| {
            tools::turn_agent_server_off(app, tx, &environment, &name);
        };
        let about = t(app, "Turn off {server} for agents in T3 Code Rune", &named);
        Some(text_button(app, format!("{key}-off"), label, off).label(about))
    } else if !dismissed {
        let stop = move |app: &mut App, tx: &mut Tx| {
            server::update(app, tx, &environment, |settings| {
                settings.dismissed_mcp_sign_ins.push(name.as_str().into());
            });
        };
        let label = t(app, "Don't ask again", &[]);
        let about = t(app, "Don't ask to sign in to {server} again", &named);
        Some(text_button(app, format!("{key}-stop"), label, stop).label(about))
    } else {
        None
    };
    Some(row().gap(12.0).items_center().child(sign_in).children(refuse))
}

fn begin(asked: &Asked) -> impl Fn(&mut App, &mut Tx) + 'static {
    let (thread, session, server) =
        (asked.thread.clone(), asked.session.to_owned(), asked.server.to_owned());
    move |app, tx| tools::sign_in_to_tool(app, tx, &thread, &session, &server)
}

//! The bar above a bot's chat: who it is, what it does now and what can be done with it.

use rune::{Cx, El, Side, Tx, col, el, row, text};
use serde_json::json;
use t3_core::App;
use t3_prefs::{Arg, t, t_in};
use t3_ui::{
    Button, ButtonKind, ButtonSize, Confirm, Icon, Menu, MenuItem, Placement, confirm, font, icon,
    menu, motion,
};

use crate::data::{BotRef, change};
use crate::dialogs;
use crate::model::Bot;
use crate::{copy, events, list, pet_jobs, pets, rules};

pub const HEIGHT: f32 = 52.0;
const UNDO: &str = "bot-undo";

/// The bar on the bots page.
pub fn view(app: &App, cx: &Cx<App>, at: &BotRef, bot: &Bot, details_open: bool) -> El {
    let toggle = Button::icon(Icon::PanelRight, t(app, "Toggle right panel", &[]))
        .key("bot-details")
        .kind(ButtonKind::GhostMuted)
        .size(ButtonSize::Sm)
        .tooltip_side(Side::Bottom)
        .pressed(details_open)
        .on_press(crate::toggle_details)
        .build(app);
    let bar = bar(app, at, bot, Shows::Chat { details_open }, toggle);
    let line = row().w_full().h(HEIGHT).items_center().child(bar);
    t3_sidebar_chrome::fit_bar(app, cx, "bot-header", [16.0, 12.0], line)
}

/// What is under the bar.
#[derive(Clone, Copy, PartialEq)]
pub enum Shows {
    Chat {
        details_open: bool,
    },
    /// Everything the bot did, as a plain thread.
    Work,
}

/// The bar's content. The tabs above have the tools of every chat, so `details` is only for a
/// window without them.
pub fn bar(app: &App, at: &BotRef, bot: &Bot, shows: Shows, details: El) -> El {
    let c = &app.colors;
    // The open details say the same beside it.
    let alone = shows != Shows::Chat { details_open: true };
    let status = copy::status(app, at, &rules::status(app, at, bot));
    let words: Vec<String> = status.into_iter().chain(muted(app, bot)).collect();
    let words = (alone && !words.is_empty()).then(|| {
        col().min_w(0.0).shrink().child(motion::label(words.join(" · "), font::SMALL, c.text_muted))
    });
    let next = |key: &'static str, label: &str| {
        let button = Button::new(t(app, label, &[])).key(key);
        button.kind(ButtonKind::Outline).size(ButtonSize::Sm)
    };
    let resume = bot.paused.then(|| {
        let at = at.clone();
        next("bot-resume", "Resume")
            .disabled(rules::is_offline(app, &at))
            .on_press(move |app: &mut App, _: &mut Tx| set_paused(app, &at, false))
            .build(app)
    });
    let show_chat = (shows == Shows::Work).then(|| {
        let at = at.clone();
        next("show-chat", "Show chat")
            .on_press(move |app: &mut App, tx: &mut Tx| list::go_to(app, tx, at.clone()))
            .build(app)
    });
    row()
        .key("bot-bar")
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(name(app, at, bot, shows))
        .children(words)
        .children(pet_jobs::line(app, at, &bot.pet).filter(|_| alone))
        .children(resume)
        .children(show_chat)
        .child(el().grow(1.0))
        .children((!crate::has_tools_above(app)).then_some(details))
}

pub fn muted(app: &App, bot: &Bot) -> Option<String> {
    bot.muted.then(|| t_in(app, "a bot's notifications are off", "Muted", &[]))
}

/// The bot's name, which opens everything that can be done with it.
fn name(app: &App, at: &BotRef, bot: &Bot, shows: Shows) -> El {
    let c = &app.colors;
    let over = at.clone();
    let state = rules::pet_state(app, at, bot, false);
    let trigger = row()
        // Keeps its room: what the bot does now is cut first when the bar is narrow.
        .max_w(224.0)
        .h(36.0)
        .items_center()
        .gap(8.0)
        .pl(4.0)
        .pr(8.0)
        .radius(8.0)
        .hover_fill(c.hover())
        .role("button")
        .label(bot.name.clone())
        .focusable(true)
        .press_on_return()
        .focus_ring(1.5, -1.5, c.focus)
        .on_hover_change(move |app: &mut App, on, tx: &mut Tx| {
            if on {
                pets::play(app, tx, &over, "greeting");
            }
        })
        .child(pets::of_bot(app, at, &bot.pet, &state, 28.0))
        .child(text(bot.name.clone()).font(font::HEADING).color(c.text).truncate())
        .child(icon(Icon::ChevronDown, 12.0).color(c.text_faint));
    menu(app, "bot-menu", trigger, |menu| actions(app, menu, at, bot, shows))
}

fn actions(app: &App, menu: Menu, at: &BotRef, bot: &Bot, shows: Shows) -> Menu {
    let offline = rules::is_offline(app, at);
    let item = |icon, label: String| MenuItem::new(label).icon(icon);
    let with = |run: fn(&mut App, &mut Tx, &BotRef)| {
        let at = at.clone();
        move |app: &mut App, tx: &mut Tx| run(app, tx, &at)
    };
    let care = |feeding: bool| {
        let (at, pet) = (at.clone(), bot.pet.clone());
        move |app: &mut App, tx: &mut Tx| {
            let motion = pets::care_motion(app, &at, &pet, feeding);
            pets::play(app, tx, &at, motion);
        }
    };
    let pause = match bot.paused {
        true => item(Icon::Play, t(app, "Resume bot", &[])),
        false => item(Icon::Pause, t(app, "Pause bot", &[])),
    };
    let mute = match bot.muted {
        true => item(Icon::Bell, t_in(app, "turns a bot's notifications back on", "Unmute", &[])),
        false => item(Icon::BellOff, t_in(app, "turns a bot's notifications off", "Mute", &[])),
    };
    let (to_pause, paused) = (at.clone(), bot.paused);
    let (to_mute, muted) = (at.clone(), bot.muted);
    let command = |icon, label: &str, command: &'static str| {
        item(icon, t(app, label, &[]))
            .shortcut(t3_prefs::keys::label(app, command).unwrap_or_default())
            .on_select(move |app: &mut App, tx: &mut Tx| {
                app.run_command(command, tx);
            })
    };
    let is_work = shows == Shows::Work;
    let show_work = (!is_work)
        .then(|| item(Icon::ListTree, t(app, "Show work", &[])).on_select(events::show_work));
    let panel = (is_work && !crate::has_tools_above(app))
        .then(|| command(Icon::PanelRight, "Toggle right panel", "rightPanel.toggle"));
    let find = is_work.then(|| command(Icon::TextSearch, "Find in thread", "chat.find"));
    let feed = t_in(app, "give a bot's pet a treat", "Feed", &[]);
    let stroke = t_in(app, "stroke a bot's pet", "Pet", &[]);
    menu.placement(Placement::BottomStart)
        .item(
            pause
                .disabled(offline)
                .on_select(move |app: &mut App, _: &mut Tx| set_paused(app, &to_pause, !paused)),
        )
        .item(
            mute.disabled(offline)
                .on_select(move |app: &mut App, _: &mut Tx| set_muted(app, &to_mute, !muted)),
        )
        .item(
            item(Icon::Settings, t(app, "Bot settings", &[]))
                .disabled(offline)
                .on_select(with(dialogs::settings::open)),
        )
        .separator()
        .maybe(show_work)
        .maybe(panel)
        .maybe(find)
        .item(
            item(Icon::Eraser, t(app, "Clear chat", &[]))
                .disabled(offline)
                .on_select(with(ask_clear)),
        )
        .separator()
        .item(item(Icon::Bone, feed).on_select(care(true)))
        .item(item(Icon::HandHeart, stroke).on_select(care(false)))
        .item(
            item(Icon::PawPrint, t(app, "Teach a motion", &[]))
                .disabled(offline)
                .on_select(with(dialogs::teach::open)),
        )
        .item(item(Icon::Monitor, t(app, "Put on desktop", &[])).on_select(with(|app, tx, at| {
            t3_pets::put_bot_on_desktop(app, tx, &at.environment, &at.bot)
        })))
}

fn set_muted(app: &App, at: &BotRef, muted: bool) {
    let failed = if muted { "Could not mute the bot" } else { "Could not unmute the bot" };
    let undo = at.clone();
    change(app, at, "bots.update", json!({ "muted": muted }), failed, move |app, tx, done| {
        if done && muted {
            let words = t(app, "Muted. It can still ask for your OK.", &[]);
            events::undoable(app, tx, UNDO, words, move |app, _| set_muted(app, &undo, false));
        }
    });
}

fn set_paused(app: &App, at: &BotRef, paused: bool) {
    let failed = if paused { "Could not pause the bot" } else { "Could not resume the bot" };
    let undo = at.clone();
    change(app, at, "bots.setPaused", json!({ "paused": paused }), failed, move |app, tx, done| {
        if done && paused {
            let words = t(app, "Paused. It won't start anything until you resume.", &[]);
            events::undoable(app, tx, UNDO, words, move |app, _| set_paused(app, &undo, false));
        }
    });
}

fn ask_clear(app: &mut App, tx: &mut Tx, at: &BotRef) {
    let Some(bot) = crate::data::bot(app, at) else { return };
    let words = "Clear {name}'s chat? The whole conversation is deleted and it starts fresh. \
                 Its settings, routines, files and memory stay.";
    let question = t(app, words, &[("name", Arg::from(&*bot.name))]);
    // The first sentence asks; the rest says what happens.
    let (title, body) = question.split_once("? ").unwrap_or((&*question, ""));
    let title = if body.is_empty() { title.to_owned() } else { format!("{title}?") };
    let at = at.clone();
    let ask = Confirm::new(title).body(body).action(t(app, "Clear chat", &[])).danger().on_confirm(
        move |app, _| {
            change(app, &at, "bots.clearChat", json!({}), "Could not clear the chat", |_, _, _| {});
        },
    );
    confirm(app, tx, ask);
}

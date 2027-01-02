//! The tabs in a whole window, over the store's fixtures and a stand-in server:
//! `SCENE=many cargo run -p t3-thread-tabs --example thread-tabs-scene -- --settle --snap out.png`.
//! `SCENE` takes any of `few`, `many`, `pinned`, `split`, `pull`, `light`, `closed` (the sidebar) and `cards` (Boring Sidebar off).

use rune::{Cx, El, Tx, col, el, row};
use t3_core::{App, Environment, Route, Slot, ThreadRef, intent};
use t3_settings_appearance::library;
use t3_store::{Store, fixtures};

#[path = "support/pull.rs"]
mod pull;
#[path = "../../model-picker/examples/standin/mod.rs"]
mod standin;

fn main() {
    t3_core::demo::run("Thread tabs", (1280.0, 780.0), setup, view);
}

fn scene(word: &str) -> bool {
    std::env::var("SCENE").is_ok_and(|scene| scene.split(',').any(|it| it == word))
}

fn setup(app: &mut App) {
    let folder = std::env::temp_dir().join(format!("thread-tabs-scene-{}", t3_store::new_id()));
    t3_store::register(app);
    t3_activity::register(app);
    t3_prefs::register_in(app, &folder);
    t3_ui::register(app);
    t3_markdown::register(app);
    t3_sidebar_row::register(app);
    t3_sidebar_chrome::register(app);
    t3_thread_tabs::register(app);
    t3_sidebar::register(app);
    t3_bots::register(app);
    t3_machines::register(app);
    t3_git_actions::register(app);
    t3_branch::register(app);
    t3_header::register(app);
    t3_timeline_work::register(app);
    t3_timeline_user::register(app);
    t3_chat_pages::register(app);
    t3_timeline_cards::register(app);
    t3_timeline::register(app);
    t3_thread_find::register(app);
    t3_composer_menus::register(app);
    t3_model_picker::register(app);
    t3_attachments::register(app);
    t3_queue::register(app);
    t3_requests::register(app);
    t3_composer::register(app);
    t3_thread_details::register(app);
    t3_diff::register(app);
    t3_files::register(app);
    t3_documents::register(app);
    t3_file_preview::register(app);
    t3_preview::register(app);
    t3_device::register(app);
    t3_terminal::register(app);
    t3_right_panel::register(app);
    t3_palette::register(app);
    t3_pr_code::register(app);
    t3_pr_detail::register(app);
    t3_issues::register(app);
    t3_settings_appearance::register(app);
    if scene("light") {
        library::set_mode(app, &mut Tx::default(), library::Mode::Light);
    }
    let fixtures = fixtures::fill(app);
    let environment = fixtures.long.environment.clone();
    pull::seed(app, &environment);
    let client = t3_rpc::Client::connect(&standin::serve(), |_| {}).expect("the server is up");
    let connected = Environment {
        label: "This computer".into(),
        http_base: String::new(),
        access_token: String::new(),
        client,
    };
    app.environments.insert(environment.clone(), connected);
    let handle = app.handle.clone().expect("the demo gives the app a handle");
    handle.update(move |app: &mut App, tx: &mut Tx| {
        t3_prefs::client::update(app, tx, |it| {
            it.boring_sidebar_enabled = !scene("cards");
        });
        app.emit(tx, intent::Connected(environment));
        let threads = app.get::<Store>().threads();
        let mut threads: Vec<_> = threads
            .map(|(environment, it)| ThreadRef {
                environment: environment.clone(),
                thread: it.id.clone(),
            })
            .filter(|thread| *thread != fixtures.long)
            .collect();
        if scene("pinned") {
            for thread in threads.drain(..2) {
                app.emit(tx, intent::Navigate(Route::Thread(thread)));
                app.run_command("tabs.pin", tx);
            }
        }
        let long = fixtures.long.clone();
        app.emit(tx, intent::Navigate(Route::Thread(fixtures.long)));
        if scene("closed") {
            t3_sidebar_chrome::toggle(app, tx);
        }
        if scene("split") {
            app.emit(tx, t3_sidebar_row::OpenBeside(threads.remove(0)));
        }
        if scene("pull") {
            open_pull(app, tx, &long);
        }
        let more = if scene("many") { threads.len() } else { 3 * usize::from(scene("few")) };
        for thread in threads.into_iter().take(more) {
            app.emit(tx, t3_sidebar_row::OpenBehind(thread));
        }
    });
}

fn open_pull(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let environment = thread.environment.clone();
    let panel = intent::Panel::PullRequest { environment, url: pull::URL.into() };
    app.emit(tx, intent::OpenPanel { thread: thread.clone(), panel });
}

fn view(app: &App, cx: &mut Cx<App>) -> El {
    library::themed(app, cx, |cx| {
        let slot = |slot: Slot, cx: &mut Cx<App>| app.slot(&slot, cx).unwrap_or_else(el);
        let sidebar = slot(Slot::Sidebar, cx);
        let thread = col()
            .key("thread")
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .children(t3_thread_tabs::header(app, cx))
            .child(col().w_full().grow(1.0).min_h(0.0).child(slot(Slot::Timeline, cx)))
            .child(slot(Slot::Composer, cx));
        let thread = t3_right_panel::with_chat(app, cx, thread);
        let page = t3_thread_tabs::page(app, cx, thread);
        let main = col().key("main").grow(1.0).min_w(0.0).h_full();
        let main = main.children(t3_thread_tabs::strip(app, cx)).child(page);
        row().w_full().h_full().fill(t3_sidebar_chrome::ground(app)).child(sidebar).child(main)
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use rune::{AppSpec, Env, Key, KeyEvent, Mods, Runtime};
    use t3_core::{ChatPane, Split};

    /// The scene once the stand-in, which answers on a socket of its own, has listed providers.
    fn start() -> Runtime<App> {
        start_at((1440.0, 860.0))
    }

    fn start_at(size: (f32, f32)) -> Runtime<App> {
        start_with(size, setup)
    }

    fn start_with(size: (f32, f32), init: fn(&mut App)) -> Runtime<App> {
        let window = |app: &App, cx: &mut Cx<App>| {
            let page = view(app, cx);
            app.compose(page, cx)
        };
        let scene = rune::App::new(AppSpec::new("Tabs", size, App::default, window))
            .on_key_capture(|app: &mut App, key: &KeyEvent, tx: &mut Tx| {
                app.on_key.is_some_and(|f| f(app, key, tx))
            });
        let handle = scene.handle();
        let mut rt = scene.headless_runtime(size, Env::default());
        rt.state.handle = Some(handle);
        init(&mut rt.state);
        let started = std::time::Instant::now();
        while rt.state.route == Route::Home
            || t3_model_picker::choice(&rt.state, &open(&rt)).blocked.is_some()
        {
            assert!(started.elapsed().as_secs() < 20, "the stand-in lists its providers");
            std::thread::sleep(std::time::Duration::from_millis(5));
            rt.frame(0.016);
        }
        rt
    }

    fn open(rt: &Runtime<App>) -> ThreadRef {
        t3_composer::current(&rt.state).expect("a thread is on screen")
    }

    fn command(rt: &mut Runtime<App>, id: &'static str) {
        rt.update(|app, tx| assert!(app.run_command(id, tx)));
        // The other half takes its place once it is on screen.
        (0..10).for_each(|_| _ = rt.frame(0.016));
        rt.settle_all();
    }

    #[test]
    fn a_custom_effort_shortcut_leaves_the_search_field_alone() {
        let mut rt = start();
        rt.set_key_platform(rune::KeyPlatform::Mac);
        let shortcut = KeyEvent {
            key: Key::Command('.'),
            mods: Mods { cmd: true, shift: true, ..Mods::NONE },
        };
        rt.update(|app, tx| {
            assert_eq!(
                t3_prefs::keys::command_for(app, &shortcut, tx).as_deref(),
                Some("composer.increaseEffort")
            );
        });
        command(&mut rt, "modelPicker.toggle");
        rt.update(|app, tx| {
            assert!(tx.text_focused());
            assert_eq!(t3_prefs::keys::command_for(app, &shortcut, tx), None);
        });
    }

    fn tab(thread: &ThreadRef) -> String {
        format!("thread-tab-{}-{}-trigger", thread.environment, thread.thread)
    }

    fn place(rt: &Runtime<App>, key: &str) -> [f32; 4] {
        let found = rt.elements().into_iter().find(|it| it.key.as_deref() == Some(key));
        found.expect("it is on screen").rect
    }

    fn tap(rt: &mut Runtime<App>, key: Key) {
        let event = KeyEvent { key, mods: Mods::NONE };
        rt.key(event.clone());
        rt.key_up(event);
        // What it changed is on screen from the next frame.
        rt.frame(0.016);
    }

    /// Opens the menu of the tab on screen and types into it.
    fn search(rt: &mut Runtime<App>, words: &str) {
        let tab = tab(&open(rt));
        // Two clicks at once would be a double click.
        (0..40).for_each(|_| _ = rt.frame(0.016));
        rt.click(&tab);
        // The field takes the keyboard once it is on screen.
        (0..10).for_each(|_| _ = rt.frame(0.016));
        rt.settle_all();
        assert!(t3_ui::is_open(&rt.state, MENU));
        rt.update(|_, tx| assert!(tx.focus_within("thread-tab-menu-popover")));
        for letter in words.chars() {
            tap(rt, Key::Text(letter.to_string()));
        }
        rt.settle_all();
    }

    fn choose(rt: &mut Runtime<App>, words: &str) {
        search(rt, words);
        tap(rt, Key::Enter);
        (0..10).for_each(|_| _ = rt.frame(0.016));
        rt.settle_all();
        assert!(!t3_ui::is_open(&rt.state, MENU));
    }

    const MENU: &str = "thread-tab-menu";

    #[test]
    fn a_tab_keeps_its_width_while_its_first_message_is_typed() {
        let mut rt = start();
        rt.click("thread-tab-new");
        rt.settle_all();
        let new = open(&rt);
        let width = |rt: &Runtime<App>| place(rt, &tab(&new))[2];
        let before = width(&rt);
        let long = "Let's figure out something, right now clicking a tab does more than it should";
        rt.update(|app, tx| t3_composer::set_text(app, tx, &new, long));
        rt.settle_all();
        assert_eq!(width(&rt), before);
    }

    #[test]
    fn a_tab_pinned_from_its_menu_is_small_and_has_no_close_button() {
        let mut rt = start();
        let tab = tab(&open(&rt));
        let close = tab.replace("-trigger", "-close");
        assert!(rt.find(&close).is_some());
        let before = place(&rt, &tab)[2];
        choose(&mut rt, "pin tab");
        assert!(rt.find(&close).is_none());
        assert!(place(&rt, &tab)[2] < before);
    }

    #[test]
    fn a_menu_opens_what_is_in_it_and_goes_back() {
        let mut rt = start();
        search(&mut rt, "copy other");
        tap(&mut rt, Key::Enter);
        rt.settle_all();
        assert!(t3_ui::is_open(&rt.state, MENU));
        // It holds three things to copy, and the list around it many more.
        let is_long = |rt: &Runtime<App>| rt.find("action-5").is_some();
        assert!(rt.find("thread-tab-menu-back").is_some() && !is_long(&rt));
        tap(&mut rt, Key::Backspace);
        rt.settle_all();
        assert!(is_long(&rt));
        tap(&mut rt, Key::Escape);
        rt.settle_all();
        assert!(!t3_ui::is_open(&rt.state, MENU));
    }

    fn frames(rt: &mut Runtime<App>) {
        (0..10).for_each(|_| _ = rt.frame(0.016));
        rt.settle_all();
    }

    fn pane(rt: &Runtime<App>, thread: &ThreadRef) -> [f32; 4] {
        place(rt, &format!("pane-{}-{}", thread.environment, thread.thread))
    }

    fn close_shortcut(rt: &mut Runtime<App>) {
        rt.set_key_platform(rune::KeyPlatform::Mac);
        let mods = Mods { cmd: true, ..Mods::NONE };
        let key = KeyEvent { key: Key::Command('w'), mods };
        rt.key(key.clone());
        rt.key_up(key);
        frames(rt);
    }

    #[test]
    fn closing_a_pr_goes_back_to_the_same_composer_even_in_a_split() {
        let mut rt = start();
        let left = open(&rt);
        command(&mut rt, "tabs.split");
        let right = open(&rt);
        tap(&mut rt, Key::Text("draft".into()));
        tap(&mut rt, Key::Left);
        rt.update(|app, tx| open_pull(app, tx, &left));
        frames(&mut rt);
        close_shortcut(&mut rt);
        assert_eq!(open(&rt), right);
        assert_eq!(Split::thread(&rt.state), Some(&left));
        assert!(rt.find("right-panel").is_none());
        assert!(!t3_right_panel::has_focus(&rt.state));
        rt.update(|_, tx| assert!(tx.text_focused()));
        tap(&mut rt, Key::Text("!".into()));
        assert_eq!(t3_composer::text(&rt.state, &right), "draf!t");
    }

    #[test]
    fn a_question_in_the_opening_thread_does_not_take_focus_from_its_pr() {
        let mut rt = start();
        let here = ThreadRef { thread: "asking".into(), ..open(&rt) };
        rt.update(|app, tx| {
            app.emit(tx, intent::Navigate(Route::Thread(here.clone())));
            open_pull(app, tx, &here);
        });
        frames(&mut rt);
        assert!(t3_prefs::keys::label(&rt.state, "rightPanel.close").is_some());
        close_shortcut(&mut rt);
        assert_eq!(open(&rt), here);
        assert!(rt.find("right-panel").is_none());

        command(&mut rt, "rightPanel.toggle");
        close_shortcut(&mut rt);
        assert!(rt.find("right-panel").is_none());
        assert_eq!(open(&rt), here);
    }

    #[test]
    fn clicking_the_pr_body_then_closing_stays_in_the_panel_until_its_last_tab() {
        let mut rt = start();
        let here = open(&rt);
        command(&mut rt, "rightPanel.toggle");
        rt.click("panel-open-F");
        frames(&mut rt);
        assert!(t3_right_panel::has_focus(&rt.state));
        rt.update(|app, tx| open_pull(app, tx, &here));
        frames(&mut rt);
        rt.update(|app, tx| t3_composer::focus(app, tx, &here));
        frames(&mut rt);
        assert!(!t3_right_panel::has_focus(&rt.state));
        let [x, y, w, h] = place(&rt, "right-panel");
        rt.pointer_down(x + w / 2.0, y + h * 0.7);
        rt.pointer_up(x + w / 2.0, y + h * 0.7);
        frames(&mut rt);
        close_shortcut(&mut rt);
        assert_eq!(open(&rt), here);
        assert!(rt.find("panel-tab-files").is_some());
        assert!(t3_right_panel::has_focus(&rt.state));
        close_shortcut(&mut rt);
        assert!(rt.find("right-panel").is_none());
        assert_eq!(open(&rt), here);
    }

    fn cycle(rt: &mut Runtime<App>, letter: char) {
        rt.set_key_platform(rune::KeyPlatform::Mac);
        let mods = Mods { ctrl: true, ..Mods::NONE };
        let event = KeyEvent { key: Key::Command(letter), mods };
        rt.key(event.clone());
        rt.key_up(event);
        frames(rt);
    }

    #[test]
    fn cycling_back_from_a_pr_focuses_the_waiting_question_and_preserves_the_split() {
        let mut rt = start();
        let left = open(&rt);
        let right = ThreadRef { thread: "asking".into(), ..left.clone() };
        rt.update(|app, tx| {
            t3_prefs::client::update(app, tx, |it| it.boring_sidebar_enabled = false);
            app.emit(tx, t3_sidebar_row::OpenBeside(right.clone()));
        });
        frames(&mut rt);
        assert!(!t3_prefs::client::settings(&rt.state).boring_sidebar_enabled);
        rt.update(|app, tx| open_pull(app, tx, &right));
        frames(&mut rt);
        cycle(&mut rt, 'h');
        let reply = t3_requests::reply_key(&rt.state, &right);
        rt.update(|_, tx| assert_eq!(tx.focused(), reply.as_deref()));
        cycle(&mut rt, 'h');
        assert_eq!(open(&rt), left);
        assert_eq!(Split::thread(&rt.state), Some(&right));
        for (thread, side) in [(&left, "split-left"), (&right, "split-right")] {
            let row = t3_sidebar_row::row_key(thread);
            assert!(
                rt.elements()
                    .iter()
                    .any(|el| { el.path.contains(&row) && el.key.as_deref() == Some(side) }),
                "missing {side} in {row}"
            );
        }
    }

    fn f6(rt: &mut Runtime<App>, shift: bool) {
        let event = KeyEvent { key: Key::Function(6), mods: Mods { shift, ..Mods::NONE } };
        rt.key(event.clone());
        rt.key_up(event);
        frames(rt);
    }

    #[test]
    fn workspace_keys_also_work_with_the_primary_modifier() {
        let mut rt = start();
        let here = open(&rt);
        rt.set_key_platform(rune::KeyPlatform::Mac);
        rt.update(|app, tx| t3_composer::focus(app, tx, &here));
        frames(&mut rt);
        let event =
            KeyEvent { key: Key::Function(6), mods: Mods { cmd: true, shift: true, ..Mods::NONE } };
        rt.key(event.clone());
        rt.key_up(event);
        frames(&mut rt);
        let timeline = t3_timeline::viewport_key(&here);
        rt.update(|_, tx| assert_eq!(tx.focused(), Some(timeline.as_str())));
    }

    #[test]
    fn workspace_keys_skip_chats_behind_a_maximized_panel() {
        let mut rt = start();
        let here = open(&rt);
        let row = t3_sidebar_row::row_key(&here);
        for split in [false, true] {
            if split {
                command(&mut rt, "tabs.split");
            }
            rt.update(|app, tx| open_pull(app, tx, &here));
            frames(&mut rt);
            command(&mut rt, "rightPanel.toggleMaximized");
            rt.update(|_, tx| tx.focus(row.clone(), true));
            frames(&mut rt);
            f6(&mut rt, false);
            assert!(t3_right_panel::has_focus(&rt.state), "split = {split}");
            f6(&mut rt, true);
            rt.update(|_, tx| assert_eq!(tx.focused(), Some(row.as_str())));
            command(&mut rt, "rightPanel.toggleMaximized");
            command(&mut rt, "rightPanel.toggle");
        }
    }

    #[test]
    fn workspace_keys_wrap_and_restore_the_control_in_each_area() {
        let mut rt = start();
        let here = open(&rt);
        let timeline = t3_timeline::viewport_key(&here);
        let row = t3_sidebar_row::row_key(&here);
        rt.update(|_, tx| tx.focus(row.clone(), true));
        frames(&mut rt);
        rt.update(|_, tx| assert_eq!(tx.focused(), Some(row.as_str())));
        f6(&mut rt, false);
        rt.update(|_, tx| assert_eq!(tx.focused(), Some(timeline.as_str())));
        f6(&mut rt, false);
        rt.update(|_, tx| assert!(tx.text_focused()));
        f6(&mut rt, false);
        rt.update(|_, tx| assert_eq!(tx.focused(), Some(row.as_str())));
        command(&mut rt, "workspace.focusPrevious");
        rt.update(|_, tx| assert!(tx.text_focused()));
        rt.update(|app, tx| open_pull(app, tx, &here));
        frames(&mut rt);
        f6(&mut rt, true);
        rt.update(|_, tx| assert!(tx.text_focused()));
        f6(&mut rt, false);
        assert!(t3_right_panel::has_focus(&rt.state));
    }

    #[test]
    fn workspace_keys_skip_a_hidden_sidebar_and_leave_the_palette() {
        let mut rt = start_at((1050.0, 820.0));
        let here = open(&rt);
        let timeline = t3_timeline::viewport_key(&here);
        rt.update(|app, tx| {
            t3_sidebar_chrome::toggle(app, tx);
            t3_composer::focus(app, tx, &here);
        });
        frames(&mut rt);
        f6(&mut rt, false);
        rt.update(|_, tx| assert_eq!(tx.focused(), Some(timeline.as_str())));
        rt.update(|app, tx| t3_palette::open_search(app, tx, ">Focus Next Workspace Area"));
        frames(&mut rt);
        tap(&mut rt, Key::Enter);
        frames(&mut rt);
        assert!(!t3_palette::is_open(&rt.state));
        rt.update(|_, tx| assert!(tx.text_focused(), "{:?}", tx.focused_path()));
    }

    #[test]
    fn the_chat_and_panel_cycle_without_a_split() {
        let mut rt = start();
        let here = open(&rt);
        tap(&mut rt, Key::Text("draft".into()));
        tap(&mut rt, Key::Left);
        rt.update(|app, tx| open_pull(app, tx, &here));
        frames(&mut rt);
        for letter in ['l', 'h'] {
            cycle(&mut rt, letter);
            rt.update(|_, tx| assert!(tx.text_focused()));
            cycle(&mut rt, letter);
            assert!(t3_right_panel::has_focus(&rt.state));
        }
        cycle(&mut rt, 'l');
        tap(&mut rt, Key::Text("!".into()));
        assert_eq!(t3_composer::text(&rt.state, &here), "draf!t");
        cycle(&mut rt, 'l');
        close_shortcut(&mut rt);
        assert_eq!(open(&rt), here);
        assert!(rt.find("right-panel").is_none());
    }

    #[test]
    fn a_pull_request_docks_beside_both_halves_and_stays_while_either_is_used() {
        let mut rt = start();
        let left = open(&rt);
        command(&mut rt, "tabs.split");
        let right = open(&rt);
        frames(&mut rt);
        let before = pane(&rt, &right);
        // From the half that is not the page's own, as a link pressed in it is.
        rt.update(|app, tx| open_pull(app, tx, &left));
        frames(&mut rt);
        let [a, b, panel] = [pane(&rt, &left), pane(&rt, &right), place(&rt, "right-panel")];
        assert!(a[0] + a[2] < b[0] && b[0] + b[2] < panel[0], "{a:?} {b:?} {panel:?}");
        assert!(a[2] >= 320.0 && b[2] >= 320.0 && panel[2] >= 360.0);
        assert!(rt.find("right-panel-dialog-dialog").is_none());

        for (letter, order) in [('l', [&left, &right]), ('h', [&right, &left])] {
            for thread in order {
                cycle(&mut rt, letter);
                assert_eq!(open(&rt), *thread);
                rt.update(|_, tx| assert!(tx.text_focused()));
                assert_eq!(place(&rt, "right-panel"), panel);
            }
            cycle(&mut rt, letter);
            assert!(t3_right_panel::has_focus(&rt.state));
        }
        cycle(&mut rt, 'h');
        assert_eq!(open(&rt), right);
        // The keys for the panel work from the half that did not open it.
        command(&mut rt, "rightPanel.toggle");
        assert!(rt.find("right-panel").is_none());
        assert_eq!(pane(&rt, &right), before);
    }

    #[test]
    fn a_pull_request_opens_over_the_page_when_three_would_not_fit() {
        let mut rt = start_at((1180.0, 760.0));
        let left = open(&rt);
        command(&mut rt, "tabs.split");
        let right = open(&rt);
        frames(&mut rt);
        let before = [pane(&rt, &left), pane(&rt, &right)];
        rt.update(|app, tx| open_pull(app, tx, &left));
        frames(&mut rt);
        assert!(rt.find("right-panel-dialog-dialog").is_some());
        // It covers the button in the bar.
        assert!(rt.find("panel-rightPanel.toggle").is_some());
        cycle(&mut rt, 'l');
        assert!(t3_right_panel::has_focus(&rt.state));
        assert_eq!(open(&rt), right);
        assert_eq!([pane(&rt, &left), pane(&rt, &right)], before);
        rt.click(&format!("panel-tab-close-pull:{}:{}", left.environment, pull::URL));
        frames(&mut rt);
        assert!(rt.find("right-panel-dialog-dialog").is_none());
        assert_eq!(open(&rt), right);
        assert_eq!(Split::thread(&rt.state), Some(&left));
    }

    #[test]
    fn the_panel_is_closed_by_the_button_that_opened_it_and_slides_out() {
        const BUTTON: &str = "rightPanel.toggle";
        // The live timeline's clock can request an instant redraw on the same frame as
        // the click. Keep it out of the scene and split two drafts instead.
        let mut rt = start_with((1440.0, 860.0), |app| {
            app.fill(Slot::Timeline, |_, _| el());
            setup(app);
        });
        command(&mut rt, "tabs.new");
        for split in [false, true] {
            if split {
                command(&mut rt, "tabs.split");
            }
            frames(&mut rt);
            let button = place(&rt, BUTTON);
            rt.click(BUTTON);
            frames(&mut rt);
            assert_eq!(place(&rt, BUTTON), button);
            // The panel has no second one.
            assert!(rt.find("panel-rightPanel.toggle").is_none());
            // Two clicks at once would be a double click.
            (0..40).for_each(|_| _ = rt.frame(0.016));
            let panel = place(&rt, "right-panel");
            rt.click(BUTTON);
            (0..4).for_each(|_| _ = rt.frame(0.016));
            assert_eq!(place(&rt, BUTTON), button);
            let leaving =
                rt.elements().into_iter().find(|it| it.key.as_deref() == Some("right-panel"));
            let left = leaving.expect("it is on its way out").rect[0];
            assert!(panel[0] < left && left < panel[0] + panel[2], "{panel:?} {left}");
            frames(&mut rt);
            assert!(rt.find("right-panel").is_none());
        }
    }

    #[test]
    fn a_threads_tools_appear_where_they_stay() {
        const DETAILS: &str = "threadPanel.toggle";
        // The live timeline's clock can turn the change into one without motion.
        let mut rt = start_with((1440.0, 860.0), |app| {
            app.fill(Slot::Timeline, |_, _| el());
            setup(app);
        });
        let thread = open(&rt);
        command(&mut rt, "tabs.new");
        frames(&mut rt);
        assert!(rt.find(DETAILS).is_none());
        rt.click(&tab(&thread));
        let mut shown = Vec::new();
        for _ in 0..40 {
            rt.frame(0.016);
            shown.extend(rt.presented(DETAILS).map(|(rect, _)| rect[0]));
        }
        let rest = *shown.last().expect("a thread has tools");
        assert!(shown.iter().all(|x| (x - rest).abs() < 8.0), "{shown:?}");
    }

    #[test]
    fn the_halves_share_one_panel() {
        let mut rt = start();
        let left = open(&rt);
        command(&mut rt, "tabs.split");
        let right = open(&rt);
        rt.update(|app, tx| t3_right_panel::toggle(app, tx, &left));
        frames(&mut rt);
        assert!(t3_right_panel::is_open(&rt.state, &left));
        rt.update(|app, tx| t3_right_panel::toggle(app, tx, &right));
        frames(&mut rt);
        assert!(t3_right_panel::is_open(&rt.state, &right));
        assert!(!t3_right_panel::is_open(&rt.state, &left));
        // Closing it uncovers nothing.
        command(&mut rt, "rightPanel.toggle");
        assert!(rt.find("right-panel").is_none());
    }

    /// Takes hold of a thread in the sidebar and moves it to each point in turn.
    fn carry(rt: &mut Runtime<App>, thread: &ThreadRef, to: &[[f32; 2]]) {
        let [x, y, _, height] = place(rt, &t3_sidebar_row::row_key(thread));
        let (x, y) = (x + 60.0, y + height / 2.0);
        rt.pointer_down(x, y);
        rt.pointer_move(x + 10.0, y);
        for [x, y] in to {
            rt.pointer_move(*x, *y);
            frames(rt);
        }
    }

    fn let_go(rt: &mut Runtime<App>, [x, y]: [f32; 2]) {
        rt.pointer_up(x, y);
        frames(rt);
    }

    fn others(rt: &Runtime<App>) -> Vec<ThreadRef> {
        let here = open(rt);
        t3_sidebar::listed_threads(&rt.state).into_iter().filter(|it| *it != here).collect()
    }

    const LEFT: [f32; 2] = [400.0, 400.0];
    const RIGHT: [f32; 2] = [1200.0, 400.0];

    #[test]
    fn dragging_from_the_page_onto_the_editor_gives_the_thread_to_the_draft() {
        let mut rt = start();
        frames(&mut rt);
        let first = open(&rt);
        let second = others(&rt)[0].clone();
        let [x, y, w, h] = place(&rt, "composer");
        let editor = [x + w / 2.0, y + h / 2.0];
        carry(&mut rt, &second, &[RIGHT, editor]);
        assert!(rt.find("split-target").is_none());
        assert!(rt.find("drop-context").is_some());
        let_go(&mut rt, editor);
        assert!(rt.find("drop-context").is_none());
        assert_eq!(open(&rt), first);
        assert!(Split::thread(&rt.state).is_none());
        let draft = t3_composer::text(&rt.state, &first);
        assert!(draft.contains("t3-context://v1/thread/"), "{draft}");
    }

    #[test]
    fn a_thread_dragged_from_the_sidebar_opens_in_the_half_it_is_dropped_on() {
        let mut rt = start();
        frames(&mut rt);
        let first = open(&rt);
        let [second, third] = [0, 1].map(|at| others(&rt)[at].clone());
        let listed = t3_sidebar::listed_threads(&rt.state);

        carry(&mut rt, &second, &[LEFT, RIGHT]);
        assert!(place(&rt, "split-target")[0] > 800.0);
        let_go(&mut rt, RIGHT);
        assert!(rt.find("split-target").is_none());
        assert!(pane(&rt, &first)[0] < pane(&rt, &second)[0]);
        assert_eq!(open(&rt), second);

        // It takes the place of the half it is dropped on.
        carry(&mut rt, &third, &[LEFT]);
        let_go(&mut rt, LEFT);
        assert_eq!(open(&rt), third);
        assert!(pane(&rt, &third)[0] < pane(&rt, &second)[0]);
        // The same with the keyboard in the half it is dropped on.
        carry(&mut rt, &first, &[LEFT]);
        let_go(&mut rt, LEFT);
        assert_eq!(open(&rt), first);
        assert!(pane(&rt, &first)[0] < pane(&rt, &second)[0]);
        // One that is there already changes sides.
        carry(&mut rt, &first, &[RIGHT]);
        let_go(&mut rt, RIGHT);
        assert!(pane(&rt, &second)[0] < pane(&rt, &first)[0]);
        // Nothing was moved in the list on the way.
        assert_eq!(t3_sidebar::listed_threads(&rt.state), listed);
    }

    #[test]
    fn the_half_a_thread_is_over_ends_at_the_divider_and_at_the_panel() {
        let mut rt = start_at((1800.0, 860.0));
        frames(&mut rt);
        let left = open(&rt);
        let [right, thread] = [0, 1].map(|at| others(&rt)[at].clone());
        rt.update(|app, tx| {
            app.emit(tx, t3_sidebar_row::OpenBeside(right.clone()));
            open_pull(app, tx, &left);
        });
        frames(&mut rt);
        let edge = place(&rt, "split-edge");
        let (x, y) = (edge[0] + edge[2] / 2.0, edge[1] + 300.0);
        rt.pointer_down(x, y);
        rt.pointer_move(x + 60.0, y);
        rt.pointer_move(x + 120.0, y);
        rt.pointer_up(x + 120.0, y);
        frames(&mut rt);
        let ([start, _, width, _], panel) = (pane(&rt, &left), place(&rt, "right-panel"));
        assert!(width > pane(&rt, &right)[2] + 100.0);

        // Past the middle of the two, and still over the left one.
        carry(&mut rt, &thread, &[[start + width - 20.0, y]]);
        assert_eq!(place(&rt, "split-target")[0], start);
        rt.pointer_move(panel[0] + 100.0, y);
        frames(&mut rt);
        assert!(rt.find("split-target").is_none());
        let_go(&mut rt, [panel[0] + 100.0, y]);
        assert!(Split::thread(&rt.state).is_some());
        assert!(rt.find(&tab(&thread)).is_none());
    }

    #[test]
    fn a_thread_taken_back_to_the_sidebar_or_given_up_splits_nothing() {
        let mut rt = start();
        frames(&mut rt);
        let here = open(&rt);
        let thread = others(&rt)[0].clone();
        let [x, y, ..] = place(&rt, &t3_sidebar_row::row_key(&thread));
        carry(&mut rt, &thread, &[RIGHT, [x + 60.0, y + 10.0]]);
        assert!(rt.find("split-target").is_none());
        let_go(&mut rt, [x + 60.0, y + 10.0]);
        assert_eq!((open(&rt), Split::thread(&rt.state)), (here.clone(), None));

        carry(&mut rt, &thread, &[RIGHT]);
        assert!(rt.find("split-target").is_some());
        tap(&mut rt, Key::Escape);
        frames(&mut rt);
        assert!(rt.find("split-target").is_none());
        let_go(&mut rt, RIGHT);
        assert_eq!((open(&rt), Split::thread(&rt.state)), (here, None));
    }

    #[test]
    fn clicking_a_message_or_empty_space_activates_that_half() {
        let mut rt = start();
        let left = open(&rt);
        command(&mut rt, "tabs.split");
        let right = open(&rt);

        let [x, y, ..] = place(&rt, "markdown-long-item-257");
        // Selecting text should leave the conversation in place for copying.
        rt.pointer_down(x + 70.0, y + 10.0);
        rt.pointer_move(x + 180.0, y + 10.0);
        rt.pointer_up(x + 180.0, y + 10.0);
        frames(&mut rt);
        assert!(rt.selected_text().is_some_and(|text| !text.is_empty()));
        assert_eq!(open(&rt), right);

        let [rx, ry, w, h] = pane(&rt, &right);
        for (thread, px, py, word) in
            [(&left, x + 20.0, y + 10.0, "left"), (&right, rx + w / 2.0, ry + h / 3.0, "right")]
        {
            rt.pointer_down(px, py);
            rt.pointer_up(px, py);
            frames(&mut rt);
            assert_eq!(&open(&rt), thread);
            rt.frame(0.5); // Let the border finish changing color.
            let key = format!("pane-{}-{}", thread.environment, thread.thread);
            let card = rt.elements().into_iter().find(|it| it.key.as_ref() == Some(&key)).unwrap();
            assert_eq!(card.border_color, Some(rt.state.colors.accent));
            tap(&mut rt, Key::Text(word.into()));
            assert_eq!(t3_composer::text(&rt.state, thread), word);
        }
    }

    #[test]
    fn a_half_is_gone_to_by_its_message_box_or_tab() {
        let mut rt = start();
        let thread = open(&rt);
        command(&mut rt, "tabs.split");
        let new = open(&rt);
        assert_ne!(new, thread);
        rt.update(|app, tx| t3_composer::focus(app, tx, &thread));
        (0..10).for_each(|_| _ = rt.frame(0.016));
        rt.settle_all();
        assert_eq!(open(&rt), thread);
        assert_eq!(Split::thread(&rt.state), Some(&new));
        rt.update(|_, tx| assert!(tx.text_focused()));

        rt.click(&tab(&new));
        (0..10).for_each(|_| _ = rt.frame(0.016));
        rt.settle_all();
        assert_eq!(open(&rt), new);
        assert_eq!(Split::thread(&rt.state), Some(&thread));
    }

    /// The rows of a thread and all they hold, with how far down each is and how much of it shows.
    /// Not how wide, as the time of a running command changes its width.
    fn drawn(rt: &Runtime<App>, thread: &ThreadRef) -> HashMap<String, (f32, f32)> {
        let pane = format!("/pane-{}-{}/", thread.environment, thread.thread);
        let all = rt.elements();
        let own: HashMap<&str, f32> = all.iter().map(|it| (&*it.path, it.opacity)).collect();
        // Each tells only its own, and what holds it can hide it.
        let shows = |path: &str| {
            let parents = path.match_indices('/').filter_map(|(end, _)| own.get(&path[..end]));
            parents.product::<f32>() * own[path]
        };
        // The mark of a reply that stopped growing can come up while the test looks.
        let inside = all.iter().filter(|it| {
            it.path.contains(&pane)
                && it.path.contains("timeline-rows/")
                && !it.path.contains("/stalled")
        });
        inside.map(|it| (it.path.clone(), (it.rect[1], shows(&it.path)))).collect()
    }

    fn go_to_asking(rt: &mut Runtime<App>) -> ThreadRef {
        let asking = ThreadRef { thread: "asking".into(), ..open(rt) };
        let route = Route::Thread(asking.clone());
        rt.update(|app, tx| app.emit(tx, intent::Navigate(route)));
        (0..10).for_each(|_| _ = rt.frame(0.016));
        rt.settle_all();
        asking
    }

    #[test]
    fn an_opened_thread_is_there_whole_and_moves_only_after_that() {
        let mut rt = start_at((1440.0, 1300.0));
        let long = open(&rt);
        let before = go_to_asking(&mut rt);
        assert!(!drawn(&rt, &before).is_empty());

        rt.click(&tab(&long));
        rt.frame(0.016);
        let first = drawn(&rt, &long);
        assert!(first.keys().any(|path| path.ends_with("/row:long-item-262")));
        assert!(drawn(&rt, &before).is_empty(), "the thread before it is gone");
        for _ in 0..30 {
            rt.frame(0.016);
            let now = drawn(&rt, &long);
            let moved = first.iter().find(|(path, place)| now.get(*path) != Some(place));
            assert_eq!(moved.map(|(path, place)| (path, place, now.get(path))), None);
        }

        rt.click("fold:turn-fold:run-43");
        rt.frame(0.016);
        let rises = |(path, (_, shown)): (&String, &(f32, f32))| {
            !first.contains_key(path) && (0.01..0.9).contains(shown)
        };
        assert!(drawn(&rt, &long).iter().any(rises), "what the person opens in it still moves");
    }

    #[test]
    fn an_opened_thread_waits_a_moment_for_a_picture_only_its_rows_know_of() {
        let mut rt = start_at((1440.0, 1300.0));
        let long = open(&rt);
        go_to_asking(&mut rt);
        // It takes the request and never answers.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let picture = format!("\n\n![Memory](http://{}/a.png)\n\n", server.local_addr().unwrap());
        rt.update(|app, tx| fixtures::stream_text(app, tx, &long, &picture));
        rt.frame(0.016);

        let opened = std::time::SystemTime::now();
        rt.set_wall_time(opened);
        let shown = |rt: &Runtime<App>| drawn(rt, &long).values().any(|(_, shown)| *shown > 0.0);
        rt.click(&tab(&long));
        rt.frame(0.016);
        assert!(!drawn(&rt, &long).is_empty());
        assert!(!shown(&rt), "its first frame waits");
        rt.set_wall_time(opened + std::time::Duration::from_millis(200));
        rt.frame(0.016);
        assert!(shown(&rt), "but not for long");
    }

    #[test]
    fn the_active_tab_owns_rename() {
        let mut rt = start();
        rt.settle_all();
        let thread = open(&rt);
        assert!(rt.find("thread-header").is_none());
        choose(&mut rt, "rename");
        assert!(rt.find("thread-title-field").is_some());
        rt.update(|_, tx| assert!(tx.text_focused()));
        rt.key(KeyEvent { key: Key::Escape, mods: Mods::NONE });
        rt.frame(0.016);
        rt.settle_all();
        assert!(rt.find("thread-title-field").is_none());
        assert_eq!(open(&rt), thread);
    }

    #[test]
    fn a_new_tab_takes_the_model_effort_and_permissions_of_the_open_thread() {
        let mut rt = start();
        let runs_on = |rt: &Runtime<App>, thread: &ThreadRef| {
            let choice = t3_model_picker::choice(&rt.state, thread);
            (choice.model, choice.runtime_mode)
        };
        let thread = open(&rt);
        rt.click("thread-tab-new");
        rt.settle_all();
        let first = open(&rt);
        assert!(first != thread && t3_composer::is_unsent(&rt.state, &first));
        assert_eq!(runs_on(&rt, &first), runs_on(&rt, &thread));

        // Neither what the thread had nor a default.
        rt.update(|app, tx| {
            t3_model_picker::pick_model(app, tx, &first, "claudeAgent", "claude-opus-4-8", false);
        });
        rt.settle_all();
        rt.click(&format!("model-picker:{}:{}-trigger", first.environment, first.thread));
        rt.settle_all();
        rt.click("model-level:effort:low");
        rt.key(KeyEvent { key: Key::Escape, mods: Mods::NONE });
        rt.settle_all();
        let wanted = runs_on(&rt, &first);
        assert_eq!(&*wanted.0.model, "claude-opus-4-8");
        assert!(wanted.0.options.to_string().contains(r#""low""#));
        rt.click("thread-tab-new");
        rt.settle_all();
        let second = open(&rt);
        assert!(second != first && t3_composer::is_unsent(&rt.state, &second));
        assert_eq!(runs_on(&rt, &second), wanted);

        // Going round by the thread, which runs on something else, changes nothing about it.
        for _ in 0..3 {
            command(&mut rt, "tabs.next");
        }
        assert_eq!(open(&rt), second);
        assert_eq!(runs_on(&rt, &second), wanted);
    }

    #[test]
    fn a_first_message_in_one_half_leaves_the_other_as_it_was() {
        let mut rt = start();
        let thread = open(&rt);
        choose(&mut rt, "split with");
        assert!(rt.find("split-title").is_none());
        let new = open(&rt);
        assert_eq!(Split::thread(&rt.state), Some(&thread));
        assert_eq!(ChatPane::Side.thread(&rt.state), Some(&thread));

        rt.update(|app, tx| t3_composer::set_text(app, tx, &new, "Go"));
        rt.settle_all();
        command(&mut rt, "composer.sendAlternate");
        assert_eq!(rt.state.route, Route::Thread(new.clone()));
        assert_eq!(ChatPane::Side.thread(&rt.state), Some(&thread));
        assert!(rt.find(&t3_timeline::viewport_key(&thread)).is_some());

        // They trade the page, and both stay on screen.
        search(&mut rt, "");
        command(&mut rt, "tabs.previous");
        assert!(!t3_ui::is_open(&rt.state, MENU));
        assert_eq!(open(&rt), thread);
        assert_eq!(ChatPane::Side.thread(&rt.state), Some(&new));
        command(&mut rt, "tabs.split");
        assert_eq!(open(&rt), thread);
        assert_eq!(ChatPane::Side.thread(&rt.state), None);
    }
    #[test]
    fn the_jump_goes_round_the_agents_that_wait_and_leaves_numbers_to_them() {
        let mut rt = start();
        let busy = open(&rt);
        rt.update(|app, tx| t3_composer::focus(app, tx, &busy));
        rt.settle_all();
        rt.update(|_, tx| assert!(tx.text_focused()));
        // The longest wait first. Failed, finished and working ones need no answer.
        for id in ["asking", "question", "asking"] {
            command(&mut rt, "thread.nextWaiting");
            assert_eq!(&*open(&rt).thread, id);
            // A digit has to pick an answer, even while the conversation still loads.
            let key = rune::Key::Text("1".into());
            rt.key(rune::KeyEvent { key, mods: rune::Mods::default() });
            (0..10).for_each(|_| _ = rt.frame(0.016));
            assert_eq!(t3_composer::text(&rt.state, &open(&rt)), "", "{id}");
        }
        // From the half the keyboard is in, not the page's own.
        let asking = open(&rt);
        command(&mut rt, "tabs.split");
        assert_eq!(Split::thread(&rt.state), Some(&asking));
        rt.update(|_, tx| tx.focus_when_shown(ChatPane::SIDE_KEY, false));
        (0..10).for_each(|_| _ = rt.frame(0.016));
        rt.update(|_, tx| assert!(ChatPane::focused(tx) == ChatPane::Side));
        command(&mut rt, "thread.nextWaiting");
        assert_eq!(&*open(&rt).thread, "question");
    }
}

use std::path::PathBuf;

use rune::{Key, KeyEvent, Mods, Tx};
use t3_core::intent::{Navigate, NewTab};
use t3_core::{App, Route, Split, ThreadRef};
use t3_sidebar_row::{Leaving, OpenBehind, OpenBeside};
use t3_store::Store;

use crate::tabs;

struct Window {
    app: App,
    tx: Tx,
    folder: PathBuf,
}

impl Window {
    fn open() -> Self {
        Self::start(std::env::temp_dir().join(&*t3_store::new_id()))
    }

    fn start(folder: PathBuf) -> Self {
        let mut app = App::default();
        t3_store::register(&mut app);
        t3_prefs::register_in(&mut app, &folder);
        t3_ui::register(&mut app);
        t3_bots::register(&mut app);
        t3_sidebar_row::register(&mut app);
        t3_sidebar_chrome::register(&mut app);
        t3_profiles::register(&mut app);
        crate::register(&mut app);
        t3_sidebar::register(&mut app);
        t3_branch::register(&mut app);
        t3_composer_menus::register(&mut app);
        t3_model_picker::register(&mut app);
        t3_attachments::register(&mut app);
        t3_queue::register(&mut app);
        t3_requests::register(&mut app);
        t3_thread_find::register(&mut app);
        t3_machines::register(&mut app);
        t3_composer::register(&mut app);
        t3_palette::register(&mut app);
        t3_store::fixtures::fill(&mut app);
        Self { app, tx: Tx::default(), folder }
    }

    /// Threads of the sidebar, to open.
    fn threads(&self) -> Vec<ThreadRef> {
        let store = self.app.get::<Store>();
        let all = store.threads().map(|(environment, thread)| ThreadRef {
            environment: environment.clone(),
            thread: thread.id.clone(),
        });
        all.take(5).collect()
    }

    fn go(&mut self, thread: &ThreadRef) {
        self.app.emit(&mut self.tx, Navigate(Route::Thread(thread.clone())));
    }

    /// Ctrl and a letter, by the way every shortcut takes.
    fn press(&mut self, letter: char, shift: bool) {
        let mac = cfg!(target_os = "macos");
        let mods = Mods { cmd: true, ctrl: !mac, shift, ..Mods::NONE };
        let key = KeyEvent { key: Key::Command(letter), mods };
        let hear = self.app.on_key.expect("the palette takes keys");
        assert!(hear(&mut self.app, &key, &mut self.tx), "nothing heard {letter}");
    }

    /// Ctrl, Alt and an arrow, or Cmd and Option with it on a Mac.
    fn arrow(&mut self, right: bool, shift: bool) {
        let mac = cfg!(target_os = "macos");
        let mods = Mods { cmd: true, ctrl: !mac, alt: true, shift, ..Mods::NONE };
        let key = KeyEvent { key: if right { Key::Right } else { Key::Left }, mods };
        let hear = self.app.on_key.expect("the palette takes keys");
        assert!(hear(&mut self.app, &key, &mut self.tx));
    }

    fn write(&mut self, text: &str) {
        let here = self.here();
        t3_composer::set_text(&mut self.app, &mut self.tx, &here, text);
    }

    fn here(&self) -> ThreadRef {
        t3_composer::current(&self.app).expect("a thread is on screen")
    }

    #[track_caller]
    fn expect(&self, open: &[&ThreadRef], active: &ThreadRef) {
        assert_eq!(tabs(&self.app).open.iter().collect::<Vec<_>>(), open);
        assert_eq!((tabs(&self.app).active.as_ref(), &self.here()), (Some(active), active));
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        t3_prefs::flush(&self.app);
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn at(first: &ThreadRef) -> Window {
    let mut window = Window::open();
    window.go(first);
    window.expect(&[first], first);
    window
}

fn some_threads() -> Vec<ThreadRef> {
    Window::open().threads()
}

#[test]
fn visiting_threads_keeps_each_tab_open_without_typing() {
    let [a, b, c, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    window.go(b);
    window.go(c);
    window.expect(&[a, b, c], c);
    window.go(a);
    window.expect(&[a, b, c], a);
}

#[test]
fn new_tabs_open_in_the_same_project_as_many_as_wanted() {
    let [a, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    window.press('t', false);
    let first = window.here();
    window.expect(&[a, &first], &first);
    let project = |it: &ThreadRef| super::project_of(&window.app, it);
    assert_eq!(project(&first), project(a));

    // As many as wanted, each with words of its own.
    window.write("one");
    window.press('t', false);
    let second = window.here();
    window.write("two");
    window.expect(&[a, &first, &second], &second);
    super::step(&mut window.app, &mut window.tx, false);
    window.expect(&[a, &first, &second], &first);
    assert_eq!(t3_composer::text(&window.app, &first), "one");
    assert_eq!(t3_composer::text(&window.app, &second), "two");
}

#[test]
fn a_new_tab_in_another_project_asks_which() {
    let [a, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    window.press('t', true);
    assert!(t3_palette::is_open(&window.app));
    window.expect(&[a], a);
    let other = {
        let store = window.app.get::<Store>();
        let own = super::project_of(&window.app, a);
        let mut projects = store.projects().map(|(_, project)| project.id.clone());
        projects.find(|project| Some(project) != own.as_ref()).expect("another project")
    };
    let environment = a.environment.clone();
    window.app.emit(&mut window.tx, NewTab { environment, project: other.clone() });
    let new = window.here();
    window.expect(&[a, &new], &new);
    assert_eq!(super::project_of(&window.app, &new), Some(other));
}

#[test]
fn closing_goes_to_the_neighbour_and_can_be_undone() {
    let [a, b, c, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    for behind in [c, b] {
        window.app.emit(&mut window.tx, OpenBehind(behind.clone()));
    }
    window.expect(&[a, b, c], a);
    window.go(b);
    window.press('w', false);
    window.expect(&[a, c], c);
    window.press('w', false);
    window.expect(&[a], a);
    window.press('w', true);
    window.expect(&[a, c], c);
    window.press('w', true);
    window.expect(&[a, b, c], b);
}

#[test]
fn empty_tabs_stay_open_until_closed() {
    let [a, b, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    window.press('t', false);
    let blank = window.here();
    window.press('w', false);
    window.expect(&[a], a);
    assert!(!t3_composer::is_unsent(&window.app, &blank));

    // Closing the last tab opens a blank thread that also stays open.
    window.press('w', false);
    let blank = window.here();
    window.expect(&[&blank], &blank);
    window.press('w', false);
    window.expect(&[&blank], &blank);
    window.go(b);
    window.expect(&[&blank, b], b);
    window.press('1', false);
    window.press('w', false);
    window.expect(&[b], b);
    assert!(!t3_composer::is_unsent(&window.app, &blank));
}

#[test]
fn what_is_written_outlives_its_tab() {
    let [a, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    window.press('t', false);
    let written = window.here();
    window.write("do not lose me");
    window.press('w', false);
    window.expect(&[a], a);
    let unsent = t3_composer::unsent(&window.app);
    assert!(unsent.iter().any(|it| it.thread == written && it.line == "do not lose me"));
    window.press('w', true);
    window.expect(&[a, &written], &written);
}

#[test]
fn a_settled_thread_takes_its_tab_with_it() {
    let [a, b, c, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    window.app.emit(&mut window.tx, OpenBehind(b.clone()));
    window.app.emit(&mut window.tx, OpenBehind(c.clone()));
    window.app.emit(&mut window.tx, Leaving(vec![a.clone()]));
    window.expect(&[c, b], c);
}

#[test]
fn tabs_come_back_after_a_restart_with_their_words() {
    let [a, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    window.press('t', false);
    let written = window.here();
    window.write("still here");
    t3_composer::save_drafts(&mut window.app);
    t3_prefs::flush(&window.app);
    let again = Window::start(window.folder.clone());
    assert_eq!(tabs(&again.app).open, [a.clone(), written.clone()]);
    assert_eq!(t3_composer::text(&again.app, &written), "still here");
}

#[test]
fn numbers_go_to_tabs_and_nine_to_the_last() {
    let all = some_threads();
    let [a, b, c, ..] = &all[..] else { panic!("too few threads") };
    let mut window = at(a);
    for behind in [c, b] {
        window.app.emit(&mut window.tx, OpenBehind(behind.clone()));
    }
    for (key, thread) in [('2', b), ('9', c), ('1', a), ('7', a)] {
        window.press(key, false);
        window.expect(&[a, b, c], thread);
    }
    // They still pick a project while the list of those is open.
    window.press('t', true);
    window.press('2', false);
    assert_eq!(tabs(&window.app).open.len(), 4);
    assert!(t3_composer::is_unsent(&window.app, &window.here()));
}

fn other_half(window: &Window) -> Option<&ThreadRef> {
    Split::thread(&window.app)
}

#[test]
fn a_split_view_stays_together_while_other_tabs_are_open() {
    let [a, b, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    window.press('\\', false);
    let new = window.here();
    window.expect(&[a, &new], &new);
    assert_eq!(other_half(&window), Some(a));

    window.go(b);
    window.expect(&[a, &new, b], b);
    assert_eq!(other_half(&window), None);
    // Either tab brings both back, each on its own side.
    window.press('1', false);
    window.expect(&[a, &new, b], a);
    assert_eq!(other_half(&window), Some(&new));
    assert_eq!(tabs(&window.app).partner(a), Some((&new, true)));

    window.press('\\', false);
    window.expect(&[a, &new, b], a);
    assert_eq!(other_half(&window), None);
}

#[test]
fn a_dropped_tab_takes_the_half_it_was_dropped_on() {
    let [a, b, c, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    for behind in [c, b] {
        window.app.emit(&mut window.tx, OpenBehind(behind.clone()));
    }
    super::split(&mut window.app, &mut window.tx, c, false);
    window.expect(&[c, a, b], c);
    assert_eq!(other_half(&window), Some(a));
    // The one on screen changes sides with its other half.
    super::split(&mut window.app, &mut window.tx, c, true);
    window.expect(&[a, c, b], c);
    assert_eq!(other_half(&window), Some(a));
    // Another takes the place of the half that is not on screen's own.
    super::split(&mut window.app, &mut window.tx, b, true);
    window.expect(&[a, c, b], b);
    assert_eq!(other_half(&window), Some(c));
}

#[test]
fn closing_or_settling_one_half_leaves_the_other() {
    let [a, b, c, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    for behind in [c, b] {
        window.app.emit(&mut window.tx, OpenBehind(behind.clone()));
    }
    super::split(&mut window.app, &mut window.tx, b, true);
    window.press('w', false);
    window.expect(&[a, c], a);
    assert_eq!(other_half(&window), None);
    super::split(&mut window.app, &mut window.tx, c, true);
    window.app.emit(&mut window.tx, Leaving(vec![a.clone()]));
    window.expect(&[c], c);
    assert_eq!(other_half(&window), None);
}

#[test]
fn a_split_view_comes_back_after_a_restart() {
    let [a, b, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    super::split(&mut window.app, &mut window.tx, b, true);
    t3_prefs::flush(&window.app);
    let mut again = Window::start(window.folder.clone());
    again.go(a);
    again.expect(&[a, b], a);
    assert_eq!(other_half(&again), Some(b));
}

#[test]
fn keys_go_to_either_side_and_move_the_one_they_are_in() {
    let [a, b, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    super::split(&mut window.app, &mut window.tx, b, true);
    window.expect(&[a, b], b);
    super::split::set_share(&mut window.app, 0.6, false);
    // Whichever is gone to becomes the page's own, which is what every other shortcut acts on.
    for (right, thread) in [(false, a), (false, b), (true, a), (true, b)] {
        window.arrow(right, false);
        window.expect(&[a, b], thread);
        assert!(other_half(&window).is_some_and(|other| other != thread));
    }
    window.arrow(true, true);
    window.expect(&[a, b], b);
    window.arrow(false, true);
    window.expect(&[b, a], b);
    assert_eq!(other_half(&window), Some(a));
    assert!((window.app.get::<super::ThreadTabs>().share - 0.4).abs() < 0.001);
}

#[test]
fn a_pinned_tab_stays_in_front_and_comes_back_after_a_restart() {
    let [a, b, c, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    for behind in [c, b] {
        window.app.emit(&mut window.tx, OpenBehind(behind.clone()));
    }
    window.go(c);
    super::toggle_pinned(&mut window.app, &mut window.tx, c);
    window.expect(&[c, a, b], c);
    t3_prefs::flush(&window.app);
    let again = Window::start(window.folder.clone());
    assert_eq!(tabs(&again.app).open, [c.clone(), a.clone(), b.clone()]);
    assert_eq!(tabs(&again.app).pinned, std::slice::from_ref(c));
}

#[test]
fn an_open_tab_takes_the_place_of_an_empty_half() {
    let [a, b, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    window.app.emit(&mut window.tx, OpenBehind(b.clone()));
    window.press('\\', false);
    let blank = window.here();
    window.expect(&[a, &blank, b], &blank);
    super::take_place(&mut window.app, &mut window.tx, &blank, b);
    window.expect(&[a, b], b);
    assert_eq!(other_half(&window), Some(a));
    assert!(!t3_composer::is_unsent(&window.app, &blank));
}

#[test]
fn a_thread_opened_beside_the_one_on_screen_shares_the_window() {
    let [a, b, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    window.app.emit(&mut window.tx, OpenBeside(b.clone()));
    window.expect(&[a, b], b);
    assert_eq!(tabs(&window.app).partner(a), Some((b, true)));
}

fn use_panes(window: &mut Window, on: bool) {
    t3_prefs::client::update(&mut window.app, &mut window.tx, |it| it.thread_panes_enabled = on);
}

fn others(window: &Window) -> Vec<&ThreadRef> {
    Split::others(&window.app).collect()
}

#[test]
fn a_tab_holds_four_threads_and_refuses_a_fifth() {
    let [a, b, c, d, e] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    use_panes(&mut window, true);
    for thread in [b, c, d] {
        window.app.emit(&mut window.tx, OpenBeside(thread.clone()));
        assert_eq!(&window.here(), thread);
    }
    window.expect(&[a, b, c, d], d);
    assert_eq!(others(&window), [a, b, c]);
    window.app.emit(&mut window.tx, OpenBeside(e.clone()));
    window.expect(&[a, b, c, d], d);

    // Going to another gives its place to the one left, and the rest stay where they are.
    window.arrow(false, false);
    assert_eq!((&window.here(), others(&window)), (c, vec![a, b, d]));
    // Past the last one the first follows.
    window.arrow(true, false);
    window.arrow(true, false);
    assert_eq!(&window.here(), a);
    window.arrow(true, true);
    window.expect(&[b, a, c, d], a);
}

#[test]
fn panes_come_back_after_a_restart_and_without_the_switch_two_stay() {
    let [a, b, c, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    use_panes(&mut window, true);
    for thread in [b, c] {
        window.app.emit(&mut window.tx, OpenBeside(thread.clone()));
    }
    t3_prefs::flush(&window.app);

    let mut again = Window::start(window.folder.clone());
    again.go(b);
    again.expect(&[a, b, c], b);
    assert_eq!(others(&again), [a, c]);
    use_panes(&mut again, false);
    again.expect(&[a, b, c], b);
    assert_eq!(others(&again), [a]);
    t3_prefs::flush(&again.app);

    let mut off = Window::start(window.folder.clone());
    off.go(a);
    assert_eq!(other_half(&off), Some(b));
    use_panes(&mut off, true);
    assert_eq!(others(&off), [b, c]);
}

#[test]
fn another_profile_keeps_the_layout_and_takes_no_undo_along() {
    let [a, b, c, d, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut window = at(a);
    use_panes(&mut window, true);
    let profiles = serde_json::json!({ "list": [{ "id": "work", "name": "Work" }] });
    t3_prefs::ui_state::set(&mut window.app, "profiles", &profiles);
    t3_prefs::flush(&window.app);
    let mut window = Window::start(window.folder.clone());
    window.go(a);
    for thread in [b, c] {
        window.app.emit(&mut window.tx, OpenBeside(thread.clone()));
    }
    window.app.emit(&mut window.tx, OpenBehind(d.clone()));
    crate::close_by_hand(&mut window.app, &mut window.tx, std::slice::from_ref(d));
    assert!(crate::can_undo(&window.app));
    t3_profiles::go(&mut window.app, &mut window.tx, Some("work".into()));
    assert!(!crate::can_undo(&window.app));
    assert!(others(&window).is_empty());
    t3_profiles::go(&mut window.app, &mut window.tx, None);
    assert_eq!((&window.here(), others(&window)), (c, vec![a, b]));
}

#[test]
fn each_profile_keeps_its_own_tabs_also_after_a_restart() {
    let [a, b, c, ..] = &some_threads()[..] else { panic!("too few threads") };
    let mut first = at(a);
    let scope = t3_sidebar_chrome::scope(&first.app);
    let members = scope.groups.iter().flat_map(|group| &group.members);
    let projects: Vec<&str> = members.map(|member| member.key.as_str()).collect();
    let work = serde_json::json!({ "id": "work", "name": "Work", "projects": projects });
    let profiles = serde_json::json!({ "list": [work] });
    t3_prefs::ui_state::set(&mut first.app, "profiles", &profiles);
    t3_prefs::flush(&first.app);

    let mut window = Window::start(first.folder.clone());
    window.go(a);
    let work = Some("work".into());
    t3_profiles::go(&mut window.app, &mut window.tx, work.clone());
    for thread in [b, c, b] {
        window.go(thread);
    }
    let theirs = tabs(&window.app).open.clone();
    assert!(!theirs.contains(a) && theirs.contains(c));
    t3_profiles::go(&mut window.app, &mut window.tx, None);
    window.expect(&[a], a);
    // A thread that is gone leaves the profiles one is not in, too.
    window.app.emit(&mut window.tx, Leaving(vec![c.clone()]));
    t3_prefs::flush(&window.app);

    let mut again = Window::start(window.folder.clone());
    again.go(a);
    t3_profiles::go(&mut again.app, &mut again.tx, work);
    assert_eq!(again.here(), *b);
    assert!(!tabs(&again.app).open.contains(c) && !tabs(&again.app).open.contains(a));
    t3_profiles::go(&mut again.app, &mut again.tx, None);
    again.expect(&[a], a);
}

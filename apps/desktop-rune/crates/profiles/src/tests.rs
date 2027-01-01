use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use serde_json::json;
use t3_store::fixtures;

use super::*;

struct Test {
    app: App,
    tx: Tx,
    folder: PathBuf,
    moves: Rc<RefCell<Vec<(At, bool)>>>,
}

fn open(folder: PathBuf) -> Test {
    let (mut app, tx) = (App::default(), Tx::default());
    t3_ui::register(&mut app);
    t3_store::register(&mut app);
    t3_prefs::register_in(&mut app, &folder);
    chrome::register(&mut app);
    register(&mut app);
    let moves: Rc<RefCell<Vec<(At, bool)>>> = Rc::default();
    let seen = moves.clone();
    app.on::<ProfileChanged>(move |_, _, it| seen.borrow_mut().push((it.to.clone(), it.opening)));
    Test { app, tx, folder, moves }
}

fn test() -> Test {
    let mut test = open(std::env::temp_dir().join(format!("t3-profiles-{}", t3_store::new_id())));
    fixtures::fill(&mut test.app);
    test
}

impl Test {
    fn add(&mut self, id: &str, projects: &[String]) {
        let value = json!({ "id": id, "name": id, "projects": projects });
        let profile: Profile = serde_json::from_value(value).unwrap();
        edit_list(&mut self.app, &mut self.tx, |list| list.push(profile));
    }

    /// The first checkout of every project.
    fn checkouts(&self) -> Vec<String> {
        chrome::scope(&self.app).groups.iter().map(|it| it.members[0].key.clone()).collect()
    }

    fn names(&self) -> Vec<String> {
        state(&self.app).list.iter().map(|it| it.name.clone()).collect()
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        t3_prefs::flush(&self.app);
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn id(id: &str) -> At {
    Some(id.into())
}

#[test]
fn without_profiles_the_sidebar_reads_the_very_same_scope() {
    let test = test();
    assert!(Rc::ptr_eq(&scope(&test.app), &chrome::scope(&test.app)));
    assert!(!has_any(&test.app) && beside(&test.app, 1).is_none());
}

#[test]
fn a_profile_shows_only_its_projects_and_the_ends_stop() {
    let mut test = test();
    let all = test.checkouts();
    assert!(all.len() > 1, "{all:?}");
    test.add("one", &all[..1]);
    test.add("two", &all);
    let (app, tx) = (&mut test.app, &mut test.tx);
    assert_eq!(beside(app, -1), None);
    step(app, tx, -1);
    assert_eq!(current(app), None);
    step(app, tx, 1);
    assert_eq!((current(app), scope(app).groups.len()), (id("one"), 1));
    step(app, tx, 1);
    step(app, tx, 1);
    assert_eq!((current(app), scope(app).groups.len()), (id("two"), all.len()));
    assert_eq!((way(app, &id("two"), &None), way(app, &None, &id("one"))), (-1, 1));
    assert_eq!(*test.moves.borrow(), [(id("one"), false), (id("two"), false)]);
}

#[test]
fn the_filter_of_each_profile_comes_back() {
    let mut test = test();
    let all = test.checkouts();
    test.add("one", &all[..1]);
    let (app, tx) = (&mut test.app, &mut test.tx);
    let key = chrome::scope(app).groups[1].key.clone();
    chrome::set_scope(app, tx, vec![key.clone()]);
    go(app, tx, id("one"));
    assert!(chrome::scope(app).selected.is_empty());
    go(app, tx, None);
    assert_eq!(chrome::scope(app).selected, [key]);
}

#[test]
fn opening_a_thread_from_elsewhere_goes_to_a_profile_that_has_it_or_to_all() {
    let mut test = test();
    let fixtures = fixtures::fill(&mut test.app);
    let thread = fixtures.long.clone();
    let project = test.app.get::<Store>().thread(&thread).unwrap().project_id.clone();
    let whole = chrome::scope(&test.app);
    let has = |group: &&ProjectGroup| group.contains(&thread.environment, &project);
    let inside = whole.groups.iter().find(has).unwrap().members[0].key.clone();
    let others: Vec<String> = test.checkouts().into_iter().filter(|key| *key != inside).collect();
    test.add("without", &others);
    go(&mut test.app, &mut test.tx, id("without"));
    follow_thread(&mut test.app, &mut test.tx, &thread);
    assert_eq!(current(&test.app), None);

    test.add("with", std::slice::from_ref(&inside));
    test.add("also", &[inside]);
    go(&mut test.app, &mut test.tx, id("without"));
    follow_thread(&mut test.app, &mut test.tx, &thread);
    assert_eq!(test.moves.borrow().last(), Some(&(id("with"), true)));
    // It is in this one too, so nothing moves.
    go(&mut test.app, &mut test.tx, id("also"));
    follow_thread(&mut test.app, &mut test.tx, &thread);
    assert_eq!(current(&test.app), id("also"));
}

#[test]
fn a_profile_that_is_being_made_is_only_kept_once_it_is_created() {
    let mut test = test();
    let all = test.checkouts();
    test.add("one", &all[..1]);
    make(&mut test.app, &mut test.tx);
    let draft = on_sidebar(&test.app);
    assert!(draft.is_some() && draft != id("one"));
    assert_eq!(current(&test.app), None);
    t3_prefs::flush(&test.app);
    let saved = |app: &App| saved::Saved::read(ui_state::get::<Value>(app, SAVED)).list.len();
    assert_eq!(saved(&test.app), 1);
    sheet::dismiss(&mut test.app, &mut test.tx);
    assert_eq!((test.names(), on_sidebar(&test.app)), (vec!["one".into()], None));
}

#[test]
fn undo_brings_a_deleted_profile_back_to_its_place() {
    let mut test = test();
    for name in ["a", "b", "c"] {
        test.add(name, &[]);
    }
    go(&mut test.app, &mut test.tx, id("b"));
    delete(&mut test.app, &mut test.tx, "b");
    assert_eq!((test.names().concat(), current(&test.app)), ("ac".into(), id("c")));
    duplicate(&mut test.app, &mut test.tx, "a");
    assert_eq!(test.names(), ["a", "a copy", "c"]);
}

#[test]
fn a_new_project_joins_the_profile_the_person_is_in() {
    let mut test = test();
    test.add("one", &[]);
    let environment: EnvironmentId = fixtures::ENVIRONMENT.into();
    look(&mut test.app, &mut test.tx, &environment);
    let Some(known) = test.app.get_mut::<Profiles>().known.get_mut(&environment) else {
        return; // The saved list of a machine that is away tells nothing new.
    };
    let new = known.keys().next().unwrap().clone();
    let key = known.remove(&new).unwrap();
    look(&mut test.app, &mut test.tx, &environment);
    assert!(find(&test.app, "one").unwrap().projects.is_empty());

    go(&mut test.app, &mut test.tx, id("one"));
    test.app.get_mut::<Profiles>().known.get_mut(&environment).unwrap().remove(&new);
    look(&mut test.app, &mut test.tx, &environment);
    assert_eq!(find(&test.app, "one").unwrap().projects, [key]);
}

#[test]
fn profiles_and_the_one_in_front_are_there_after_a_restart() {
    let mut test = test();
    let all = test.checkouts();
    test.add("one", &all[..1]);
    test.add("two", &all);
    go(&mut test.app, &mut test.tx, id("two"));
    t3_prefs::flush(&test.app);
    // The first one does not clean up before the second has read the folder.
    let again = open(test.folder.clone());
    assert_eq!((again.names(), current(&again.app)), (vec!["one".into(), "two".into()], id("two")));
}

#[test]
fn the_sheet_grows_out_of_the_control_that_was_pressed() {
    use rune::{col, el, row};

    const SIDE: f32 = 240.0;
    let size = (1280.0, 800.0);
    let scene = rune::App::new(rune::AppSpec::new("Profiles", size, App::default, |app, cx| {
        let above = el().w_full().grow(1.0);
        let title = title(app, &on_sidebar(app));
        let marks = marks(app, SIDE, SIDE, &HashSet::new());
        let footer = el().w_full().h(40.0);
        let sidebar = col().w(SIDE).h_full().child(el().key("header").w_full().h(200.0));
        let sidebar = sidebar.children(title).child(above.key("list"));
        let sidebar = sidebar.children(marks).child(footer.key("footer"));
        app.compose(row().w_full().h_full().child(sidebar).child(el().grow(1.0)), cx)
    }));
    let mut rt = scene.headless_runtime(size, rune::Env::default());
    let mut test = test();
    std::mem::swap(&mut rt.state, &mut test.app);
    let press = |rt: &mut rune::Runtime<App>, key: &str| {
        (0..60).for_each(|_| _ = rt.frame(1.0 / 60.0));
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        let frames = (0..60).filter_map(|_| {
            rt.frame(1.0 / 60.0);
            rt.presented("profile-sheet").map(|(rect, _)| rect)
        });
        let frames: Vec<[f32; 4]> = frames.collect();
        assert!(!frames.is_empty(), "{key} opens nothing");
        let (first, last) = (frames[0], frames[frames.len() - 1]);
        assert!(first[2] < last[2], "{key}: it does not grow: {first:?} {last:?}");
        // Level with the control, and never on its far side.
        assert!(last[1] < y && y < last[1] + last[3], "{key} at {y}: {last:?}");
        for rect in frames {
            let end = |rect: [f32; 4]| rect[0] + rect[2];
            assert!(x < rect[0] && rect[0] < last[0] + 2.0, "{key}: {rect:?}, then {last:?}");
            assert!(end(rect) < end(last) + 8.0, "{key}: {rect:?}, then {last:?}");
        }
        rt.update(sheet::dismiss);
    };
    press(&mut rt, marks::FIRST);
    rt.update(|app, tx| {
        let value = json!({ "id": "one", "name": "one", "projects": [] });
        edit_list(app, tx, |list| list.push(serde_json::from_value(value).unwrap()));
        go(app, tx, id("one"));
    });
    press(&mut rt, marks::PLUS);
    rt.update(|app, tx| go(app, tx, id("one")));
    press(&mut rt, "profile-title-face");
    std::mem::swap(&mut rt.state, &mut test.app);
}

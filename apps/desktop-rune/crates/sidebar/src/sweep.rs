//! A drag on a row action previews a range. The rows stay put until release.

use rune::{Drag, Phase, Tx};
use t3_core::{App, ThreadRef};

use crate::drag::RowTag;
use crate::list::{Kind, List, Section};
use crate::state::{self, Sidebar};

pub struct Sweep {
    origin: ThreadRef,
    section: Section,
    pub threads: Vec<ThreadRef>,
}

pub fn drag(app: &mut App, tx: &mut Tx, thread: &ThreadRef, drag: &mut Drag) {
    match drag.phase {
        Phase::Down => {
            let list = state::list(app);
            let Some(at) = list.thread_position(thread) else { return };
            let Kind::Thread { section, .. } = list.rows[at].kind else { return };
            app.get_mut::<Sidebar>().sweep =
                Some(Sweep { origin: thread.clone(), section, threads: Vec::new() });
            tx.live_only();
        }
        Phase::Up if drag.cancelled() => {
            app.get_mut::<Sidebar>().sweep = None;
            tx.animated();
        }
        Phase::Move | Phase::Up => {
            // Match Rune's click threshold so a small diagonal move still fires just once.
            let click = if drag.touch {
                drag.dx.hypot(drag.dy) <= 8.0
            } else {
                drag.dx.abs().max(drag.dy.abs()) <= t3_sidebar_row::SweepAction::SLOP
            };
            if drag.data == 0.0 && click {
                if drag.phase == Phase::Up {
                    app.get_mut::<Sidebar>().sweep = None;
                }
                return tx.live_only();
            }
            drag.data = 1.0;
            let released = drag.phase == Phase::Up;
            let [x, y] = drag.window;
            tx.elements_at_in(crate::pager::here(app), x, y, move |app: &mut App, hits, tx| {
                aim(app, tx, hits.iter().find_map(|hit| hit.data::<RowTag>()), released)
            });
        }
    }
}

fn aim(app: &mut App, tx: &mut Tx, hit: Option<&RowTag>, released: bool) {
    let Some(sweep) = &app.get::<Sidebar>().sweep else { return };
    let list = state::list(app);
    let mut threads = match hit {
        Some(RowTag(key)) => range(&list, &sweep.origin, sweep.section, key),
        None => Vec::new(),
    };
    // Let the same store actions as a click handle saved rows and offline undo.
    if !released {
        if sweep.threads == threads {
            return tx.live_only();
        }
        if let Some(sweep) = &mut app.get_mut::<Sidebar>().sweep {
            sweep.threads = threads;
        }
    } else {
        // A row may have arrived between the last preview and release.
        threads.retain(|thread| sweep.threads.contains(thread));
        let section = sweep.section;
        app.get_mut::<Sidebar>().sweep = None;
        if !threads.is_empty() {
            match section {
                Section::Settled => t3_sidebar_row::unsettle(app, tx, &threads),
                Section::Snoozed => t3_sidebar_row::wake(app, tx, &threads),
                _ => t3_sidebar_row::settle(app, tx, &threads),
            }
        }
    }
    tx.animated();
}

pub fn range(list: &List, origin: &ThreadRef, section: Section, target: &str) -> Vec<ThreadRef> {
    let (Some(start), Some(end)) = (list.thread_position(origin), list.position(target)) else {
        return Vec::new();
    };
    if !matches!(list.rows[start].kind, Kind::Thread { section: here, .. } if here == section) {
        return Vec::new();
    }
    list.rows[start.min(end)..=start.max(end)]
        .iter()
        .filter_map(|row| match &row.kind {
            Kind::Thread { thread, section: here, .. } if *here == section => Some(thread.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_saved_thread_can_be_swept_without_a_live_connection() {
    let dir = std::env::temp_dir().join(format!("sweep-{}", t3_store::new_id()));
    let (mut app, mut tx) = (App::default(), Tx::default());
    t3_prefs::register_in(&mut app, &dir);
    t3_store::register(&mut app);
    t3_sidebar_chrome::register(&mut app);
    t3_bots::register(&mut app);
    app.insert(Sidebar::load(&app));
    let fixtures = t3_store::fixtures::fill(&mut app);
    let origin = ThreadRef { environment: fixtures.long.environment, thread: "issue".into() };
    let hit = RowTag(crate::list::thread_key(&origin, false));
    app.get_mut::<Sidebar>().sweep =
        Some(Sweep { origin: origin.clone(), section: Section::Active, threads: vec![] });
    assert!(app.environments.is_empty());
    aim(&mut app, &mut tx, Some(&hit), false);
    assert_eq!(app.get::<Sidebar>().sweep.as_ref().unwrap().threads, [origin]);
    drop(app);
    let _ = std::fs::remove_dir_all(dir);
}

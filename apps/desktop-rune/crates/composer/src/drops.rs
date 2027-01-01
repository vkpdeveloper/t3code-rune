//! Internal drops land on the editor. The rest of the page still takes split-view drops.

use rune::{El, PayloadHoverPhase, Tx, row, text};
use t3_composer_menus::{Pill, PullRequest};
use t3_core::{App, ChatPane, ThreadRef};
use t3_files::FileDrag;
use t3_prefs::t;
use t3_store::{Id, Store};
use t3_ui::{Toast, font};

use crate::{Composer, EditorMotion, focus, input};

fn target(app: &App, at: [f32; 2]) -> Option<ThreadRef> {
    let places = app.try_get::<EditorMotion>()?.places.borrow();
    let sides = ChatPane::SIDES.into_iter().filter_map(|pane| pane.thread(app).cloned());
    sides.chain(crate::current(app)).find(|thread| {
        let Some(place) = places.get(thread).filter(|place| !place.away) else { return false };
        let [x, y, w, h] = place.bounds.get();
        at[0] >= x
            && at[0] < x + w
            && at[1] >= y
            && at[1] < y + h
            && !crate::read_only(app, thread)
            && !crate::asks(app, thread)
    })
}

pub fn hold_thread(app: &mut App, at: Option<[f32; 2]>) -> bool {
    if app.try_get::<EditorMotion>().is_none() {
        return false;
    }
    let onto = at.and_then(|at| target(app, at));
    let over = onto.is_some();
    app.get_mut::<EditorMotion>().over = onto;
    over
}

pub fn drop_thread(app: &mut App, tx: &mut Tx, source: &ThreadRef, at: [f32; 2]) -> bool {
    let Some(onto) = target(app, at) else { return false };
    if source == &onto {
        return true;
    }
    if source.environment == onto.environment {
        mention(app, tx, source, &onto);
    } else if t3_composer_menus::links_available(app, &onto.environment) {
        let request = begin(app, &onto);
        // A peer lookup can stall even while the connection still answers pings.
        let (waiting, ticket) = (onto.clone(), request.clone());
        t3_ui::after(app, std::time::Duration::from_secs(20), move |app, tx| {
            if finish(app, &waiting, &ticket) {
                failed(app, tx);
            }
        });
        let source = source.clone();
        let environment = onto.environment.clone();
        app.call(&environment, "peerLinks.names", serde_json::json!({}), move |app, tx, answer| {
            if !finish(app, &onto, &request) {
                return;
            }
            let Ok(value) = answer else { return failed(app, tx) };
            let Some(links) = value["links"].as_array() else { return failed(app, tx) };
            if links.iter().any(|link| link["environmentId"].as_str() == Some(&*source.environment))
            {
                mention(app, tx, &source, &onto);
            } else {
                transcript(app, tx, &source, onto);
            }
        });
    } else {
        transcript(app, tx, source, onto);
    }
    true
}

fn begin(app: &mut App, thread: &ThreadRef) -> Id {
    let request = t3_store::new_id();
    app.get_mut::<Composer>().draft_mut(thread).pending_threads.insert(request.clone());
    request
}

fn finish(app: &mut App, thread: &ThreadRef, request: &Id) -> bool {
    let Some(draft) = app.get_mut::<Composer>().drafts.get_mut(thread) else { return false };
    if !draft.pending_threads.remove(request) {
        return false;
    }
    (crate::current(app).as_ref() == Some(thread) || ChatPane::is_side(app, thread))
        && !crate::read_only(app, thread)
        && !crate::asks(app, thread)
}

fn failed(app: &mut App, tx: &mut Tx) {
    let title = t(app, "Could not attach thread", &[]);
    t3_ui::toast(app, tx, Toast::error(title));
}

fn transcript(app: &mut App, tx: &mut Tx, source: &ThreadRef, onto: ThreadRef) {
    let request = begin(app, &onto);
    t3_store::transcript(app, tx, source, move |app, tx, answer| {
        if !finish(app, &onto, &request) {
            return;
        }
        let Some((name, data)) = answer else { return failed(app, tx) };
        t3_attachments::attach_transcript(app, tx, &onto, name, data);
        focus(app, tx, &onto);
    });
}

fn mention(app: &mut App, tx: &mut Tx, source: &ThreadRef, onto: &ThreadRef) {
    let Some(thread) = app.get::<Store>().thread(source) else { return failed(app, tx) };
    let link = t3_composer_menus::thread_link(&source.environment, thread);
    context(app, tx, onto, link);
}

pub(super) fn context(app: &mut App, tx: &mut Tx, onto: &ThreadRef, (link, pill): (String, Pill)) {
    let Pill::Context { record } = pill else { return };
    app.get_mut::<Composer>().draft_mut(onto).add_context(record);
    insert(app, tx, onto, &link);
}

fn insert(app: &mut App, tx: &mut Tx, onto: &ThreadRef, link: &str) {
    append_link(app.get_mut::<Composer>().draft_mut(onto), link);
    input::changed(app, tx, onto);
    focus(app, tx, onto);
    tx.animated();
}

fn append_link(draft: &mut crate::draft::Draft, link: &str) {
    // Append so a slow peer lookup cannot replace a later selection. A closing
    // fence still belongs to the code block, so put chips on the following line.
    let start = draft.edit.text.len();
    let space = if crate::draft::block_at(&draft.edit, start) == rune::Block::Code {
        "\n"
    } else if start > 0 && !draft.edit.text.ends_with(char::is_whitespace) {
        " "
    } else {
        ""
    };
    let doc = crate::markdown::parse(&format!("{space}{link}"), draft.is_rich());
    crate::draft::splice(&mut draft.edit, start..start, doc);
}

fn same_folder(drag: &FileDrag, thread: &ThreadRef, cwd: Option<&str>) -> bool {
    drag.thread.environment == thread.environment && cwd == Some(&*drag.cwd)
}

pub fn editor(app: &App, thread: &ThreadRef, content: El) -> El {
    let [over, files, pr] = std::array::from_fn(|_| thread.clone());
    let hint = (app.get::<EditorMotion>().over.as_ref() == Some(thread)).then(|| {
        let c = &app.colors;
        row()
            .key("drop-context")
            .pin(Some(3.0), Some(3.0), Some(3.0), Some(3.0))
            .items_center()
            .px(16.0)
            .radius(12.0)
            .fill(c.overlay)
            .border(2.0, c.accent.alpha(0.65))
            .border_dash(6.0, 5.0)
            .child(text(t(app, "Drop to add context", &[])).font(font::BODY_MEDIUM).color(c.text))
    });
    content
        .accepts_payload(|_: &App, payload| payload.is::<PullRequest>() || payload.is::<FileDrag>())
        .on_payload_hover(move |app: &mut App, event, tx| {
            let accepted = event.payload().downcast_ref::<FileDrag>().is_none_or(|drag| {
                same_folder(drag, &over, t3_branch::project_folder(app, &over).map(|(_, cwd)| cwd))
            });
            app.get_mut::<EditorMotion>().over =
                (accepted && event.phase() != PayloadHoverPhase::Leave).then(|| over.clone());
            tx.animated();
        })
        .on_payload_drop_as(move |app: &mut App, drag: &FileDrag, _, tx| {
            app.get_mut::<EditorMotion>().over = None;
            let cwd = t3_branch::project_folder(app, &files).map(|(_, cwd)| cwd);
            if !same_folder(drag, &files, cwd) {
                let title =
                    t(app, "Drop files into a chat using the same folder and machine.", &[]);
                return t3_ui::toast(app, tx, Toast::error(title));
            }
            if !drag.paths.is_empty() {
                insert(app, tx, &files, &format!("{} ", drag.mentions()));
            }
        })
        .on_payload_drop_as(move |app: &mut App, pull: &PullRequest, _, tx| {
            app.get_mut::<EditorMotion>().over = None;
            context(app, tx, &pr, t3_composer_menus::pull_request_context(pull));
        })
        .children(hint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drop_after_code_is_a_chip_and_leaves_the_code_intact() {
        let code = "```rs\nlet n = 4;\n```";
        let mut draft = crate::draft::Draft::new(code, Vec::new(), true);
        let link = "[main.rs](src/main.rs)";
        append_link(&mut draft, &format!("{link} "));
        assert_eq!(draft.edit.pills().next().unwrap().1, link);
        assert_eq!(draft.prompt().trim_end(), format!("{code}\n{link}"));
        draft.edit.undo();
        assert_eq!(draft.prompt(), code);
    }

    #[test]
    fn a_late_drop_cannot_land_in_a_replacement_draft() {
        let mut app = App::default();
        app.insert(Composer::default());
        let thread = ThreadRef { environment: "local".into(), thread: "chat".into() };
        let request = begin(&mut app, &thread);
        app.get_mut::<Composer>().drafts.remove(&thread);
        let next = begin(&mut app, &thread);
        assert!(!finish(&mut app, &thread, &request));
        assert!(app.get::<Composer>().drafts[&thread].pending_threads.contains(&next));
    }

    #[test]
    fn relative_paths_need_the_same_machine_and_folder_even_after_switching_worktrees() {
        let thread = ThreadRef { environment: "local".into(), thread: "one".into() };
        let drag = FileDrag {
            thread: thread.clone(),
            cwd: "/repo".into(),
            paths: vec!["src/hello world.rs".into()],
        };
        assert!(same_folder(&drag, &thread, Some("/repo")));
        assert!(!same_folder(&drag, &thread, Some("/worktree")));
        assert!(!same_folder(&drag, &thread, None));
        let remote = ThreadRef { environment: "remote".into(), ..thread };
        assert!(!same_folder(&drag, &remote, Some("/repo")));
    }
}

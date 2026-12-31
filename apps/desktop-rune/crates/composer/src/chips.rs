//! What the chip in a draft stands for. Its preview belongs to that draft only.

use rune::{ClipboardContent, El, ScrollSpec, Tx, col, row, text};
use serde_json::{Value, json};
use t3_core::{App, Route, ThreadRef, intent};
use t3_prefs::t;
use t3_store::Store;
use t3_ui::{Button, ButtonKind, ButtonSize, Icon, font};

use crate::{Composer, tokens};

pub(crate) struct Preview {
    source: String,
    title: String,
    body: String,
    target: Option<ThreadRef>,
    hovered: bool,
    read: Option<t3_store::Id>,
}

pub(crate) fn copy(app: &App, thread: &ThreadRef) -> Option<ClipboardContent> {
    let draft = app.get::<Composer>().drafts.get(thread)?;
    if draft.contexts.is_empty() {
        return None;
    }
    // A literal link in a code block must not copy an unselected chip's private record.
    let mut selected = std::collections::HashSet::new();
    let text = draft.edit.selected_with_pills(|source| {
        if let Some(id) = tokens::context_id(source) {
            selected.insert(id.to_owned());
        }
        Some(source.to_owned())
    });
    let records = draft
        .contexts
        .iter()
        .filter(|record| record["contextId"].as_str().is_some_and(|id| selected.contains(id)));
    t3_queue::clipboard::copy(thread, &text, records)
}

fn details(record: &Value) -> String {
    let fields = match record["kind"].as_str() {
        Some("review-comment") => vec![&record["text"], &record["diff"]],
        Some("note") => vec![&record["payload"]["text"]],
        Some("response") => vec![&record["citation"]["text"], &record["citation"]["comment"]],
        Some("preview-annotation") => vec![&record["comment"], &record["targetSummary"]],
        Some("element") => vec![&record["pageUrl"], &record["selector"], &record["htmlPreview"]],
        _ => vec![&record["text"]],
    };
    fields
        .into_iter()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Hover only looks at the thread row on the machine named by this draft's record.
pub(crate) fn hover(app: &mut App, tx: &mut Tx, thread: &ThreadRef, offset: Option<usize>) {
    let Some(draft) = app.get::<Composer>().drafts.get(thread) else { return };
    let current = draft.preview.as_ref();
    if current.is_some_and(|preview| !preview.hovered) {
        return;
    }
    let source = offset.and_then(|at| {
        let (_, source) = draft.edit.pills().find(|(range, _)| range.contains(&at))?;
        source.contains("](t3-context://v1/thread/").then_some(source)
    });
    if current.map(|p| p.source.as_str()) == source {
        return;
    }
    if let Some(source) = source.map(str::to_owned) {
        show(app, tx, thread, &source, true);
    } else {
        close(app, tx, thread);
    }
}

pub(crate) fn show(
    app: &mut App,
    tx: &mut Tx,
    thread: &ThreadRef,
    source: &str,
    hovered: bool,
) -> bool {
    let Some(token) = tokens::describe(source) else { return false };
    let draft = app.get::<Composer>().drafts.get(thread);
    if draft.and_then(|d| d.preview.as_ref()).is_some_and(|p| !p.hovered && p.source == source) {
        return close(app, tx, thread);
    }
    let record = tokens::context_id(source)
        .and_then(|id| draft?.contexts.iter().find(|r| r["contextId"] == id));
    let kind = record.and_then(|r| r["kind"].as_str());
    if hovered && kind != Some("thread") {
        return close(app, tx, thread);
    }
    if token.kind == tokens::Kind::File || kind == Some("mention") {
        let Some(path) = record
            .and_then(|r| r["path"].as_str().map(str::to_owned))
            .or_else(|| tokens::file_path(source))
        else {
            return false;
        };
        app.emit(
            tx,
            intent::OpenFileLink { thread: thread.clone(), path, line: None, as_file: false },
        );
        return true;
    }
    let mut preview = Preview {
        source: source.to_owned(),
        title: token.label,
        body: String::new(),
        target: None,
        hovered,
        read: None,
    };
    let mut read = None;
    if token.kind == tokens::Kind::Skill || kind == Some("skill") {
        let name = record
            .and_then(|r| r["name"].as_str())
            .unwrap_or_else(|| source.trim_start_matches('$'));
        let provider = t3_model_picker::choice(app, thread).model.instance_id;
        let cwd = t3_branch::project_folder(app, thread).map(|(_, cwd)| cwd);
        let catalog = t3_composer_menus::catalog(app, &thread.environment, &provider, cwd);
        if let Some(skill) = catalog.skills.into_iter().find(|s| s.name == name) {
            preview.body = skill.description.or(skill.short_description).unwrap_or_default();
            if let Some(cwd) = cwd
                && !skill.path.contains("://")
                && app.environments.contains_key(&thread.environment)
            {
                let id = t3_store::new_id();
                preview.read = Some(id.clone());
                read = Some((id, json!({"cwd":cwd,"relativePath":skill.path})));
            }
        }
        if preview.body.is_empty() {
            preview.body = source.to_owned();
        }
    } else if let Some(record) = record {
        if kind == Some("thread") {
            let (Some(environment), Some(id)) =
                (record["environmentId"].as_str(), record["threadId"].as_str())
            else {
                return close(app, tx, thread);
            };
            let target = ThreadRef { environment: environment.into(), thread: id.into() };
            let store = app.get::<Store>();
            if let Some(row) = store.thread(&target) {
                preview.title = row.title.to_string();
                let project = store.project(&target.environment, &row.project_id);
                preview.body = project
                    .map(|p| p.title.as_str())
                    .into_iter()
                    .chain(row.branch.as_deref())
                    .collect::<Vec<_>>()
                    .join(" · ");
                preview.target = Some(target);
            } else {
                preview.body = t(app, "Thread not found", &[]);
            }
        } else {
            preview.body = details(record);
            if preview.body.is_empty() {
                return false;
            }
        }
    } else {
        return false;
    }
    app.get_mut::<Composer>().draft_mut(thread).preview = Some(preview);
    tx.animated();
    if let Some((id, payload)) = read {
        let place = thread.clone();
        app.call(&thread.environment, "projects.readFile", payload, move |app, tx, result| {
            let Ok(file) = result else { return };
            let preview =
                app.get_mut::<Composer>().drafts.get_mut(&place).and_then(|d| d.preview.as_mut());
            if let Some(preview) = preview
                && preview.read.as_ref() == Some(&id)
                && file["exists"] != false
                && file["truncated"] != true
                && let Some(body) =
                    file["contents"].as_str().and_then(t3_composer_menus::skill_instructions)
            {
                preview.body = body;
                tx.animated();
            }
        });
    }
    true
}

pub(crate) fn close(app: &mut App, tx: &mut Tx, thread: &ThreadRef) -> bool {
    let removed =
        app.get_mut::<Composer>().drafts.get_mut(thread).and_then(|draft| draft.preview.take());
    if removed.is_some() {
        tx.animated();
    }
    removed.is_some()
}

pub(crate) fn banner(app: &App, thread: &ThreadRef) -> Option<El> {
    let preview = app.get::<Composer>().drafts.get(thread)?.preview.as_ref()?;
    let c = &app.colors;
    let title = text(preview.title.clone()).font(font::ROW).color(c.text).truncate().shrink();
    if preview.hovered {
        return Some(
            col()
                .w_full()
                .px(16.0)
                .py(8.0)
                .gap(4.0)
                .child(title)
                .child(text(preview.body.clone()).font(font::SMALL).color(c.text_muted).wrap()),
        );
    }
    let open = preview.target.clone().map(|target| {
        Button::new(t(app, "Open thread", &[]))
            .kind(ButtonKind::Ghost)
            .size(ButtonSize::Sm)
            .key("chip-open")
            .on_press(move |app, tx| app.emit(tx, intent::Navigate(Route::Thread(target.clone()))))
            .build(app)
    });
    let own = thread.clone();
    let dismiss = Button::icon(Icon::X, t(app, "Close", &[]))
        .kind(ButtonKind::Ghost)
        .size(ButtonSize::Sm)
        .key("chip-close")
        .on_press(move |app, tx| {
            close(app, tx, &own);
        })
        .build(app);
    let bar = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .child(row().w(0.0).grow(1.0).child(title))
        .children(open)
        .child(dismiss);
    let body =
        text(preview.body.clone()).font(font::MONO).color(c.text_muted).selectable(true).wrap();
    let lines =
        col().key("chip-content").w_full().max_h(160.0).scroll(ScrollSpec::default()).child(body);
    Some(col().w_full().pl(16.0).pr(8.0).py(8.0).child(bar).child(lines))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draft::Draft;
    use serde_json::json;

    #[test]
    fn hover_uses_only_the_named_machine_and_draft_and_leaves_clicks_open() {
        let mut app = App::default();
        t3_prefs::register_in(&mut app, &std::env::temp_dir().join(t3_store::new_id().as_ref()));
        t3_store::register(&mut app);
        let target = t3_store::fixtures::fill(&mut app).long;
        let own = ThreadRef { thread: "draft".into(), ..target.clone() };
        let other = ThreadRef { environment: "remote".into(), ..own.clone() };
        let mut composer = Composer::default();
        let link = "[Earlier](t3-context://v1/thread/a)";
        let remote = "[Elsewhere](t3-context://v1/thread/b)";
        let prompt = format!("Å {link} {remote} $example ");
        let records = vec![
            json!({"contextId":"a","kind":"thread","environmentId":target.environment,"threadId":target.thread}),
            json!({"contextId":"b","kind":"thread","environmentId":"remote","threadId":target.thread}),
        ];
        let draft = Draft::new(&prompt, records, true);
        let position =
            |source: &str| draft.edit.pills().find(|(_, id)| *id == source).unwrap().0.start;
        let second = position(remote);
        let skill = position("$example");
        composer.drafts.insert(own.clone(), draft);
        composer.drafts.insert(other.clone(), Draft::new(link, Vec::new(), true));
        app.insert(composer);
        let mut tx = Tx::default();
        let at = "Å ".len();
        hover(&mut app, &mut tx, &own, Some(at));
        hover(&mut app, &mut tx, &own, Some(at + 1));
        let preview = app.get::<Composer>().drafts[&own].preview.as_ref().unwrap();
        assert_eq!(preview.target.as_ref(), Some(&target));
        assert_eq!(preview.title, app.get::<Store>().thread(&target).unwrap().title);
        hover(&mut app, &mut tx, &other, Some(0));
        assert!(app.get::<Composer>().drafts[&other].preview.is_none());
        hover(&mut app, &mut tx, &own, Some(second));
        let preview = app.get::<Composer>().drafts[&own].preview.as_ref().unwrap();
        assert!(preview.target.is_none());
        assert_eq!(preview.title, "Elsewhere");
        hover(&mut app, &mut tx, &own, Some(skill));
        assert!(app.get::<Composer>().drafts[&own].preview.is_none());
        hover(&mut app, &mut tx, &own, Some(at));
        hover(&mut app, &mut tx, &own, None);
        assert!(app.get::<Composer>().drafts[&own].preview.is_none());
        assert!(show(&mut app, &mut tx, &own, link, false));
        hover(&mut app, &mut tx, &own, None);
        assert_eq!(
            app.get::<Composer>().drafts[&own].preview.as_ref().unwrap().target.as_ref(),
            Some(&target)
        );
    }

    #[test]
    fn literal_links_do_not_copy_chip_records() {
        let mut app = App::default();
        let mut composer = Composer::default();
        let thread = ThreadRef { environment: "local".into(), thread: "a".into() };
        let records = vec![
            json!({"version":1,"kind":"note","contextId":"a","label":"Note","payload":{"text":"private"}}),
        ];
        let mut draft = Draft::new("", records, true);
        draft.edit.insert("[Note](t3-context://v1/note/a)");
        draft.edit.set_selection(0, draft.edit.text.len());
        composer.drafts.insert(thread.clone(), draft);
        app.insert(composer);
        assert!(copy(&app, &thread).is_none());
    }

    #[test]
    fn selected_chips_keep_their_records_across_drafts() {
        let mut app = App::default();
        let source = ThreadRef { environment: "local".into(), thread: "a".into() };
        t3_prefs::register_in(&mut app, &std::env::temp_dir().join(t3_store::new_id().as_ref()));
        t3_store::register(&mut app);
        t3_branch::register(&mut app);
        t3_model_picker::register(&mut app);
        t3_composer_menus::register(&mut app);
        let mut tx = Tx::default();
        let mut composer = Composer::default();
        let selected = "See [Lines](t3-context://v1/terminal/lines) [Change](t3-context://v1/review-comment/review) [Old](t3-context://v1/thread/other)";
        let prompt = format!("{selected} [Private](t3-context://v1/note/extra)");
        let records = vec![
            json!({"version":1,"label":"Lines","contextId":"lines","kind":"terminal","text":"first line\nsecond line"}),
            json!({"version":1,"label":"Change","contextId":"review","kind":"review-comment","text":"Please check this.","diff":"+ Łódź"}),
            json!({"version":1,"label":"Old","contextId":"other","kind":"thread","environmentId":"remote","threadId":"prior"}),
            json!({"version":1,"label":"Private","contextId":"extra","kind":"note","payload":{"text":"not selected"}}),
        ];
        let mut draft = Draft::new(&prompt, records, true);
        let end = draft.edit.text.find(" Private").unwrap();
        draft.edit.set_selection(0, end);
        composer.drafts.insert(source.clone(), draft);
        app.insert(composer);
        let copied = copy(&app, &source).unwrap();
        app.get_mut::<Composer>().drafts.clear();
        assert_eq!(copied.text(), selected);
        assert!(!copied.html().unwrap().contains("extra"));
        let html = ClipboardContent::new(selected).with_html(copied.html().unwrap());
        for (name, clipboard) in [("native", copied), ("html", html)] {
            let thread = ThreadRef { thread: name.into(), ..source.clone() };
            assert!(crate::input::paste(&mut app, &mut tx, &thread, &clipboard));
            let target = &app.get::<Composer>().drafts[&thread];
            let text = target.prompt();
            let context = target.context().unwrap();
            let records = context["records"].as_array().unwrap();
            assert_eq!(records.len(), 3);
            let find = |kind: &str| records.iter().find(|r| r["kind"] == kind).unwrap();
            assert_eq!(details(find("terminal")), "first line\nsecond line");
            assert_eq!(details(find("review-comment")), "Please check this.\n\n+ Łódź");
            assert_eq!(find("thread")["threadId"], "prior");
            assert_eq!(find("thread")["environmentId"], "remote");
            assert!(!text.contains("/lines)"));
        }
    }
}

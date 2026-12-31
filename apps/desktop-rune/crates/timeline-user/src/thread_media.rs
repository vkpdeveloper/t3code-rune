//! Every picture and video of a conversation, in its order.

use std::collections::HashSet;

use t3_core::{App, ThreadRef};
use t3_store::{Attachment, Id, Item, ItemBody, Store};

use crate::note::{attached, kind};
use crate::text::FileKind;
use crate::viewer::{Media, written};

/// The cards crate knows which pictures and videos its rows show.
pub struct CardMedia(pub fn(&App, &ThreadRef, &Item) -> Vec<Media>);

/// A bot's chat leaves out much of its thread. This tells which items it shows, or None for a
/// thread that is not in such a chat.
pub struct ShownItems(pub fn(&App, &ThreadRef) -> Option<HashSet<Id>>);

/// What has been loaded of the thread. It reads every message, so call it when the viewer opens
/// and never from a view.
pub(crate) fn of(app: &App, thread: &ThreadRef) -> Vec<Media> {
    let Some(detail) = app.try_get::<Store>().and_then(|store| store.timeline(thread)) else {
        return Vec::new();
    };
    let shown = app.try_get::<ShownItems>().and_then(|shown| (shown.0)(app, thread));
    let items = detail.items().filter(|item| shown.as_ref().is_none_or(|it| it.contains(&item.id)));
    items.flat_map(|item| in_item(app, thread, item)).collect()
}

fn in_item(app: &App, thread: &ThreadRef, item: &Item) -> Vec<Media> {
    let sent = |files: &[Attachment]| {
        let files = files.iter();
        let files = files.filter(|file| matches!(kind(file), FileKind::Image | FileKind::Video));
        files.map(|file| attached(thread, &item.id, file)).collect::<Vec<_>>()
    };
    match &item.body {
        ItemBody::UserMessage(message) => sent(&message.attachments),
        ItemBody::AssistantMessage(message) => {
            let mut all = written(app, thread, &item.id, &message.text);
            all.extend(sent(&message.attachments));
            all
        }
        _ => {
            app.try_get::<CardMedia>().map(|cards| (cards.0)(app, thread, item)).unwrap_or_default()
        }
    }
}

#[cfg(test)]
mod tests {
    use rune::Tx;
    use serde_json::{Value, json};
    use t3_core::intent::{OpenPicture, PictureSource};
    use t3_store::{Timestamp, fixtures};

    use super::*;
    use crate::viewer::{open_in_thread, shown, step};

    fn chat() -> (App, ThreadRef) {
        let mut app = App::default();
        let dir = std::env::temp_dir().join(format!("thread-media-{}", t3_store::new_id()));
        t3_prefs::register_in(&mut app, &dir);
        t3_store::register(&mut app);
        t3_markdown::register(&mut app);
        crate::register(&mut app);
        let thread = fixtures::fill(&mut app).asking;
        (app, thread)
    }

    /// Ends the thread with an item, of which `item` gives the id, the type and what that needs.
    fn say(app: &mut App, thread: &ThreadRef, item: Value) {
        let timeline = app.get::<Store>().timeline(thread).unwrap();
        let last = timeline.items().next_back().unwrap();
        let now = Timestamp::now();
        let mut whole = json!({
            "threadId": thread.thread, "runId": last.run_id, "ordinal": last.ordinal + 1,
            "status": "completed", "startedAt": now, "completedAt": now, "updatedAt": now,
        });
        whole.as_object_mut().unwrap().extend(item.as_object().unwrap().clone());
        fixtures::put_item(app, &mut Tx::default(), thread, whole);
    }

    fn reply(app: &mut App, thread: &ThreadRef, id: &str, text: &str) {
        let more = json!({ "id": id, "type": "assistant_message", "messageId": id, "text": text });
        say(app, thread, more);
    }

    fn file(id: &str, name: &str, mime: &str) -> Value {
        json!({ "type": "file", "id": id, "name": name, "mimeType": mime, "sizeBytes": 9 })
    }

    fn press_picture(app: &mut App, thread: &ThreadRef, message: &str, path: &str) {
        let from = PictureSource::Host { path: path.into(), relative: false };
        let name = from.file_name();
        let image = rune::ImageCache::new(std::sync::Arc::new(|| {})).rgba(1, 1, [0; 4]);
        let (thread, message) = (Some(thread.clone()), message.to_owned());
        app.emit(&mut Tx::default(), OpenPicture { thread, message, name, from, image });
    }

    fn press_link(app: &mut App, thread: &ThreadRef, message: Option<&str>, path: &str) {
        assert!(t3_markdown::open_media(app, &mut Tx::default(), thread, message, path));
    }

    #[test]
    fn a_picture_opens_among_everything_the_thread_shows_in_its_order() {
        let (mut app, thread) = chat();
        app.insert(CardMedia(|_, thread, item| {
            let ItemBody::DynamicTool(_) = item.body else { return Vec::new() };
            let source = crate::Source::media_file(thread, "/tmp/made.png");
            vec![Media::image("made", source, "made.png")]
        }));
        let sent = [
            file("a", "before.png", "image/png"),
            file("b", "notes.pdf", "application/pdf"),
            file("c", "walk.webm", "video/webm"),
        ];
        let asked = json!({
            "id": "ask", "type": "user_message", "messageId": "ask", "createdBy": "user",
            "creationSource": "web", "inputIntent": "turn_start", "text": "", "attachments": sent,
        });
        say(&mut app, &thread, asked);
        reply(&mut app, &thread, "one", "![After](/tmp/after.png)\n\nSee [it run](/tmp/run.mp4).");
        let tool = json!({ "id": "tool", "type": "dynamic_tool", "toolName": "draw", "input": {} });
        say(&mut app, &thread, tool);
        reply(&mut app, &thread, "two", "![Last](/tmp/last.png)");

        press_picture(&mut app, &thread, "one", "/tmp/after.png");
        assert_eq!(shown(&app), Some(("after.png", 2, 6)));
        let mut names = Vec::new();
        for _ in 0..6 {
            names.push(shown(&app).unwrap().0.to_owned());
            step(&mut app, &mut Tx::default(), 1);
        }
        let from_here = ["after.png", "run.mp4", "made.png", "last.png", "before.png", "walk.webm"];
        assert_eq!(names, from_here);
    }

    #[test]
    fn a_file_in_many_messages_opens_where_it_was_pressed() {
        let (mut app, thread) = chat();
        let text = "![Same](/tmp/same.png) and [clip](/tmp/clip.mp4)";
        for id in ["one", "two", "three"] {
            reply(&mut app, &thread, id, text);
        }
        press_picture(&mut app, &thread, "two", "/tmp/same.png");
        assert_eq!(shown(&app), Some(("same.png", 2, 6)));
        press_link(&mut app, &thread, Some("three"), "/tmp/clip.mp4");
        assert_eq!(shown(&app), Some(("clip.mp4", 5, 6)));
    }

    #[test]
    fn a_linked_picture_is_a_step_away_and_one_that_is_also_shown_counts_once() {
        let (mut app, thread) = chat();
        reply(&mut app, &thread, "one", "![Shown](docs/shown.png)");
        let root = "/home/dev/atlas";
        let text = format!(
            "See [the plan](/tmp/plan.png).\n\n![Shown](docs/shown.png)\n\n\
             It is [this file]({root}/docs/shown.png), after [the clip](/tmp/clip.mp4)."
        );
        reply(&mut app, &thread, "two", &text);
        press_link(&mut app, &thread, Some("two"), "/tmp/plan.png");
        assert_eq!(shown(&app), Some(("plan.png", 1, 4)));
        step(&mut app, &mut Tx::default(), 1);
        assert_eq!(shown(&app), Some(("shown.png", 2, 4)));
        press_link(&mut app, &thread, Some("two"), &format!("{root}/docs/shown.png"));
        assert_eq!(shown(&app), Some(("shown.png", 2, 4)));
        // From a row or chip outside any message, the picture opens by itself.
        press_link(&mut app, &thread, None, "/tmp/plan.png");
        assert_eq!(shown(&app), Some(("plan.png", 0, 1)));
    }

    #[test]
    fn what_the_thread_does_not_list_still_opens() {
        let (mut app, thread) = chat();
        reply(&mut app, &thread, "one", "![Listed](/tmp/listed.png)");
        press_picture(&mut app, &thread, "a document", "/tmp/listed.png");
        assert_eq!(shown(&app), Some(("listed.png", 0, 1)));
        let sending = ["first.png", "second.png"]
            .map(|name| Media::image(format!("sending-{name}"), crate::Source::file(name), name));
        open_in_thread(&mut app, &mut Tx::default(), sending.to_vec(), 1, &thread);
        assert_eq!(shown(&app), Some(("second.png", 1, 2)));
    }
}

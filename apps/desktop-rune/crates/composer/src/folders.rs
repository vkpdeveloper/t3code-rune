//! Folders dropped, pasted or picked for the message, named at its end.

use rune::Tx;
use t3_attachments::FolderAdded;
use t3_core::App;
use t3_prefs::t;
use t3_ui::{Toast, toast};

use crate::{Composer, EditorMotion, dictation, input};

pub(crate) fn added(app: &mut App, tx: &mut Tx, FolderAdded { thread, link }: &FolderAdded) {
    if t3_requests::name_folder(app, tx, thread, link) {
        return;
    }
    // The thread may have been left since.
    let gone = !app.get::<EditorMotion>().places.borrow().contains_key(thread);
    let busy = gone || t3_queue::is_saving_edit(app, thread) || dictation::is_sending(app, thread);
    if busy {
        let title = t(app, "Unable to add folder", &[]);
        let help = t(app, "The composer is busy; try again once it is ready.", &[]);
        return toast(app, tx, Toast::error(title).description(help).key("folder-busy"));
    }
    let text = &app.get_mut::<Composer>().draft_mut(thread).edit.text;
    let gap = if text.is_empty() || text.ends_with(char::is_whitespace) { "" } else { " " };
    let end = text.len();
    input::replace(app, tx, thread, end..end, &format!("{gap}{link} "));
    crate::focus(app, tx, thread);
}

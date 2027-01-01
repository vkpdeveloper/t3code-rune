//! Check the project on the chosen machine before taking anything out of the composer.

use rune::{Tx, col, text};
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_settings_connections::permission;
use t3_settings_system::layout::{self, Command};
use t3_store::{Attachment, Id, Store, new_id};
use t3_ui::{Button, Dialog, close, font, open};

use super::{How, Place, fail, not_ready};
use crate::Composer;

#[derive(Default)]
pub(crate) struct Review(Option<(Pending, Vec<Command>)>);

struct Pending {
    id: Id,
    thread: ThreadRef,
    place: Place,
    files: Vec<Attachment>,
    prompt: String,
    how: How,
}

pub(super) fn check(app: &mut App, tx: &mut Tx, thread: &ThreadRef, place: Place, how: How) {
    let files = match t3_attachments::ready(app, tx, thread) {
        Ok(files) => files,
        Err(reason) => return not_ready(app, tx, thread, how, reason),
    };
    let send = Pending {
        id: new_id(),
        thread: thread.clone(),
        place,
        files,
        prompt: crate::text(app, thread),
        how,
    };
    let project = send.place.project.clone();
    let environment = &thread.environment;
    if permission(app, environment, "filesystem:read") == Some(false)
        || layout::denied(app, environment).is_some()
    {
        return super::send_ready(app, tx, thread, how, Some(send.place));
    }
    app.get_mut::<Composer>().finding.insert(thread.clone(), send.id.clone());
    layout::read(app, environment, &project, move |app, tx, answer| {
        if !send.finish_wait(app, tx) {
            return;
        }
        // Older servers may not offer this read. The server still enforces approval at launch.
        let commands: Vec<_> =
            answer.unwrap_or_default().into_iter().filter(|it| !it.approved).collect();
        if commands.is_empty() {
            return super::send_ready(app, tx, &send.thread, send.how, Some(send.place));
        }
        if permission(app, &send.thread.environment, "terminal:operate") == Some(false) {
            let words = "This project sets up worktrees with its own command, which nobody has approved as it is written now. This connection cannot approve it: approve it from a client that can use the terminal.";
            return fail(app, tx, &send.thread, t(app, words, &[]));
        }
        let key = send.key();
        app.get_mut::<Review>().0 = Some((send, commands));
        open(app, tx, &key);
    });
}

impl Pending {
    fn key(&self) -> String {
        format!("worktree-approval:{}", self.id)
    }

    fn finish_wait(&self, app: &mut App, tx: &mut Tx) -> bool {
        let waiting = &mut app.get_mut::<Composer>().finding;
        if waiting.get(&self.thread) != Some(&self.id) {
            return false;
        }
        waiting.remove(&self.thread);
        tx.animated();
        self.current(app, tx)
    }

    fn current(&self, app: &mut App, tx: &mut Tx) -> bool {
        let thread = &self.thread;
        if crate::current(app).as_ref() != Some(thread) && !t3_core::ChatPane::is_side(app, thread)
        {
            return false;
        }
        if !super::launches(app, thread)
            || super::launch_place(app, thread).as_ref() != Ok(&self.place)
            || crate::text(app, thread) != self.prompt
            || t3_attachments::ready(app, tx, thread).as_ref() != Ok(&self.files)
        {
            fail(
                app,
                tx,
                thread,
                t(
                    app,
                    "Draft changed while preparing this message. Review it and send again.",
                    &[],
                ),
            );
            return false;
        }
        true
    }
}

pub(crate) fn dialog(app: &App, thread: &ThreadRef) {
    let Some((send, commands)) = &app.get::<Review>().0 else { return };
    if send.thread != *thread {
        return;
    }
    let key = send.key();
    let title = t(app, "Let this project run its worktree commands?", &[]);
    Dialog::new(&key, title).alert().width(580.0).build(app, |mut dialog| {
        let c = &app.colors;
        let project = app.get::<Store>().project(&thread.environment, &send.place.project);
        let title = project.map_or(&*send.place.project, |it| it.title.as_str());
        let about = "{project} sets up worktree threads with its own commands from t3.json. \
                     They run on this environment's machine with your permissions, outside any \
                     agent sandbox. You are asked again whenever their text changes.";
        let description = t(app, about, &[("project", title.into())]);
        dialog = dialog.child(text(description).font(font::BODY).color(c.text_muted).wrap());
        for command in commands {
            let label =
                text(t(app, command.labels().1, &[])).font(font::SMALL).color(c.text_muted).wrap();
            let code = text(command.command.clone())
                .font(font::MONO)
                .color(c.text)
                .selectable(true)
                .w_full()
                .wrap();
            let code =
                col().w_full().px(10.0).py(8.0).radius(6.0).fill(c.row_highlight).child(code);
            dialog = dialog.child(col().w_full().gap(4.0).child(label).child(code));
        }
        let cancel = Button::new(t(app, "Cancel", &[]))
            .key(format!("{key}-cancel"))
            .autofocus()
            .on_press(dismiss);
        let id = send.id.clone();
        let approve = Button::new(t(app, "Approve and continue", &[]))
            .key(format!("{key}-approve"))
            .primary()
            .on_press(move |app, tx| approve(app, tx, &id));
        dialog.on_close(dismiss).action(cancel).action(approve)
    });
}

fn approve(app: &mut App, tx: &mut Tx, id: &Id) {
    let review = &mut app.get_mut::<Review>().0;
    let Some((send, commands)) = review.take_if(|(send, _)| &send.id == id) else {
        return;
    };
    close(app, tx, &send.key());
    if !send.current(app, tx) {
        return;
    }
    app.get_mut::<Composer>().finding.insert(send.thread.clone(), send.id.clone());
    let thread = send.thread.clone();
    let project = send.place.project.clone();
    layout::save(app, &thread.environment, &project, &commands, true, move |app, tx, result| {
        if !send.finish_wait(app, tx) {
            return;
        }
        match result {
            Ok(_) => super::send_ready(app, tx, &send.thread, send.how, Some(send.place)),
            Err(error) => fail(app, tx, &send.thread, error.to_string()),
        }
    });
}

fn dismiss(app: &mut App, tx: &mut Tx) {
    if let Some((send, _)) = app.get_mut::<Review>().0.take() {
        close(app, tx, &send.key());
    }
}

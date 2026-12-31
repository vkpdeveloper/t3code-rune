//! A key added on purpose stays in the dialog until its private file is ready.
use rune::{TextEdit, Tx, col};
use serde_json::json;
use t3_core::{App, ThreadRef};
use t3_prefs::t;
use t3_store::{Id, is_secret_name, new_id, saved_secret_text, saved_secrets};
use t3_ui::{Button, ButtonKind, Dialog, FieldSize, Toast};

use super::{Keys, Target, can_store, detect};
use crate::source::{Source, Sources, sources};
use crate::state::Requests;

const DIALOG: &str = "add-secret";

pub(crate) struct Adding {
    thread: ThreadRef,
    id: Id,
    source: Source,
    value: TextEdit,
    name: TextEdit,
    named: bool,
    busy: bool,
}

pub fn available(app: &App, thread: &ThreadRef) -> bool {
    can_store(app, thread)
        && app.environments.contains_key(&thread.environment)
        && t3_settings_connections::permission(app, &thread.environment, "orchestration:operate")
            == Some(true)
}

pub fn open(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    app.get_mut::<Requests>().adding = Some(Adding {
        thread: thread.clone(),
        id: new_id(),
        source: Source::default(),
        value: TextEdit::new("").secure(),
        name: TextEdit::default(),
        named: false,
        busy: false,
    });
    t3_ui::open(app, tx, DIALOG);
}

pub fn dismiss(app: &mut App, tx: &mut Tx, thread: &ThreadRef) {
    let adding = &mut app.get_mut::<Requests>().adding;
    if adding.take_if(|it| it.thread == *thread).is_some() {
        t3_ui::close(app, tx, DIALOG);
    }
}

fn state(app: &mut App) -> Option<&mut Adding> {
    app.get_mut::<Requests>().adding.as_mut()
}

pub(super) fn problem(name: &str, keys: &Keys, edit: &TextEdit) -> Option<&'static str> {
    if name.is_empty() {
        return None;
    }
    if detect::key(name).is_some() {
        return Some("Use a name instead of a secret value.");
    }
    if !is_secret_name(name) {
        return Some("Use letters, digits and underscores, starting with a letter or underscore.");
    }
    keys.taken(edit, name).then_some("This message already has a key with that name.")
}

impl Adding {
    fn ready(&self, app: &App, target: &impl Target, sources: &Sources) -> bool {
        let Some((keys, edit)) = target.draft(app) else { return false };
        let name = self.name.text.trim();
        if self.busy
            || self.thread != *target.thread()
            || !available(app, &self.thread)
            || name.is_empty()
            || problem(name, keys, edit).is_some()
        {
            return false;
        }
        if self.source.selected() {
            return self.source.reference(sources).is_some();
        }
        let value = self.value.text.trim();
        !value.is_empty() && value.chars().count() <= 4096 && value != name
    }
}

fn submit(app: &mut App, tx: &mut Tx, target: &impl Target) {
    let thread = target.thread();
    let sources = sources(app, thread, "pastedSecretReferences");
    let Some(form) = app.get::<Requests>().adding.as_ref() else { return };
    if !form.ready(app, target, &sources) {
        return;
    }
    let name = form.name.text.trim().to_owned();
    let input = if form.source.selected() {
        let Some(reference) = form.source.reference(&sources) else { return };
        json!({ "threadId": thread.thread, "reference": reference })
    } else {
        let value = form.value.text.trim();
        let found = detect::key(value);
        let value = found.as_ref().map_or(value, |key| key.value.as_str());
        json!({ "threadId": thread.thread, "value": value })
    };
    let id = form.id.clone();
    if let Some(form) = state(app) {
        form.busy = true;
    }
    tx.animated();
    let target = target.clone();
    app.call(&thread.environment, "secrets.storePasted", input, move |app, tx, reply| {
        // Closing or switching threads while the server was working cancels insertion.
        let Some(form) = state(app).filter(|form| form.id == id) else { return };
        form.busy = false;
        let saved = reply.ok().and_then(|result| {
            let words = saved_secret_text(&name, result["file"].as_str()?);
            (!saved_secrets(&words).is_empty()).then_some(words)
        });
        let Some(words) = saved else {
            // A raw server error could quote the value.
            let title = t(app, "Could not store the secret.", &[]);
            return t3_ui::toast(app, tx, Toast::error(title));
        };
        let Some((keys, edit)) = target.draft(app) else { return };
        if keys.taken(edit, &name) {
            return;
        }
        let at = edit.range().0;
        let space =
            if at == 0 || edit.text[..at].ends_with(char::is_whitespace) { "" } else { " " };
        dismiss(app, tx, target.thread());
        target.replace(app, tx, at..at, &format!("{space}{words} "));
    });
}

pub fn dialog(app: &App, target: impl Target) {
    let Some(form) =
        app.get::<Requests>().adding.as_ref().filter(|it| it.thread == *target.thread())
    else {
        return;
    };
    let note = "Kept out of chat, in a private file this agent's commands can read for 24 hours";
    Dialog::new(DIALOG, t(app, "Add a secret", &[]))
        .description(t(app, note, &[]))
        .width(448.0)
        .locked(form.busy)
        .on_close(|app, _| app.get_mut::<Requests>().adding = None)
        .build(app, |dialog| {
            let sources = sources(app, target.thread(), "pastedSecretReferences");
            let send = move |target| move |app: &mut App, tx: &mut Tx| submit(app, tx, &target);
            let label = t(app, "Value", &[]);
            let typed = t3_ui::input(&form.value, label.clone(), FieldSize::Lg)
                .placeholder(t(app, "Paste the secret", &[]))
                .secure()
                .max_len(4096)
                .autofocus()
                .disabled(form.busy)
                .on_edit_opt(|app: &mut App| state(app).map(|form| &mut form.value))
                .on_change(|app: &mut App, _| {
                    if let Some(form) = state(app).filter(|form| !form.named) {
                        let name =
                            detect::key(&form.value.text).map(|it| it.name).unwrap_or_default();
                        form.name = TextEdit::new(name);
                    }
                })
                .on_submit(send(target.clone()))
                .build(&app.kit)
                .key("secret-value");
            let value = form.source.field(
                app,
                DIALOG,
                &sources,
                typed,
                form.busy,
                |app| state(app).map(|form| &mut form.source),
                send(target.clone()),
            );
            let name_label = t(app, "Name", &[]);
            let name = t3_ui::input(&form.name, name_label.clone(), FieldSize::Lg)
                .placeholder("API_KEY")
                .disabled(form.busy)
                .on_edit_opt(|app: &mut App| state(app).map(|form| &mut form.name))
                .on_change(|app: &mut App, _| {
                    if let Some(form) = state(app) {
                        form.named = true;
                    }
                })
                .on_submit(send(target.clone()))
                .build(&app.kit)
                .key("secret-name");
            let issue = target
                .draft(app)
                .and_then(|(keys, edit)| problem(form.name.text.trim(), keys, edit))
                .map(|words| t(app, words, &[]));
            let fields = col()
                .w_full()
                .gap(12.0)
                .child(t3_ui::labelled(app, label, value, None))
                .child(t3_ui::labelled(app, name_label, name, issue.as_deref()));
            let cancel = Button::new(t(app, "Cancel", &[]))
                .key("cancel")
                .kind(ButtonKind::Ghost)
                .disabled(form.busy)
                .on_press({
                    let thread = target.thread().clone();
                    move |app, tx| dismiss(app, tx, &thread)
                });
            let add = Button::new(t(app, "Add to message", &[]))
                .key("add-to-message")
                .primary()
                .busy(form.busy)
                .disabled(!form.ready(app, &target, &sources))
                .on_press(send(target));
            dialog.child(fields).action(cancel).action(add)
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserved_names_include_files_already_in_the_message() {
        let file = "/tmp/secrets/files/0123456789abcdef0123456789abcdef";
        let edit = TextEdit::new(saved_secret_text("API_KEY", file));
        let keys = Keys::default();
        assert!(problem("API_KEY", &keys, &edit).is_some());
        assert!(problem("9KEY", &keys, &edit).is_some());
        assert!(problem("OTHER", &keys, &edit).is_none());
    }
}

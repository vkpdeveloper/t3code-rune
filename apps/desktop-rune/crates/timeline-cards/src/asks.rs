//! What the conversation asks of the person, as rows on the message box: a sign-in, a move to
//! another machine, a report to send, and work only the person can finish.

use t3_composer_layer::Item as Row;
use t3_core::{App, ThreadRef};
use t3_store::{Item, ItemBody, Store, ThreadDetail, Visibility};

use crate::now::{Stop, waits};
use crate::{feedback, move_request, tool_sign_in};

/// Every row, the oldest request first.
pub fn asks(app: &App, thread: &ThreadRef, is_stopping: bool, stop: Stop) -> Vec<Row> {
    let detail = app.get::<Store>().detail(thread);
    let items = detail.into_iter().flat_map(waiting);
    let rows = items.filter_map(|item| match &item.body {
        ItemBody::SystemNotice(notice) => tool_sign_in::row_of(app, thread, item, notice),
        ItemBody::HandoffRequest(request) => Some(move_request::row_of(app, thread, item, request)),
        ItemBody::FeedbackRequest(request) => Some(feedback::row_of(app, thread, item, request)),
        _ => None,
    });
    waits(app, thread, is_stopping, stop).into_iter().chain(rows).collect()
}

/// Whether the message box asks for this sign-in now.
pub(crate) fn is_asked(detail: &ThreadDetail, item: &Item) -> bool {
    waiting(detail).iter().any(|waiting| waiting.id == item.id)
}

/// The requests of this thread itself that are open.
fn waiting(detail: &ThreadDetail) -> Vec<&Item> {
    let own = detail.rows().iter().filter(|row| row.visibility == Visibility::Local);
    open(own.filter_map(|row| detail.item(&row.item)).map(AsRef::as_ref))
}

/// The server never closes a sign-in, so it is open until the person writes something else, and the
/// same server is asked for once.
fn open<'a>(items: impl Iterator<Item = &'a Item>) -> Vec<&'a Item> {
    let mut open: Vec<&Item> = Vec::new();
    for item in items {
        match &item.body {
            ItemBody::UserMessage(_) => open.retain(|item| server(item).is_none()),
            ItemBody::SystemNotice(_) if server(item).is_some() => {
                open.retain(|before| server(before) != server(item));
                open.push(item);
            }
            ItemBody::HandoffRequest(request) if &*request.handoff_status == "pending" => {
                open.push(item);
            }
            ItemBody::FeedbackRequest(request) if &*request.feedback_status == "pending" => {
                open.push(item);
            }
            _ => {}
        }
    }
    open
}

/// The server an item asks the person to sign in to.
fn server(item: &Item) -> Option<&str> {
    let ItemBody::SystemNotice(notice) = &item.body else { return None };
    let asks = notice.mcp_sign_in.as_ref().filter(|asks| asks["requested"] == true)?;
    asks["server"].as_str()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn opened(items: Vec<Value>) -> Vec<String> {
        let items = items.into_iter().enumerate().map(|(at, mut fields)| {
            fields["id"] = at.to_string().into();
            fields["threadId"] = "t".into();
            fields["status"] = "completed".into();
            Item::from_wire(fields).expect("an item")
        });
        let items: Vec<Item> = items.collect();
        open(items.iter()).iter().map(|item| item.id.to_string()).collect()
    }

    fn sign_in(server: &str) -> Value {
        let asks = json!({ "server": server, "requested": true });
        json!({ "type": "system_notice", "message": "", "mcpSignIn": asks })
    }

    fn wrote() -> Value {
        json!({ "type": "user_message", "messageId": "m", "text": "Go on." })
    }

    #[test]
    fn a_sign_in_is_open_until_the_person_writes() {
        assert_eq!(opened(vec![sign_in("a"), sign_in("b"), sign_in("a")]), ["1", "2"]);
        assert!(opened(vec![sign_in("a"), wrote()]).is_empty());
        assert_eq!(opened(vec![wrote(), sign_in("a")]), ["1"]);
        // Only a server the agent added for the person is a request.
        let asks = json!({ "server": "a" });
        let notice = json!({ "type": "system_notice", "message": "", "mcpSignIn": asks });
        assert!(opened(vec![notice]).is_empty());
    }

    #[test]
    fn a_move_and_a_report_wait_for_their_own_answer() {
        let to_move = |status| json!({ "type": "handoff_request", "handoffStatus": status });
        let report =
            |status| json!({ "type": "feedback_request", "feedbackStatus": status, "preview": {} });
        assert_eq!(opened(vec![to_move("pending"), report("pending"), wrote()]), ["0", "1"]);
        assert!(opened(vec![to_move("declined"), report("sent")]).is_empty());
    }
}

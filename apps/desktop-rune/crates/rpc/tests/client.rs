use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{Value, json};
use t3_rpc::{Client, RpcError, StreamEvent};
use tungstenite::{Message, WebSocket};

const WAIT: Duration = Duration::from_secs(5);

struct Server(WebSocket<TcpStream>);

impl Server {
    fn read(&mut self) -> Value {
        loop {
            if let Message::Text(text) = self.0.read().unwrap() {
                return serde_json::from_str(&text).unwrap();
            }
        }
    }
    fn send(&mut self, message: Value) {
        self.0.send(Message::text(message.to_string())).unwrap();
    }
}

fn start(
    serve: impl FnOnce(Server) + Send + 'static,
) -> (Client, Receiver<String>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("ws://{}/ws?wsTicket=t", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let stream = listener.accept().unwrap().0;
        stream.set_read_timeout(Some(WAIT)).unwrap();
        serve(Server(tungstenite::accept(stream).unwrap()));
    });
    let (closed, on_closed) = channel();
    let client = Client::connect(&url, move |why| closed.send(why).unwrap()).unwrap();
    (client, on_closed, server)
}

fn call(client: &Client, method: &str) -> Receiver<Result<Value, RpcError>> {
    let (tx, rx) = channel();
    client.call(method, json!({}), move |r| tx.send(r).unwrap());
    rx
}

#[test]
fn answers_match_their_requests_out_of_order() {
    let (client, _, server) = start(|mut s| {
        let (a, b) = (s.read(), s.read());
        assert_eq!((&a["tag"], &b["tag"]), (&json!("first"), &json!("second")));
        s.send(
            json!({ "_tag": "Exit", "requestId": b["id"], "exit": { "_tag": "Failure", "cause": [
            { "_tag": "Interrupt", "fiberId": 1 },
            { "_tag": "Fail", "error": { "message": "nope" } },
        ] } }),
        );
        s.send(json!([{ "_tag": "Exit", "requestId": a["id"], "exit": { "_tag": "Success", "value": 7 } }]));
    });
    let (first, second) = (call(&client, "first"), call(&client, "second"));
    assert_eq!(
        second.recv_timeout(WAIT).unwrap(),
        Err(RpcError::Failed(json!({ "message": "nope" })))
    );
    assert_eq!(first.recv_timeout(WAIT).unwrap(), Ok(json!(7)));
    server.join().unwrap();
}

#[test]
fn split_frames_join_and_each_chunk_is_acked() {
    let (client, _, server) = start(|mut s| {
        let id = s.read()["id"].clone();
        let long = "é".repeat(200_000);
        let frame = json!({ "_tag": "Chunk", "requestId": id, "values": [long] }).to_string();
        let mut cut = frame.len() / 2;
        while !frame.is_char_boundary(cut) {
            cut += 1;
        }
        s.0.send(Message::text(format!("\u{1e}{}", &frame[..cut]))).unwrap();
        s.0.send(Message::text(&frame[cut..])).unwrap();
        assert_eq!(s.read(), json!({ "_tag": "Ack", "requestId": id }));
        s.send(json!({ "_tag": "Chunk", "requestId": id, "values": [1, 2] }));
        assert_eq!(s.read(), json!({ "_tag": "Ack", "requestId": id }));
        assert_eq!(s.read(), json!({ "_tag": "Interrupt", "requestId": id }));
    });
    let (tx, rx) = channel();
    let subscription = client.subscribe("stream", json!({}), move |event| {
        if let StreamEvent::Values(values) = event {
            tx.send(values).unwrap();
        }
    });
    assert_eq!(rx.recv_timeout(WAIT).unwrap()[0].as_str().unwrap().chars().count(), 200_000);
    assert_eq!(rx.recv_timeout(WAIT).unwrap(), [json!(1), json!(2)]);
    drop(subscription);
    server.join().unwrap();
}

#[test]
fn a_lost_socket_fails_pending_and_later_calls() {
    let (client, closed, server) = start(|mut s| drop(s.read()));
    let pending = call(&client, "never");
    assert!(matches!(pending.recv_timeout(WAIT).unwrap(), Err(RpcError::Disconnected(_))));
    closed.recv_timeout(WAIT).unwrap();
    let later = call(&client, "later").recv_timeout(WAIT).unwrap();
    assert!(matches!(later, Err(RpcError::Disconnected(_))));
    server.join().unwrap();
}

#[test]
fn dropping_the_client_closes_the_socket() {
    let (client, closed, server) = start(|mut s| while s.0.read().is_ok() {});
    drop(client);
    closed.recv_timeout(WAIT).unwrap();
    server.join().unwrap();
}

#[test]
fn a_shared_worker_isolates_a_blocked_then_panicking_callback() {
    use std::collections::HashMap;

    // Discover two sockets on the same worker without depending on which
    // other tests happen to be dialing at the same time.
    let mut peers = Vec::new();
    let mut workers = HashMap::new();
    let mut pair = None;
    for index in 0..9 {
        let (client, closed, server) = start(|mut s| {
            while let Ok(message) = s.0.read() {
                if let Message::Text(text) = message {
                    let request: Value = serde_json::from_str(&text).unwrap();
                    s.send(json!({"_tag":"Exit", "requestId":request["id"],
                        "exit":{"_tag":"Success","value":request["tag"]}}));
                }
            }
        });
        let (tx, rx) = channel();
        client.call("which", Value::Null, move |result| {
            assert_eq!(result, Ok(json!("which")));
            tx.send(std::thread::current().id()).unwrap();
        });
        peers.push((client, closed, server));
        if let Some(other) = workers.insert(rx.recv_timeout(WAIT).unwrap(), index) {
            pair = Some((other, index));
            break;
        }
    }
    let (a, b) = pair.expect("workers should be shared");
    let (entered, blocked) = channel();
    let (release, wait) = channel();
    peers[a].0.call("block", Value::Null, move |_| {
        entered.send(()).unwrap();
        wait.recv_timeout(WAIT).unwrap();
        panic!("bad callback");
    });
    blocked.recv_timeout(WAIT).unwrap();
    let answer = call(&peers[b].0, "probe");
    let (sent, turn) = channel();
    peers[b].0.after_io(move || sent.send(()).unwrap());
    assert!(turn.try_recv().is_err());
    release.send(()).unwrap();
    assert!(peers[a].1.recv_timeout(WAIT).unwrap().contains("panicked"));
    turn.recv_timeout(WAIT).unwrap();
    assert_eq!(answer.recv_timeout(WAIT).unwrap(), Ok(json!("probe")));
    for (i, (client, closed, server)) in peers.into_iter().enumerate() {
        drop(client);
        if i != a {
            closed.recv_timeout(WAIT).unwrap();
        }
        server.join().unwrap();
    }
}

#[test]
fn a_buffered_burst_larger_than_one_turn_drains_in_order() {
    let (client, closed, server) = start(|mut s| {
        let id = s.read()["id"].clone();
        for n in 0..175 {
            let chunk = json!({"_tag":"Chunk", "requestId":id, "values":[n]});
            s.0.write(Message::text(chunk.to_string())).unwrap();
        }
        s.0.flush().unwrap();
        for _ in 0..175 {
            assert_eq!(s.read(), json!({"_tag":"Ack", "requestId":id}));
        }
    });
    let (tx, rx) = channel();
    let _subscription = client.subscribe("stream", Value::Null, move |event| {
        if let StreamEvent::Values(values) = event {
            tx.send(values).unwrap();
        }
    });
    for n in 0..175 {
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), [json!(n)]);
    }
    closed.recv_timeout(WAIT).unwrap();
    server.join().unwrap();
}

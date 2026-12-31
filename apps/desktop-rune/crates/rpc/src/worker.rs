//! Share nonblocking sockets. DNS, connection setup and TLS handshakes all finish
//! on the caller before the socket joins a worker.

use std::collections::HashMap;
use std::io;
use std::num::NonZeroUsize;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

use polling::{Event, Events, Poller};

use super::{Connection, RpcError, tcp};

type OnClose = Box<dyn FnOnce(String) + Send>;

pub(super) struct Worker {
    pub poller: Arc<Poller>,
    notices: Sender<Notice>,
}

enum Notice {
    Open(usize, Socket),
    Ready(usize),
    Stop,
}

struct Socket {
    connection: Box<Connection>,
    on_close: OnClose,
    due: Instant,
}

/// Lazily start a bounded number of workers. The last client on each lets it go.
pub(super) fn acquire() -> io::Result<(Arc<Worker>, usize)> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    static WORKERS: [Mutex<Weak<Worker>>; 4] = [const { Mutex::new(Weak::new()) }; 4];
    let key = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut slot = WORKERS[key % WORKERS.len()].lock().unwrap();
    if let Some(worker) = slot.upgrade() {
        return Ok((worker, key));
    }
    let poller = Arc::new(Poller::new()?);
    let (notices, inbox) = channel();
    let worker = Arc::new(Worker { poller: poller.clone(), notices });
    std::thread::Builder::new().name("t3-rpc".into()).spawn(move || run(poller, inbox))?;
    *slot = Arc::downgrade(&worker);
    Ok((worker, key))
}

impl Worker {
    pub fn open(
        &self,
        key: usize,
        connection: Box<Connection>,
        on_close: OnClose,
    ) -> io::Result<()> {
        let socket = Socket { connection, on_close, due: Instant::now() };
        self.notices
            .send(Notice::Open(key, socket))
            .map_err(|_| io::Error::other("socket worker stopped"))?;
        let _ = self.poller.notify();
        Ok(())
    }

    pub fn wake(&self, key: usize) {
        let _ = self.notices.send(Notice::Ready(key));
        let _ = self.poller.notify();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.notices.send(Notice::Stop);
        let _ = self.poller.notify();
    }
}

fn run(poller: Arc<Poller>, inbox: Receiver<Notice>) {
    let mut sockets = HashMap::<usize, Socket>::new();
    let mut events = Events::with_capacity(NonZeroUsize::new(64).unwrap());
    loop {
        let mut stop = false;
        for notice in inbox.try_iter() {
            match notice {
                Notice::Open(key, socket) => {
                    // SAFETY: the socket remains in this loop until finish removes
                    // it from the poller, before the stream is dropped.
                    let added = tcp(&socket.connection.socket)
                        .and_then(|stream| unsafe { poller.add(stream, Event::none(key)) });
                    if let Err(error) = added {
                        finish(socket, error.to_string());
                    } else {
                        sockets.insert(key, socket);
                    }
                }
                Notice::Ready(key) => {
                    if let Some(socket) = sockets.get_mut(&key) {
                        socket.due = Instant::now();
                    }
                }
                Notice::Stop => stop = true,
            }
        }
        for event in events.iter() {
            if let Some(socket) = sockets.get_mut(&event.key) {
                socket.due = Instant::now();
            }
        }
        events.clear();
        let now = Instant::now();
        let mut closed = Vec::new();
        let mut deadline = None::<Instant>;
        for (&key, socket) in &mut sockets {
            if socket.due <= now || stop {
                // A failed subscription callback must not tear down other machines.
                match catch_unwind(AssertUnwindSafe(|| socket.connection.pump(key))) {
                    Ok(Ok(due)) => socket.due = due,
                    Ok(Err(why)) => closed.push((key, why)),
                    Err(_) => closed.push((key, "socket callback panicked".into())),
                }
            }
            deadline = Some(deadline.map_or(socket.due, |at| at.min(socket.due)));
        }
        for (key, why) in closed {
            if let Some(socket) = sockets.remove(&key) {
                finish(socket, why);
            }
        }
        if stop {
            for (_, socket) in sockets.drain() {
                finish(socket, "closed by the app".into());
            }
            return;
        }
        let timeout = deadline.map(|at| at.saturating_duration_since(Instant::now()));
        if let Err(error) = poller.wait(&mut events, timeout) {
            for (_, socket) in sockets.drain() {
                finish(socket, error.to_string());
            }
            return;
        }
    }
}

fn finish(socket: Socket, why: String) {
    let Socket { mut connection, on_close, .. } = socket;
    if let Ok(stream) = tcp(&connection.socket) {
        let _ = connection.poller.delete(stream);
    }
    for (_, pending) in connection.pending.drain() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            pending.finish(Err(RpcError::Disconnected(why.clone())))
        }));
    }
    let _ = catch_unwind(AssertUnwindSafe(|| drop(connection)));
    let _ = catch_unwind(AssertUnwindSafe(|| on_close(why)));
}

//! Requests the client has cancelled.
//!
//! A client gives up on a request by sending `notifications/cancelled` with
//! its id. The server then stops the work as soon as it can and never answers
//! that request. stdin is read on a thread of its own (see main.rs), so the
//! notification is seen while the call it names is still running; requests
//! themselves still run one at a time, in order.
//!
//! The long waits (wait, wait_for, point_at, run_steps, run_script, listen,
//! speak, launch_app, a browser reply) ask `requested` as they go, mostly
//! through `user_stop::interrupted`, which also covers the person's own stop.

use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

/// What a tool returns when its request was cancelled. The client never sees
/// it: a cancelled request gets no answer. It ends run_steps and run_script.
pub const CANCELLED_TEXT: &str = "error: cancelled: the client cancelled this request";

struct Open {
    id: Value,
    running: bool,
    cancelled: bool,
}

/// The requests read from stdin and not finished yet, in the order they came.
#[derive(Default)]
pub struct Requests(Vec<Open>);

impl Requests {
    pub fn arrived(&mut self, id: &Value) {
        self.0.push(Open { id: id.clone(), running: false, cancelled: false });
    }

    /// Mark a request cancelled. An id that is unknown or already answered is
    /// ignored. True when the request is the one running now.
    pub fn cancel(&mut self, id: &Value) -> bool {
        match self.0.iter_mut().find(|open| open.id == *id && !open.cancelled) {
            Some(open) => {
                open.cancelled = true;
                open.running
            }
            None => false,
        }
    }

    /// Start a request. False when it was cancelled while it waited its turn:
    /// it must not run, and must not be answered.
    pub fn begin(&mut self, id: &Value) -> bool {
        let Some(at) = self.0.iter().position(|open| open.id == *id && !open.running) else {
            return true;
        };
        if self.0[at].cancelled {
            self.0.remove(at);
            return false;
        }
        self.0[at].running = true;
        true
    }

    /// End a request. False when it was cancelled meanwhile: no answer.
    pub fn finish(&mut self, id: &Value) -> bool {
        match self.0.iter().position(|open| open.id == *id && open.running) {
            Some(at) => !self.0.remove(at).cancelled,
            None => true,
        }
    }
}

static REQUESTS: Mutex<Requests> = Mutex::new(Requests(Vec::new()));
/// The running request was cancelled. Changed only while `REQUESTS` is held.
static RUNNING_CANCELLED: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Whether this thread is the one running the client's request.
    static SERVING: Cell<bool> = const { Cell::new(false) };
}

fn with_requests<T>(work: impl FnOnce(&mut Requests) -> T) -> T {
    work(&mut REQUESTS.lock().unwrap_or_else(|poison| poison.into_inner()))
}

/// A request was read from stdin.
pub fn arrived(id: &Value) {
    with_requests(|requests| requests.arrived(id));
}

/// The client sent `notifications/cancelled` for `id`.
pub fn cancel(id: &Value) {
    with_requests(|requests| {
        if requests.cancel(id) {
            RUNNING_CANCELLED.store(true, Ordering::SeqCst);
        }
    });
}

/// See `Requests::begin`.
pub fn begin(id: &Value) -> bool {
    with_requests(|requests| {
        let runs = requests.begin(id);
        RUNNING_CANCELLED.store(false, Ordering::SeqCst);
        SERVING.set(runs);
        runs
    })
}

/// See `Requests::finish`.
pub fn finish(id: &Value) -> bool {
    with_requests(|requests| {
        SERVING.set(false);
        RUNNING_CANCELLED.store(false, Ordering::SeqCst);
        requests.finish(id)
    })
}

/// The request running now was cancelled.
pub fn requested() -> bool {
    RUNNING_CANCELLED.load(Ordering::SeqCst)
}

/// `requested`, for work that other threads do too: a browser call this server
/// passes on for another MCP server is not part of our client's request.
pub fn requested_here() -> bool {
    SERVING.get() && requested()
}

#[cfg(test)]
mod tests {
    use super::Requests;
    use serde_json::json;

    #[test]
    fn a_running_request_is_cancelled_and_not_answered() {
        let mut requests = Requests::default();
        requests.arrived(&json!(1));
        assert!(requests.begin(&json!(1)));
        assert!(requests.cancel(&json!(1)), "it is the one running");
        assert!(!requests.finish(&json!(1)));
    }

    #[test]
    fn a_waiting_request_never_runs_once_cancelled() {
        let mut requests = Requests::default();
        requests.arrived(&json!(1));
        requests.arrived(&json!("b"));
        assert!(requests.begin(&json!(1)));
        assert!(!requests.cancel(&json!("b")), "the running request goes on");
        assert!(requests.finish(&json!(1)));
        assert!(!requests.begin(&json!("b")));
        // The id is free again.
        requests.arrived(&json!("b"));
        assert!(requests.begin(&json!("b")));
        assert!(requests.finish(&json!("b")));
    }

    #[test]
    fn unknown_and_answered_ids_are_ignored() {
        let mut requests = Requests::default();
        assert!(!requests.cancel(&json!(7)));
        requests.arrived(&json!(7));
        assert!(requests.begin(&json!(7)), "a cancel that came before the request does not count");
        assert!(!requests.cancel(&json!("7")), "a number and a string are different ids");
        assert!(requests.finish(&json!(7)));
        assert!(!requests.cancel(&json!(7)));
    }
}

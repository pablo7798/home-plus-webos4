//! The luna bus: calls, subscriptions and the service's own methods.
//!
//! On the TV it's the TV's libluna-service2 (`ls2`, loaded at run time as the launcher does); in tests it's a
//! bridge to the stand-in webOS the upstream tests script (`bridge`, `HOMEPLUS_LUNA_BRIDGE`).

use serde_json::{json, Value};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

pub mod bridge;
#[cfg(target_os = "linux")]
pub mod ls2;

/// An inbound request to one of the service's luna methods. `respond` may be called from any thread, later.
pub struct Request {
    pub method: String,
    pub sender: String,
    pub payload: Value,
    pub responder: Box<dyn FnOnce(Value) + Send>,
}

impl Request {
    pub fn respond(self, v: Value) {
        (self.responder)(v)
    }
}

pub type Handler = Arc<dyn Fn(Request) + Send + Sync>;

pub trait Bus: Send + Sync {
    /// One answer, to `cb` (on the bus's thread: keep it short).
    fn call(&self, uri: &str, params: &Value, cb: Box<dyn FnOnce(Value) + Send>);
    /// Every answer, to `cb`, until cancelled. Returns an id for `cancel`.
    fn subscribe(&self, uri: &str, params: &Value, cb: Box<dyn FnMut(Value) + Send>) -> u64;
    fn cancel(&self, id: u64);
    /// The service's own method (`ping`, `startup`, ...).
    fn register(&self, method: &str, handler: Handler);
}

static BUS: OnceLock<Arc<dyn Bus>> = OnceLock::new();

pub fn set(bus: Arc<dyn Bus>) {
    let _ = BUS.set(bus);
}

pub fn bus() -> &'static Arc<dyn Bus> {
    BUS.get().expect("luna bus not set up")
}

/// How long a call may go unanswered before it answers itself as a refusal (`HOMEPLUS_LUNA_TIMEOUT_MS`, 15 s).
pub fn timeout() -> Duration {
    static T: OnceLock<Duration> = OnceLock::new();
    *T.get_or_init(|| {
        Duration::from_millis(
            std::env::var("HOMEPLUS_LUNA_TIMEOUT_MS").ok().and_then(|s| s.parse().ok()).filter(|&n| n > 0).unwrap_or(15000),
        )
    })
}

/// A luna call's answer, waited for. One that never comes answers itself after `timeout()`, as the TV
/// answers a refusal, which every caller handles.
pub fn call(uri: &str, params: Value) -> Value {
    call_within(uri, params, timeout())
}

pub fn call_within(uri: &str, params: Value, within: Duration) -> Value {
    let (tx, rx) = mpsc::channel();
    bus().call(uri, &params, Box::new(move |v| {
        let _ = tx.send(v);
    }));
    match rx.recv_timeout(within) {
        Ok(v) => v,
        Err(_) => {
            if within == timeout() {
                crate::log::log(&["luna: no answer from", uri]);
            }
            json!({ "returnValue": false, "errorText": format!("no answer from {}", uri) })
        }
    }
}

/// Whether an answer says yes.
pub fn ok(v: &Value) -> bool {
    v.get("returnValue").and_then(Value::as_bool) == Some(true)
}

/// The error an answer gives, or a stand-in.
pub fn error_text(v: &Value) -> String {
    v.get("errorText")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| "luna call failed".to_string())
}

/// A subscription whose answers go to a channel; dropped, it's cancelled.
pub struct Subscription {
    id: u64,
    pub rx: Mutex<mpsc::Receiver<Value>>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        bus().cancel(self.id)
    }
}

pub fn subscribe_channel(uri: &str, params: Value) -> Subscription {
    let (tx, rx) = mpsc::channel();
    let id = bus().subscribe(uri, &params, Box::new(move |v| {
        let _ = tx.send(v);
    }));
    Subscription { id, rx: Mutex::new(rx) }
}

/// Sets the bus up: the bridge when tests name one, else the TV's own.
pub fn init(name: &str) -> Result<(), String> {
    if let Ok(addr) = std::env::var("HOMEPLUS_LUNA_BRIDGE") {
        let b = bridge::Bridge::connect(&addr)?;
        set(Arc::new(b));
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        let b = ls2::Ls2::start(name)?;
        set(Arc::new(b));
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = name;
        Err("no luna bus here: set HOMEPLUS_LUNA_BRIDGE".into())
    }
}

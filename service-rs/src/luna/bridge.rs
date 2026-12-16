//! Tests: the luna bus of the stand-in webOS the upstream tests script, over TCP (one JSON object a line).
//! The other end is `webos4/test-bridge/service.js`, which the test harness loads in place of the JS service.
//!
//! service -> bridge: {"op":"call"|"subscribe","id","uri","params"}, {"op":"cancel","id"},
//!                    {"op":"register","method"}, {"op":"respond","rid","payload"}
//! bridge -> service: {"op":"answer","id","payload"}, {"op":"request","rid","method","sender","payload"}

use super::{Bus, Handler, Request};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

enum Cb {
    Once(Box<dyn FnOnce(Value) + Send>),
    Many(Box<dyn FnMut(Value) + Send>),
}

pub struct Bridge {
    out: Arc<Mutex<TcpStream>>,
    pending: Arc<Mutex<HashMap<u64, Cb>>>,
    handlers: Arc<Mutex<HashMap<String, Handler>>>,
    next: AtomicU64,
}

impl Bridge {
    pub fn connect(addr: &str) -> Result<Bridge, String> {
        let s = TcpStream::connect(addr).map_err(|e| format!("luna bridge {addr}: {e}"))?;
        let _ = s.set_nodelay(true);
        let out = Arc::new(Mutex::new(s.try_clone().map_err(|e| e.to_string())?));
        let pending: Arc<Mutex<HashMap<u64, Cb>>> = Arc::default();
        let handlers: Arc<Mutex<HashMap<String, Handler>>> = Arc::default();
        let (p, h, o) = (pending.clone(), handlers.clone(), out.clone());
        std::thread::Builder::new()
            .name("luna-bridge".into())
            .spawn(move || {
                for line in BufReader::new(s).lines() {
                    let Ok(line) = line else { break };
                    let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
                    match m["op"].as_str() {
                        Some("answer") => {
                            let id = m["id"].as_u64().unwrap_or(0);
                            let payload = m["payload"].clone();
                            let mut map = p.lock().unwrap();
                            match map.remove(&id) {
                                Some(Cb::Once(f)) => {
                                    drop(map);
                                    f(payload);
                                }
                                Some(Cb::Many(mut f)) => {
                                    drop(map);
                                    f(payload);
                                    // kept unless cancelled meanwhile: put back only if still wanted
                                    let mut map = p.lock().unwrap();
                                    if !CANCELLED.lock().unwrap().contains(&id) {
                                        map.insert(id, Cb::Many(f));
                                    }
                                }
                                None => {}
                            }
                        }
                        Some("request") => {
                            let method = m["method"].as_str().unwrap_or("").to_string();
                            let handler = h.lock().unwrap().get(&method).cloned();
                            let rid = m["rid"].clone();
                            let o = o.clone();
                            let req = Request {
                                method,
                                sender: m["sender"].as_str().unwrap_or("").to_string(),
                                payload: m["payload"].clone(),
                                responder: Box::new(move |v| send(&o, json!({ "op": "respond", "rid": rid, "payload": v }))),
                            };
                            if let Some(handler) = handler {
                                std::thread::spawn(move || handler(req));
                            }
                        }
                        _ => {}
                    }
                }
                // the harness went: so does the service
                std::process::exit(0);
            })
            .map_err(|e| e.to_string())?;
        Ok(Bridge { out, pending, handlers, next: AtomicU64::new(1) })
    }
}

static CANCELLED: Mutex<Vec<u64>> = Mutex::new(Vec::new());

fn send(out: &Arc<Mutex<TcpStream>>, v: Value) {
    let mut s = out.lock().unwrap();
    let _ = s.write_all(format!("{v}\n").as_bytes());
}

impl Bus for Bridge {
    fn call(&self, uri: &str, params: &Value, cb: Box<dyn FnOnce(Value) + Send>) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.pending.lock().unwrap().insert(id, Cb::Once(cb));
        send(&self.out, json!({ "op": "call", "id": id, "uri": uri, "params": params }));
    }
    fn subscribe(&self, uri: &str, params: &Value, cb: Box<dyn FnMut(Value) + Send>) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.pending.lock().unwrap().insert(id, Cb::Many(cb));
        send(&self.out, json!({ "op": "subscribe", "id": id, "uri": uri, "params": params }));
        id
    }
    fn cancel(&self, id: u64) {
        CANCELLED.lock().unwrap().push(id);
        self.pending.lock().unwrap().remove(&id);
        send(&self.out, json!({ "op": "cancel", "id": id }));
    }
    fn register(&self, method: &str, handler: Handler) {
        self.handlers.lock().unwrap().insert(method.to_string(), handler);
        send(&self.out, json!({ "op": "register", "method": method }));
    }
}

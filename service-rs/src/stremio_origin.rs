//! Stremio Origin (tv.stremioorigin.app), a native Stremio for webOS (`service/stremio-origin.js`): OK on a Stremio
//! card opens a title by its launch link (1.2+); Play From Beginning goes through its phone-remote receiver, a
//! WebSocket on 127.0.0.1:8765, once Home+ is paired with it.

use base64::Engine;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

pub const APP: &str = "tv.stremioorigin.app";
const APPMGR: &str = "luna://com.webos.applicationManager";
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const CODE_MS: u64 = 120000;
const LINK_MAX: usize = 400;

fn receiver() -> (String, u16) {
    let r = crate::util::env("HOMEPLUS_STREMIO_ORIGIN").unwrap_or_else(|| "127.0.0.1:8765".into());
    let mut p = r.split(':');
    let host = p.next().unwrap_or("127.0.0.1").to_string();
    let port = p.next().and_then(|s| s.parse().ok()).filter(|&n| n > 0).unwrap_or(8765);
    (host, port)
}
fn reach_ms() -> u64 {
    crate::util::env("HOMEPLUS_STREMIO_ORIGIN_REACH_MS").and_then(|s| s.parse().ok()).filter(|&n| n > 0).unwrap_or(20000)
}
fn close_ms() -> u64 {
    crate::util::env("HOMEPLUS_STREMIO_ORIGIN_CLOSE_MS").and_then(|s| s.parse().ok()).filter(|&n| n > 0).unwrap_or(8000)
}

/// The link that opens item in Stremio Origin, or None for one it can't carry.
pub fn title_link(item: &Value) -> Option<String> {
    let s = |k: &str| item[k].as_str().unwrap_or("").to_string();
    let vid = if !s("videoId").is_empty() && item["videoId"] != item["id"] { s("videoId") } else { String::new() };
    let kind = if s("type").is_empty() { "movie".into() } else { s("type") };
    let mut parts = vec![kind, s("id")];
    if !vid.is_empty() {
        parts.push(vid);
    }
    let l = format!("stremio:///detail/{}", parts.join("/"));
    (parts.iter().all(|p| !p.is_empty() && !p.contains('/')) && l.len() < LINK_MAX).then_some(l)
}

fn version_on_disk(folder: &str) -> String {
    if folder.is_empty() {
        return String::new();
    }
    std::fs::read_to_string(std::path::Path::new(folder).join("appinfo.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["version"].as_str().map(str::to_string))
        .unwrap_or_default()
}

fn frame(op: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0x80 | op];
    if payload.len() < 126 {
        out.push(0x80 | payload.len() as u8);
    } else {
        out.push(0x80 | 126);
        out.push((payload.len() >> 8) as u8);
        out.push((payload.len() & 255) as u8);
    }
    let mask = crate::util::random_bytes(4);
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i & 3]));
    out
}

type Waiter = (Box<dyn Fn(&Value) -> bool + Send>, mpsc::Sender<Option<Value>>);

pub struct Conn {
    id: u64,
    sock: Mutex<TcpStream>,
    open: AtomicBool,
    authed: AtomicBool,
    waits: Mutex<Vec<Waiter>>,
}

impl Conn {
    fn send(&self, v: &Value) {
        if self.open.load(Ordering::SeqCst) {
            let _ = self.sock.lock().unwrap().write_all(&frame(1, v.to_string().as_bytes()));
        }
    }
    fn destroy(&self) {
        self.open.store(false, Ordering::SeqCst);
        let _ = self.sock.lock().unwrap().shutdown(std::net::Shutdown::Both);
    }
    /// The first message that test() takes, or None: none within ms, or the connection gone.
    fn wait(&self, test: impl Fn(&Value) -> bool + Send + 'static, ms: u64) -> Option<Value> {
        if !self.open.load(Ordering::SeqCst) {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        self.waits.lock().unwrap().push((Box::new(test), tx));
        rx.recv_timeout(std::time::Duration::from_millis(ms)).ok().flatten()
    }
}

static NEXT: AtomicU64 = AtomicU64::new(1);

fn read_loop(c: Arc<Conn>, mut sock: TcpStream, mut buf: Vec<u8>) {
    let mut chunk = [0u8; 8192];
    loop {
        // whole frames first
        loop {
            if buf.len() < 2 {
                break;
            }
            let mut n = (buf[1] & 127) as usize;
            let mut at = 2;
            if n == 126 {
                if buf.len() < 4 {
                    break;
                }
                n = u16::from_be_bytes([buf[2], buf[3]]) as usize;
                at = 4;
            } else if n == 127 {
                c.destroy();
                break;
            }
            if buf.len() < at + n {
                break;
            }
            let op = buf[0] & 15;
            let data = buf[at..at + n].to_vec();
            buf.drain(..at + n);
            if op == 9 {
                let _ = c.sock.lock().unwrap().write_all(&frame(10, &data));
            } else if op == 8 {
                let _ = c.sock.lock().unwrap().write_all(&frame(8, &data[..data.len().min(2)]));
                c.destroy();
            } else if op == 1 {
                let mut w = c.waits.lock().unwrap();
                if !w.is_empty() {
                    if let Ok(m) = serde_json::from_slice::<Value>(&data) {
                        w.retain(|(test, tx)| {
                            if test(&m) {
                                let _ = tx.send(Some(m.clone()));
                                false
                            } else {
                                true
                            }
                        });
                    }
                }
            }
        }
        match sock.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
        if !c.open.load(Ordering::SeqCst) {
            break;
        }
    }
    c.open.store(false, Ordering::SeqCst);
    for (_, tx) in c.waits.lock().unwrap().drain(..) {
        let _ = tx.send(None);
    }
    let mut s = S.lock().unwrap();
    if s.link.as_ref().map(|l| l.id) == Some(c.id) {
        s.link = None;
    }
    if s.pairing.as_ref().map(|p| p.0.id) == Some(c.id) {
        s.pairing = None;
    }
}

/// A connection to the receiver, upgraded to a WebSocket; None if nothing answers.
fn open(within_ms: u64) -> Option<Arc<Conn>> {
    let (host, port) = receiver();
    let key = base64::engine::general_purpose::STANDARD.encode(crate::util::random_bytes(16));
    let accept = base64::engine::general_purpose::STANDARD.encode(sha1_smol::Sha1::from(format!("{key}{GUID}")).digest().bytes());
    let addr = std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), port)).ok()?.next()?;
    let mut sock = TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(within_ms.clamp(50, 3000))).ok()?;
    let _ = sock.set_nodelay(true);
    let _ = sock.set_read_timeout(Some(std::time::Duration::from_millis(3000)));
    sock.write_all(format!("GET / HTTP/1.1\r\nHost: {host}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n").as_bytes()).ok()?;
    let mut buf = vec![];
    let mut chunk = [0u8; 4096];
    let end = loop {
        let n = sock.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    if !head.starts_with("HTTP/1.1 101 ") || !head.contains(&accept) {
        return None;
    }
    let rest = buf[end + 4..].to_vec();
    let _ = sock.set_read_timeout(None);
    let c = Arc::new(Conn { id: NEXT.fetch_add(1, Ordering::SeqCst), sock: Mutex::new(sock.try_clone().ok()?), open: AtomicBool::new(true), authed: AtomicBool::new(false), waits: Mutex::new(vec![]) });
    let cc = c.clone();
    std::thread::spawn(move || read_loop(cc, sock, rest));
    Some(c)
}

struct St {
    link: Option<Arc<Conn>>,
    pairing: Option<(Arc<Conn>, u64)>,
    asking: bool,
}
static S: Mutex<St> = Mutex::new(St { link: None, pairing: None, asking: false });
static ASKED: AtomicU64 = AtomicU64::new(0);

fn reach(wanted: &dyn Fn() -> bool) -> Option<Arc<Conn>> {
    let until = crate::util::now_ms() + reach_ms();
    loop {
        if let Some(l) = S.lock().unwrap().link.clone().filter(|l| l.open.load(Ordering::SeqCst)) {
            return Some(l);
        }
        if let Some(c) = open(until.saturating_sub(crate::util::now_ms()).max(50)) {
            S.lock().unwrap().link = Some(c.clone());
            return Some(c);
        }
        if crate::util::now_ms() > until || !wanted() {
            return None;
        }
        crate::util::sleep_ms(500);
    }
}

fn token() -> Option<String> {
    crate::config::read().get("stremioOriginToken").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// Home+ forgets its token.
pub fn forget(why: &str) {
    let had = crate::config::update(|c| c.remove("stremioOriginToken").map(|v| crate::util::truthy(&v)).unwrap_or(false)).unwrap_or(false);
    if had {
        crate::log!("stremio origin: unpaired", why);
    }
    let l = {
        let mut s = S.lock().unwrap();
        s.pairing = None;
        s.link.clone()
    };
    if let Some(l) = l {
        l.destroy();
    }
}

/// Some(true), Some(false) for 'denied', None for gone.
fn hello(c: &Conn) -> Option<bool> {
    if c.authed.load(Ordering::SeqCst) {
        return Some(true);
    }
    let Some(t) = token() else { return Some(false) };
    c.send(&json!({ "t": "hello", "token": t }));
    let m = c.wait(|x| x["t"] == "ready" || x["t"] == "denied", 5000)?;
    if m["t"] == "ready" {
        c.authed.store(true, Ordering::SeqCst);
        return Some(true);
    }
    forget("(Stremio Origin no longer knew it)");
    Some(false)
}

pub fn status() -> Value {
    let s = S.lock().unwrap();
    let pairing = s.pairing.as_ref().map(|(c, at)| c.open.load(Ordering::SeqCst) && crate::util::now_ms() - at < CODE_MS).unwrap_or(false);
    json!({ "paired": token().is_some(), "pairing": pairing, "asking": s.asking })
}

/// Asks the app for a code, which it shows on its own screen.
pub fn pair() -> Value {
    let run = ASKED.fetch_add(1, Ordering::SeqCst) + 1;
    S.lock().unwrap().asking = true;
    let c = reach(&|| ASKED.load(Ordering::SeqCst) == run);
    if ASKED.load(Ordering::SeqCst) == run {
        S.lock().unwrap().asking = false;
    }
    if ASKED.load(Ordering::SeqCst) != run {
        return json!({ "error": "cancelled" });
    }
    let Some(c) = c else { return json!({ "error": "unreachable" }) };
    c.send(&json!({ "t": "pair" }));
    let at = crate::util::now_ms();
    S.lock().unwrap().pairing = Some((c.clone(), at));
    let m = c.wait(|x| x["t"] == "error", 800);
    let still = S.lock().unwrap().pairing.as_ref().map(|(p, a)| p.id == c.id && *a == at).unwrap_or(false);
    if !still {
        return json!({ "error": "cancelled" });
    }
    if let Some(m) = m {
        S.lock().unwrap().pairing = None;
        return json!({ "error": if m["msg"] == "locked" { "locked" } else { "unreachable" } });
    }
    crate::log::log(&["stremio origin: its code is on its screen"]);
    json!({})
}

/// The code, as typed in Home+.
pub fn code(digits: &str) -> Value {
    let p = S.lock().unwrap().pairing.clone();
    let Some((c, at)) = p.filter(|(c, at)| c.open.load(Ordering::SeqCst) && crate::util::now_ms() - at <= CODE_MS) else {
        S.lock().unwrap().pairing = None;
        return json!({ "error": "expired" });
    };
    let _ = at;
    c.send(&json!({ "t": "pair", "code": digits }));
    let m = c.wait(|x| x["t"] == "paired" || x["t"] == "error", 5000);
    if let Some(m) = &m {
        let tok = m["token"].as_str().unwrap_or("");
        if m["t"] == "paired" && tok.len() == 32 && tok.chars().all(|ch| ch.is_ascii_digit() || ('a'..='f').contains(&ch)) {
            S.lock().unwrap().pairing = None;
            let t = tok.to_string();
            let _ = crate::config::update(|cfg| {
                cfg.insert("stremioOriginToken".into(), Value::from(t));
            });
            crate::log::log(&["stremio origin: paired"]);
            hello(&c);
            return json!({ "paired": true });
        }
        if m["msg"] == "wrong code" {
            return json!({ "error": "wrong" });
        }
    }
    S.lock().unwrap().pairing = None;
    json!({ "error": if m.map(|m| m["msg"] == "locked").unwrap_or(false) { "locked" } else { "expired" } })
}

pub fn cancel() {
    ASKED.fetch_add(1, Ordering::SeqCst);
    let p = {
        let mut s = S.lock().unwrap();
        s.asking = false;
        s.pairing.take()
    };
    if let Some((c, _)) = p {
        if !c.authed.load(Ordering::SeqCst) {
            c.destroy();
        }
    }
}

/// Has the app play a Continue Watching title.
pub fn play(item: &Value, from_start: bool, wanted: &dyn Fn() -> bool) -> Value {
    if token().is_none() {
        return json!({ "played": false, "unpaired": true });
    }
    let Some(c) = reach(wanted) else { return json!({ "played": false }) };
    if !wanted() {
        return json!({ "played": false });
    }
    match hello(&c) {
        Some(false) => return json!({ "played": false, "unpaired": true }),
        None => return json!({ "played": false }),
        Some(true) => {}
    }
    if !wanted() {
        return json!({ "played": false });
    }
    let t = crate::util::truthy;
    let pos = if from_start { 0.0 } else { item["position"].as_f64().unwrap_or(0.0).floor().max(0.0) };
    let id = item["id"].clone();
    c.send(&json!({
        "t": "playbest", "title": if t(&item["name"]) { item["name"].clone() } else { json!("") }, "pos": crate::media_server::num(pos),
        "meta": {
            "type": if t(&item["type"]) { item["type"].clone() } else { json!("movie") }, "id": id,
            "vid": if t(&item["videoId"]) { item["videoId"].clone() } else { id.clone() },
            "poster": if t(&item["poster"]) { item["poster"].clone() } else { json!("") },
            "background": if t(&item["background"]) { item["background"].clone() } else { json!("") },
            "logo": if t(&item["logo"]) { item["logo"].clone() } else { json!("") },
            "season": if t(&item["season"]) { item["season"].clone() } else { json!(0) },
            "episode": if t(&item["episode"]) { item["episode"].clone() } else { json!(0) }
        }
    }));
    let idc = id.clone();
    let m = c.wait(move |x| x["t"] == "error" || (x["t"] == "state" && x["s"] != "idle" && x["id"] == idc), 10000);
    let what = match &m {
        Some(m) if m["t"] == "state" => m["s"].as_str().unwrap_or("").to_string(),
        Some(m) => format!("refused ({})", m["msg"].as_str().unwrap_or("")),
        None => "no answer".into(),
    };
    crate::log!("stremio origin: play", if t(&item["videoId"]) { item["videoId"].clone() } else { id }, what);
    json!({ "played": m.map(|m| m["t"] == "state").unwrap_or(false) })
}

/// Whether the app installed opens a title named at its launch: 1.2 and later.
pub fn takes_links() -> bool {
    let r = crate::luna::call(&format!("{APPMGR}/getAppInfo"), json!({ "id": APP }));
    let info = &r["appInfo"];
    let disk = version_on_disk(info["folderPath"].as_str().unwrap_or(""));
    let v = if disk.is_empty() { info["version"].as_str().unwrap_or("").to_string() } else { disk };
    let re = regex_lite::Regex::new(r"^(\d+)\.(\d+)").unwrap();
    match re.captures(&v) {
        None => true,
        Some(m) => {
            let (a, b): (u64, u64) = (m[1].parse().unwrap_or(0), m[2].parse().unwrap_or(0));
            a > 1 || (a == 1 && b >= 2)
        }
    }
}

fn running() -> bool {
    let r = crate::luna::call(&format!("{APPMGR}/running"), json!({}));
    r["returnValue"] != json!(false) && r["running"].as_array().map(|l| l.iter().any(|x| x["id"] == APP)).unwrap_or(false)
}

/// Before a launch with a link: the app closed if it runs, and waited for till it has stopped.
pub fn closed(wanted: &dyn Fn() -> bool) -> bool {
    if !running() {
        return wanted();
    }
    crate::log::log(&["stremio origin: closing it, to open it with the title (it reads one only as it starts)"]);
    crate::luna::call(&format!("{APPMGR}/closeByAppId"), json!({ "id": APP }));
    let until = crate::util::now_ms() + close_ms();
    while wanted() && running() {
        if crate::util::now_ms() > until {
            crate::log!("stremio origin: still running", json!(close_ms()), "ms after it was closed");
            break;
        }
        crate::util::sleep_ms(150);
    }
    wanted()
}

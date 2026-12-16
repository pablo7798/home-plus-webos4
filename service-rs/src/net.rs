//! HTTP and HTTPS (`service/net.js`, and the service's own `https.request`/`https.get` uses).
//!
//! `request_json` resolves `(status, json)` and never fails for an HTTP error status; network errors, timeouts and
//! replies cut short fail. In the preview and tests (`HOMEPLUS_PREVIEW`), every https request goes to the harness's
//! stand-ins over `HOMEPLUS_PREVIEW_HTTPS_BRIDGE`, as the harness patched Node's `https` for the JS service.

use crate::error::{Fail, Res};
use base64::Engine;
use serde_json::{json, Value};
use std::io::Read;
use std::net::{SocketAddr, ToSocketAddrs};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// `https.request`: APIs
    Request,
    /// `https.get`: pictures
    Get,
}

pub struct Req {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    pub kind: Kind,
    /// refuse a host whose address is this TV's own (`lookupOffTV`)
    pub off_tv: bool,
    /// a body that streams: `timeout` is for connecting and for each read, not for the whole request
    pub streaming: bool,
}

impl Req {
    pub fn new(method: &str, url: &str) -> Req {
        Req { method: method.into(), url: url.into(), headers: vec![], body: None, timeout: Duration::from_secs(10), kind: Kind::Request, off_tv: false, streaming: false }
    }
    pub fn header(mut self, k: &str, v: &str) -> Req {
        self.headers.push((k.into(), v.into()));
        self
    }
    pub fn timeout_ms(mut self, ms: u64) -> Req {
        self.timeout = Duration::from_millis(ms);
        self
    }
    pub fn body(mut self, b: Vec<u8>) -> Req {
        self.body = Some(b);
        self
    }
    pub fn kind(mut self, k: Kind) -> Req {
        self.kind = k;
        self
    }
    pub fn streaming(mut self) -> Req {
        self.streaming = true;
        self
    }
    pub fn off_tv(mut self) -> Req {
        self.off_tv = true;
        self
    }
}

pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Box<dyn Read + Send>,
}

impl Resp {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    /// The whole body, at most `cap` bytes (more is an error: the JS kept 4 MB of a JSON reply).
    pub fn bytes(mut self, cap: usize) -> Res<Vec<u8>> {
        let mut out = vec![];
        (&mut self.body).take(cap as u64 + 1).read_to_end(&mut out).map_err(|e| Fail::new(format!("connection closed before the reply was complete: {e}")))?;
        out.truncate(cap);
        Ok(out)
    }
}

pub fn preview() -> bool {
    std::env::var_os("HOMEPLUS_PREVIEW").is_some()
}

/// Whether a URL's host is this TV, where its own services answer: localhost, 127.0.0.0/8, 0.0.0.0/8, :: and ::1,
/// however a URL writes them, IPv4-mapped included.
pub fn on_this_tv(host: &str) -> bool {
    let h = host.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.').to_lowercase();
    if h == "localhost" || h.ends_with(".localhost") {
        return true;
    }
    let v4 = |s: &str| {
        let p: Vec<&str> = s.split('.').collect();
        p.len() == 4 && p.iter().all(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_digit())) && (p[0] == "127" || p[0] == "0")
    };
    if v4(&h) {
        return true;
    }
    if h == "::" || h == "::1" {
        return true;
    }
    if let Some(rest) = h.strip_prefix("::ffff:") {
        if v4(rest) {
            return true;
        }
        // ::ffff:7fxx:x or ::ffff:x:x (0.0.0.0/8 as hex)
        let parts: Vec<&str> = rest.split(':').collect();
        if parts.len() == 2 && parts[1].len() <= 4 && parts[1].chars().all(|c| c.is_ascii_hexdigit()) {
            let a = parts[0];
            let hex = a.chars().all(|c| c.is_ascii_hexdigit());
            return hex && ((a.len() == 4 && a.starts_with("7f")) || (a.len() <= 2));
        }
    }
    false
}

fn parse_host(url: &str) -> Option<(String, String)> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let host = if authority.starts_with('[') {
        authority.split(']').next().map(|h| format!("{h}]")).unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or("").to_string()
    };
    Some((scheme.to_lowercase(), host))
}

pub fn host_of(url: &str) -> String {
    parse_host(url).map(|(_, h)| h).unwrap_or_default()
}

/// Refuses DNS answers that are this TV (a public name pointed at 127.0.0.1 can't reach the TV's own services).
struct OffTv;
impl ureq::Resolver for OffTv {
    fn resolve(&self, netloc: &str) -> std::io::Result<Vec<SocketAddr>> {
        if let Ok(a) = netloc.parse::<SocketAddr>() {
            return Ok(vec![a]); /* an address as it's written: pictureURL has looked at it (only a name is looked up) */
        }
        let addrs: Vec<SocketAddr> = netloc.to_socket_addrs()?.collect();
        if addrs.iter().any(|a| on_this_tv(&a.ip().to_string())) {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "refused: an address on this TV"));
        }
        Ok(addrs)
    }
}

/// Sends a request; any status is a reply.
pub fn send(req: Req) -> Res<Resp> {
    let Some((scheme, host)) = parse_host(&req.url) else { return Err(Fail::new(format!("bad URL: {}", req.url))) };
    if scheme != "http" && scheme != "https" {
        return Err(Fail::new(format!("unsupported URL: {}", req.url)));
    }
    if scheme == "https" && preview() {
        if let Some(b) = crate::util::env("HOMEPLUS_PREVIEW_HTTPS_BRIDGE") {
            return through_bridge(&b, req);
        }
    }
    let mut agent = ureq::AgentBuilder::new().redirects(0).user_agent("HomePlus (webOS)");
    agent = if req.streaming { agent.timeout_connect(req.timeout).timeout_read(req.timeout) } else { agent.timeout(req.timeout) };
    if req.off_tv {
        agent = agent.resolver(OffTv);
    }
    let agent = agent.build();
    let mut r = agent.request(&req.method, &req.url);
    for (k, v) in &req.headers {
        r = r.set(k, v);
    }
    let result = match &req.body {
        Some(b) => r.send_bytes(b),
        None => r.call(),
    };
    let resp = match result {
        Ok(resp) => resp,
        Err(ureq::Error::Status(_, resp)) => resp,
        Err(ureq::Error::Transport(t)) => {
            let msg = t.to_string();
            let m = if msg.contains("timed out") || msg.contains("Timeout") { format!("timed out: {host}") } else { msg };
            return Err(Fail::new(m));
        }
    };
    let status = resp.status();
    let headers = resp.headers_names().into_iter().filter_map(|n| resp.header(&n).map(|v| (n.clone(), v.to_string()))).collect();
    Ok(Resp { status, headers, body: Box::new(resp.into_reader()) })
}

fn through_bridge(bridge: &str, req: Req) -> Res<Resp> {
    let path = if req.kind == Kind::Get { "/get" } else { "/request" };
    let headers: serde_json::Map<String, Value> = req.headers.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect();
    let body = json!({
        "url": req.url, "method": req.method, "headers": headers,
        "body": req.body.as_ref().map(|b| String::from_utf8_lossy(b).into_owned())
    });
    let r = ureq::AgentBuilder::new().timeout(req.timeout.max(Duration::from_secs(20))).build()
        .post(&format!("{bridge}{path}"))
        .send_string(&body.to_string())
        .map_err(|e| match e {
            ureq::Error::Status(_, r) => Fail::new(r.into_string().unwrap_or_else(|_| "bridge error".into())),
            ureq::Error::Transport(t) => Fail::new(t.to_string()),
        })?;
    let v: Value = serde_json::from_str(&r.into_string().map_err(|e| Fail::new(e.to_string()))?)?;
    let data = base64::engine::general_purpose::STANDARD.decode(v["body"].as_str().unwrap_or("")).unwrap_or_default();
    let headers = v["headers"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))).collect()).unwrap_or_default();
    Ok(Resp { status: v["status"].as_u64().unwrap_or(200) as u16, headers, body: Box::new(std::io::Cursor::new(data)) })
}

/// JSON over HTTP or HTTPS: `(status, json)`, json None when the body isn't JSON.
pub fn request_json(method: &str, url: &str, headers: &[(&str, &str)], body: Option<&Value>, timeout_ms: u64) -> Res<(u16, Option<Value>)> {
    let data = body.map(|b| match b {
        Value::String(s) => s.clone().into_bytes(),
        other => other.to_string().into_bytes(),
    });
    request_raw(method, url, headers, data, timeout_ms)
}

/// As `request_json`, the body given as it's sent (a form, say).
pub fn request_raw(method: &str, url: &str, headers: &[(&str, &str)], data: Option<Vec<u8>>, timeout_ms: u64) -> Res<(u16, Option<Value>)> {
    let mut req = Req::new(method, url).timeout_ms(timeout_ms).header("Accept", "application/json").header("User-Agent", "HomePlus (webOS)");
    // the caller's headers win (Object.assign order)
    for (k, v) in headers {
        req.headers.retain(|(hk, _)| !hk.eq_ignore_ascii_case(k));
        req.headers.push((k.to_string(), v.to_string()));
    }
    if let Some(d) = data.filter(|d| !d.is_empty()) {
        if !req.headers.iter().any(|(k, _)| k == "Content-Type") {
            req.headers.push(("Content-Type".into(), "application/json".into()));
        }
        req.headers.push(("Content-Length".into(), d.len().to_string()));
        req = req.body(d);
    }
    let host = host_of(url);
    let resp = send(req)?;
    let status = resp.status;
    let buf = resp.bytes(4 * 1024 * 1024).map_err(|_| Fail::new(format!("connection closed before the reply was complete: {host}")))?;
    let json = if buf.is_empty() { None } else { serde_json::from_slice(&buf).ok() };
    Ok((status, json))
}

/// `postJSON`: POSTs JSON over `https.request` and parses the reply, which must be JSON.
pub fn post_json(url: &str, body: &Value) -> Res<Value> {
    let data = body.to_string().into_bytes();
    let req = Req::new("POST", url)
        .timeout_ms(15000)
        .header("Content-Type", "application/json")
        .header("Content-Length", &data.len().to_string())
        .body(data);
    let resp = send(req)?;
    let buf = resp.bytes(16 * 1024 * 1024).map_err(|_| Fail::new(format!("Connection closed before the reply was complete: {url}")))?;
    serde_json::from_slice(&buf).map_err(|_| Fail::new(format!("Bad response from {url}")))
}

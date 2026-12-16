//! Release checks and notices (`service/updates.js`, `update-release.js`): the latest Home+ in the Homebrew
//! Channel's app list. A release is installed in the Homebrew Channel, never from here. And About's QR codes
//! (`service/about.js`).

use crate::error::{Fail, Res};
use crate::lang::tr;
use serde_json::{json, Map, Value};
use std::sync::Mutex;

pub const APP: &str = "com.github.pbalazaar.homeplus";
const LATEST: &str = "https://repo.webosbrew.org/api/apps/com.github.pbalazaar.homeplus/releases/latest.json";
const DAY: u64 = 24 * 60 * 60 * 1000;
const RETRY: u64 = 60 * 60 * 1000;
const PROJECT: &str = "https://github.com/pbalazaar/home-plus";

pub fn version(v: &Value) -> Res<[u64; 3]> {
    let bad = || Fail::new("Invalid stable version");
    let s = v.as_str().ok_or_else(bad)?;
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 3 {
        return Err(bad());
    }
    let mut out = [0u64; 3];
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) || (p.len() > 1 && p.starts_with('0')) {
            return Err(bad());
        }
        let n: u64 = p.parse().map_err(|_| bad())?;
        if n > 999_999 {
            return Err(bad());
        }
        out[i] = n;
    }
    Ok(out)
}

pub fn compare_versions(a: &str, b: &str) -> Res<i32> {
    let (x, y) = (version(&Value::from(a))?, version(&Value::from(b))?);
    Ok(x.cmp(&y) as i32)
}

pub fn plain(v: &str, limit: usize) -> String {
    v.chars().filter(|&c| !((c as u32) <= 8 || ((c as u32) >= 0x0b && (c as u32) <= 0x1f) || c as u32 == 0x7f)).take(limit).collect()
}

fn fetch_release() -> Res<String> {
    if crate::net::preview() {
        let mode = std::env::var("HOMEPLUS_PREVIEW_UPDATES").unwrap_or_default();
        if mode.is_empty() {
            return Err(Fail::new("Update checks are offline in the default preview."));
        }
        if mode == "checking" {
            crate::util::sleep_ms(10000);
        }
        if mode == "error" {
            return Err(Fail::new("Preview release server unavailable"));
        }
        return Ok("99.0.0".into());
    }
    let req = crate::net::Req::new("GET", LATEST).timeout_ms(30000).header("Accept", "application/json").header("User-Agent", "HomePlus-Updater");
    let resp = crate::net::send(req).map_err(|e| if e.message.starts_with("timed out") { Fail::new("Update request timed out") } else { e })?;
    if resp.status != 200 {
        return Err(crate::problem!("Release check returned HTTP %d", resp.status));
    }
    let body = resp.bytes(1024 * 1024 + 1).map_err(|_| Fail::new("Incomplete release response"))?;
    if body.len() > 1024 * 1024 {
        return Err(Fail::new("Release response exceeds size limit"));
    }
    let entry: Value = serde_json::from_slice(&body)?;
    let m = &entry["manifest"];
    if entry["id"] != APP || m["id"] != APP {
        return Err(Fail::new("No Home+ release in the Homebrew Channel"));
    }
    version(&m["version"])?;
    Ok(m["version"].as_str().unwrap().to_string())
}

struct State {
    candidate: Option<String>,
    checking: bool,
    failed: Option<Fail>,
    view: Map<String, Value>,
}

static S: Mutex<Option<State>> = Mutex::new(None);
static CLOSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut g = S.lock().unwrap();
    f(g.get_or_insert_with(|| State {
        candidate: None,
        checking: false,
        failed: None,
        view: json!({ "returnValue": true, "currentVersion": crate::service::VERSION, "upstreamVersion": "", "phase": "idle",
            "automatic": false, "prompt": false, "ignoredVersion": "", "title": "Home+ Updates", "summary": "", "message": "" })
            .as_object()
            .unwrap()
            .clone(),
    }))
}

fn prefs() -> Map<String, Value> {
    crate::config::read().get("updates").and_then(Value::as_object).cloned().unwrap_or_default()
}

fn save(values: Value) {
    let _ = crate::config::update(|c| {
        let mut u = c.get("updates").and_then(Value::as_object).cloned().unwrap_or_default();
        for (k, v) in values.as_object().unwrap() {
            u.insert(k.clone(), v.clone());
        }
        c.insert("updates".into(), Value::Object(u));
    });
}

fn ignored(p: &Map<String, Value>) -> String {
    let v = p.get("ignoredVersion").cloned().unwrap_or(Value::Null);
    if version(&v).is_ok() { v.as_str().unwrap().to_string() } else { String::new() }
}

pub fn automatic() -> bool {
    prefs().get("automatic") == Some(&json!(true))
}

pub fn state() -> Value {
    let p = prefs();
    let ig = ignored(&p);
    with(|s| {
        let mut v = s.view.clone();
        let up = v["upstreamVersion"].as_str().unwrap_or("").to_string();
        v.insert("title".into(), Value::from(tr(v["title"].as_str().unwrap_or(""))));
        let summary = v["summary"].as_str().unwrap_or("").to_string();
        v.insert("summary".into(), Value::from(if summary.is_empty() { String::new() } else { crate::tr!(&summary, up) }));
        let message = match &s.failed {
            Some(f) => plain(&f.shown(), 4000),
            None => tr(v["message"].as_str().unwrap_or("")),
        };
        v.insert("message".into(), Value::from(message));
        let auto = p.get("automatic") == Some(&json!(true));
        v.insert("automatic".into(), Value::Bool(auto));
        v.insert("ignoredVersion".into(), Value::from(ig.clone()));
        let prompt = s.candidate.as_ref().map(|c| !s.checking && auto && (ig.is_empty() || compare_versions(c, &ig).unwrap_or(0) > 0)).unwrap_or(false);
        v.insert("prompt".into(), Value::Bool(prompt));
        Value::Object(v)
    })
}

fn show(s: &mut State, version: &str) {
    s.candidate = Some(version.to_string());
    s.view.insert("upstreamVersion".into(), Value::from(version));
    s.view.insert("phase".into(), Value::from("ready"));
    s.view.insert("title".into(), Value::from("Home+ Update Available"));
    s.view.insert("summary".into(), Value::from("Home+ %s is in the Homebrew Channel."));
    s.view.insert("message".into(), Value::from("To update, choose Home+ there and press Update."));
}

fn check() {
    if check_begin() {
        std::thread::spawn(check_run);
    }
}

/// The check marked as under way: false if one is already.
fn check_begin() -> bool {
    with(|s| {
        if s.checking {
            return false;
        }
        s.checking = true;
        s.failed = None;
        s.view.insert("phase".into(), Value::from("checking"));
        s.view.insert("message".into(), Value::from("Checking releases"));
        true
    })
}

fn check_run() {
    {
        match fetch_release() {
            Ok(v) => {
                with(|s| {
                    if compare_versions(&v, crate::service::VERSION).unwrap_or(0) <= 0 {
                        s.candidate = None;
                        s.view.insert("upstreamVersion".into(), Value::from(v.clone()));
                        s.view.insert("phase".into(), Value::from("idle"));
                        s.view.insert("title".into(), Value::from("Home+ Updates"));
                        s.view.insert("summary".into(), Value::from(""));
                        s.view.insert("message".into(), Value::from("Home+ is up to date"));
                    } else {
                        show(s, &v);
                    }
                });
                let at = crate::util::now_ms();
                save(json!({ "lastCheck": at, "nextCheck": at + DAY, "cached": { "id": APP, "version": v } }));
            }
            Err(e) => {
                with(|s| {
                    s.candidate = None;
                    s.view.insert("phase".into(), Value::from("error"));
                    s.view.insert("title".into(), Value::from("Home+ Update Status"));
                    s.view.insert("summary".into(), Value::from(""));
                    s.view.insert("message".into(), Value::from(plain(&e.message, 4000)));
                    s.failed = Some(e);
                });
                save(json!({ "nextCheck": crate::util::now_ms() + RETRY }));
            }
        }
        with(|s| s.checking = false);
    }
}

pub fn init() {
    let cached = prefs().get("cached").cloned().unwrap_or(Value::Null);
    if cached["id"] == APP {
        if let Ok(_) = version(&cached["version"]) {
            let v = cached["version"].as_str().unwrap().to_string();
            if compare_versions(&v, crate::service::VERSION).unwrap_or(0) > 0 {
                with(|s| show(s, &v));
            }
        }
    }
}

pub fn act(body: &Value) -> Res<Value> {
    log_act(body); /* (the preview logs each action asked for, as it comes) */
    if !body.is_object() {
        return Err(Fail::new("Invalid update action"));
    }
    match body["action"].as_str() {
        Some("automatic") => {
            let Some(en) = body["enabled"].as_bool() else { return Err(Fail::new("Invalid automatic preference")) };
            let next = if en { json!(0) } else { prefs().get("nextCheck").cloned().unwrap_or(Value::Null) };
            save(json!({ "automatic": en, "nextCheck": next }));
            Ok(state())
        }
        Some("check") => {
            let go = check_begin();
            let st = state(); /* (as the JS answered: the check under way) */
            if go {
                std::thread::spawn(check_run);
            }
            Ok(st)
        }
        Some("keep") => {
            let cand = with(|s| s.candidate.clone());
            let v = body["version"].as_str().unwrap_or("");
            if cand.as_deref() != Some(v) || cand.is_none() {
                return Err(Fail::new("The current release has changed"));
            }
            let ig = ignored(&prefs());
            if ig.is_empty() || compare_versions(v, &ig).unwrap_or(0) > 0 {
                save(json!({ "ignoredVersion": v }));
            }
            Ok(state())
        }
        _ => Err(Fail::new("Unknown update action")),
    }
}

fn log_act(body: &Value) {
    if let Some(f) = crate::util::env("HOMEPLUS_PREVIEW_UPDATE_LOG") {
        use std::io::Write;
        if let Ok(mut fh) = std::fs::OpenOptions::new().create(true).append(true).open(f) {
            let _ = writeln!(fh, "{body}");
        }
    }
}

pub fn set_automatic(on: bool) -> Res<()> {
    act(&json!({ "action": "automatic", "enabled": on })).map(|_| ())
}

pub fn start() {
    let delay = if crate::net::preview() {
        if std::env::var("HOMEPLUS_PREVIEW_UPDATES").map(|m| !m.is_empty()).unwrap_or(false) {
            crate::util::env("HOMEPLUS_PREVIEW_UPDATE_STARTUP").and_then(|s| s.parse().ok()).unwrap_or(600000)
        } else {
            86_400_000
        }
    } else {
        30000
    };
    std::thread::spawn(move || {
        crate::util::sleep_ms(delay);
        loop {
            if CLOSED.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            let next = prefs().get("nextCheck").and_then(Value::as_u64).unwrap_or(0);
            if automatic() && crate::util::now_ms() >= next {
                check();
            }
            crate::util::sleep_ms(RETRY);
        }
    });
}

pub fn close() {
    CLOSED.store(true, std::sync::atomic::Ordering::SeqCst);
}

// ---------------------------------------------------------------- About's QR codes

/// The code for one of the three addresses, as a PNG; None for any other name.
pub fn about_qr(name: &str) -> Option<Vec<u8>> {
    let v = crate::util::encode_component(crate::service::VERSION);
    let url = match name {
        "project" => PROJECT.to_string(),
        "report" => format!("{PROJECT}/issues/new?template=compatibility.yml&version={v}"),
        "translation" => format!("{PROJECT}/issues/new?template=translation.yml&language={}&version={v}", crate::util::encode_component(&crate::lang::tag())),
        _ => return None,
    };
    crate::qr::png(&url, 10).ok()
}

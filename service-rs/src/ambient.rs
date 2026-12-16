//! Ambient light (`service/ambient.js`): two Control Center switches, HyperHDR's LEDs and PicCap's screen capture,
//! offered when those are installed; and Blur Over Video's pause of PicCap's capture.

use crate::error::{Fail, Res};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const SERVICES: &str = "/media/developer/apps/usr/palm/services";
const LOADER: &str = "luna://org.webosbrew.hyperhdr.loader.service";
const PICCAP: &str = "luna://org.webosbrew.piccap.service";

fn hyperhdr() -> String {
    crate::util::env("HOMEPLUS_HYPERHDR").unwrap_or_else(|| "http://127.0.0.1:8090/json-rpc".into())
}
pub fn hyperhdr_dir() -> PathBuf {
    crate::util::env("HOMEPLUS_HYPERHDR_DIR").map(Into::into).unwrap_or_else(|| format!("{SERVICES}/org.webosbrew.hyperhdr.loader.service").into())
}
pub fn piccap_dir() -> PathBuf {
    crate::util::env("HOMEPLUS_PICCAP_DIR").map(Into::into).unwrap_or_else(|| format!("{SERVICES}/org.webosbrew.piccap.service").into())
}
fn paused_file() -> String {
    crate::util::env("HOMEPLUS_PICCAP_PAUSED").unwrap_or_else(|| "/tmp/homeplus-piccap-paused".into())
}
fn again_ms() -> u64 {
    crate::util::env("HOMEPLUS_PICCAP_AGAIN_MS").and_then(|s| s.parse().ok()).filter(|&n| n > 0).unwrap_or(2000)
}

static PAUSED: AtomicBool = AtomicBool::new(false);
/// the timer that starts PicCap again: its generation, 0 when none is pending
static AGAIN: AtomicU64 = AtomicU64::new(0);
static GEN: AtomicU64 = AtomicU64::new(0);

fn rpc(cmd: Value) -> Res<Value> {
    let mut body = json!({ "tan": 1 });
    if let (Some(b), Some(c)) = (body.as_object_mut(), cmd.as_object()) {
        for (k, v) in c {
            b.insert(k.clone(), v.clone());
        }
    }
    let (status, j) = crate::net::request_json("POST", &hyperhdr(), &[], Some(&body), 2000)?;
    match j {
        Some(j) if j["success"] != json!(false) => Ok(j),
        Some(j) => Err(Fail::new(format!("HyperHDR: {}", j.get("error").map(|e| e.as_str().map(str::to_string).unwrap_or_else(|| e.to_string())).unwrap_or_else(|| status.to_string())))),
        None => Err(Fail::new(format!("HyperHDR: {status}"))),
    }
}

/// HyperHDR's LEDs: (running, on); not running counts as off.
fn leds() -> (bool, bool) {
    match rpc(json!({ "command": "serverinfo" })) {
        Ok(j) => {
            let on = j["info"]["components"].as_array().and_then(|c| c.iter().find(|x| x["name"] == "LEDDEVICE")).map(|c| crate::util::truthy(&c["enabled"])).unwrap_or(false);
            (true, on)
        }
        Err(_) => (false, false),
    }
}

fn capture() -> Res<bool> {
    let r = crate::luna::call(&format!("{PICCAP}/status"), json!({}));
    if r.is_null() || r["returnValue"] == json!(false) {
        return Err(Fail::new(format!("PicCap: {}", r["errorText"].as_str().unwrap_or("it didn't answer"))));
    }
    Ok(crate::util::truthy(&r["isRunning"]))
}

fn on_off(on: bool) -> Value {
    json!({ "on": on, "value": if on { crate::lang::tr("On") } else { crate::lang::tr("Off") } })
}

fn set_paused(on: bool) {
    PAUSED.store(on, Ordering::SeqCst);
    if on {
        let _ = crate::tmp::write(&paused_file(), b"");
    } else {
        let _ = std::fs::remove_file(paused_file());
    }
}

fn start_capture(again: bool) {
    let r = crate::luna::call(&format!("{PICCAP}/start"), json!({}));
    if !r.is_null() && r["returnValue"] != json!(false) {
        crate::log::log(&["ambient: capture started again"]);
    } else {
        crate::log!("ambient: capture didn't start again:", r["errorText"].as_str().unwrap_or("no answer"));
        if !again {
            std::thread::spawn(|| {
                crate::util::sleep_ms(2000);
                start_capture(true);
            });
        }
    }
}

/// At start: paused by a service that stopped, so started again.
pub fn init() {
    if crate::tmp::has(&paused_file()) {
        set_paused(false);
        std::thread::spawn(|| start_capture(false));
    }
}

// ---------------------------------------------------------------- the two switches

pub fn leds_read() -> Res<Value> {
    Ok(on_off(leds().1))
}

pub fn leds_run() -> Res<()> {
    let (running, on) = leds();
    if !running {
        let r = crate::luna::call(&format!("{LOADER}/start"), json!({}));
        if r.is_null() || r["returnValue"] == json!(false) {
            return Err(Fail::new(format!("HyperHDR didn't start: {}", r["errorText"].as_str().unwrap_or("no answer"))));
        }
        crate::log::log(&["ambient: HyperHDR started"]);
        return Ok(());
    }
    rpc(json!({ "command": "componentstate", "componentstate": { "component": "LEDDEVICE", "state": !on } }))?;
    crate::log!("ambient: LEDs", if on { "off" } else { "on" });
    Ok(())
}

pub fn capture_read() -> Res<Value> {
    Ok(on_off(PAUSED.load(Ordering::SeqCst) || capture()?))
}

pub fn capture_run() -> Res<()> {
    if PAUSED.load(Ordering::SeqCst) {
        set_paused(false);
        crate::log::log(&["ambient: capture stays stopped"]);
        return Ok(());
    }
    let on = capture()?;
    let r = crate::luna::call(&format!("{PICCAP}/{}", if on { "stop" } else { "start" }), json!({}));
    if r.is_null() || r["returnValue"] == json!(false) {
        return Err(Fail::new(format!("PicCap: {}", r["errorText"].as_str().unwrap_or("it didn't answer"))));
    }
    crate::log!("ambient: capture", if on { "stopped" } else { "started" });
    Ok(())
}

/// True if it was capturing, and now isn't.
pub fn pause() -> bool {
    if AGAIN.swap(0, Ordering::SeqCst) != 0 {
        return true; // opened again before PicCap was started: it stays paused
    }
    if PAUSED.load(Ordering::SeqCst) || !piccap_dir().exists() || !capture().unwrap_or(false) {
        return false;
    }
    let r = crate::luna::call(&format!("{PICCAP}/stop"), json!({}));
    if r.is_null() || r["returnValue"] == json!(false) {
        return false;
    }
    set_paused(true);
    crate::log::log(&["ambient: capture paused, for the Control Center's glass"]);
    true
}

pub fn resume() {
    if !PAUSED.load(Ordering::SeqCst) || AGAIN.load(Ordering::SeqCst) != 0 {
        return;
    }
    let g = GEN.fetch_add(1, Ordering::SeqCst) + 1;
    AGAIN.store(g, Ordering::SeqCst);
    std::thread::spawn(move || {
        crate::util::sleep_ms(again_ms());
        if AGAIN.compare_exchange(g, 0, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return;
        }
        if !PAUSED.load(Ordering::SeqCst) {
            return;
        }
        set_paused(false);
        start_capture(false);
    });
}

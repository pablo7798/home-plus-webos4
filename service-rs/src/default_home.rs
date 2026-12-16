//! The TV's default Home app (`service/default-home.js`), and opening Home+ at startup.
//!
//! webOS 4 build: the default Home app needs `com.webos.service.systemprofile`, which webOS 4 hasn't, so its
//! check (preflight) says why it can't be had, and turning it on is refused. The recovery guard of upstream (a
//! process of its own, links in Homebrew Channel's init.d, a transaction) isn't ported: nothing here can turn the
//! default on, so there's nothing to recover. "Open Home+ at Startup" (startup, power_on_home) is ported whole;
//! in this fork it works without the default Home app (see webos4/README.md).

use crate::error::{Fail, Res};
use crate::luna;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

const APP: &str = "com.github.pbalazaar.homeplus";
const MANAGER: &str = "luna://com.webos.applicationManager/";
const SETTINGS: &str = "luna://com.webos.settingsservice/";

static BUSY: AtomicBool = AtomicBool::new(false);
static CAPABILITY: Mutex<Option<(bool, String, u64)>> = Mutex::new(None);

/// The TV's power, as the service last heard it: (on, generation).
pub static POWER: std::sync::OnceLock<fn() -> (bool, u64)> = std::sync::OnceLock::new();

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
}

fn accepted(r: Value) -> Res<Value> {
    if r["returnValue"] != json!(true) {
        return Err(Fail::new(r["errorText"].as_str().unwrap_or("Home request refused")));
    }
    Ok(r)
}

/// A call that answers within 2 s, or as a refusal.
fn inspect(uri: &str, params: Value) -> Value {
    let r = luna::call_within(uri, params, std::time::Duration::from_millis(2000));
    if r["errorText"].as_str().map(|t| t.starts_with("no answer from")).unwrap_or(false) {
        return json!({ "returnValue": false, "errorText": "The TV did not answer its Home compatibility check" });
    }
    r
}

pub fn read_defaults(r: Value) -> Res<serde_json::Map<String, Value>> {
    let apps = r["settings"]["defaultApps"].as_object().cloned();
    let ok = r["returnValue"] == json!(true)
        && apps.as_ref().map(|a| !a.contains_key("home") || a["home"].is_null() || a["home"].as_str().map(valid_id).unwrap_or(false)).unwrap_or(false);
    if !ok {
        return Err(Fail::new("Cannot read the default Home setting"));
    }
    Ok(apps.unwrap())
}

fn preflight() -> Res<()> {
    if !crate::service::is_root() {
        return Err(Fail::new("Homebrew Channel root access is needed"));
    }
    let profile = accepted(inspect("luna://com.webos.service.systemprofile/getProfiles", json!({ "names": ["defaultApps"], "subscribe": false })))?;
    let support = &profile["profiles"]["defaultApps"];
    if support.is_null() || support["support"] != json!(true) || support["categories"]["home"].is_null() || support["categories"]["home"] == json!(false) {
        return Err(Fail::new("This TV has not reported support for a default Home app"));
    }
    let stock = support["categories"]["home"].as_str().unwrap_or("");
    if !valid_id(stock) || stock == APP {
        return Err(Fail::new("The TV did not report a recoverable LG Home app"));
    }
    let own = accepted(inspect(&format!("{MANAGER}getAppInfo"), json!({ "id": APP })))?;
    if !own["appInfo"]["appCategory"].as_array().map(|c| c.iter().any(|x| x == "home")).unwrap_or(false) {
        return Err(Fail::new("Home+ is not registered as a Home app"));
    }
    let st = accepted(inspect(&format!("{MANAGER}getAppInfo"), json!({ "id": stock })))?;
    if st["appInfo"]["id"].as_str() != Some(stock) {
        return Err(Fail::new("LG Home is not available for recovery"));
    }
    let before = read_defaults(inspect(&format!("{SETTINGS}getSystemSettings"), json!({ "category": "general", "keys": ["defaultApps"] })))?;
    if before.get("home").and_then(Value::as_str) == Some(APP) && !crate::config::get_bool(&crate::config::read(), "defaultHomeEnabled") {
        return Err(Fail::new("Home+ is already default without a recovery snapshot"));
    }
    Ok(())
}

pub fn status() -> Value {
    let stale = CAPABILITY.lock().unwrap().as_ref().map(|c| crate::util::now_ms() - c.2 > 30000).unwrap_or(true);
    if stale {
        let (a, r) = match preflight() {
            Ok(()) => (true, String::new()),
            Err(e) => (false, e.message),
        };
        *CAPABILITY.lock().unwrap() = Some((a, r, crate::util::now_ms()));
    }
    let (available, reason, _) = CAPABILITY.lock().unwrap().clone().unwrap();
    let cfg = crate::config::read();
    json!({
        "defaultHomeEnabled": cfg.get("defaultHomeEnabled") == Some(&json!(true)),
        "defaultHomeAvailable": available,
        "defaultHomeReason": crate::lang::tr(&reason),
        "startupEnabled": cfg.get("startupEnabled") == Some(&json!(true)),
    })
}

pub fn set_enabled(enabled: bool) -> Res<()> {
    if BUSY.swap(true, Ordering::SeqCst) {
        return Err(Fail::new("A Home change is already in progress"));
    }
    let r = (|| -> Res<()> {
        if !enabled {
            // nothing of the default Home app is ever on in this build: only the setting to clear
            if crate::config::get_bool(&crate::config::read(), "defaultHomeEnabled") {
                let _ = crate::config::update(|c| {
                    c.remove("defaultHomeEnabled");
                });
            }
            return Ok(());
        }
        preflight()?;
        Err(Fail::new("Default Home+ isn’t available on this TV."))
    })();
    BUSY.store(false, Ordering::SeqCst);
    r
}

/// The TV came on by its remote or its own key (or as it was), not for an app or an input.
pub fn power_on_home() -> bool {
    let cfg = crate::config::read();
    if !crate::config::get_bool(&cfg, "startupEnabled") {
        return false;
    }
    let r = inspect("luna://com.webos.service.tvpower/power/getPowerOnReason", json!({}));
    let fresh = crate::config::read();
    r["returnValue"] == json!(true)
        && ["remoteKey", "localKey", "lastPowerOn"].contains(&r["reason"].as_str().unwrap_or(""))
        && crate::config::get_bool(&fresh, "startupEnabled")
}

fn foreground_id(r: &Value) -> Option<String> {
    r["appId"].as_str().filter(|s| !s.is_empty()).map(str::to_string).or_else(|| r["foregroundAppInfo"][0]["appId"].as_str().filter(|s| !s.is_empty()).map(str::to_string))
}

fn foreground(id: &str) -> Res<()> {
    let end = crate::util::now_ms() + 4000;
    loop {
        let r = accepted(luna::call(&format!("{MANAGER}getForegroundAppInfo"), json!({})))?;
        if foreground_id(&r).as_deref() == Some(id) {
            return Ok(());
        }
        crate::util::sleep_ms(75);
        if crate::util::now_ms() >= end {
            return Err(Fail::new("The TV did not open the requested Home app"));
        }
    }
}

fn runtime_dir() -> std::path::PathBuf {
    crate::util::env("HOMEPLUS_RUNTIME_DIR").map(Into::into).unwrap_or_else(|| "/tmp".into())
}

/// The boot script's `startup`: Home+ over LG's home or live TV as the TV starts, once a start-up.
pub fn startup() -> Res<Value> {
    if !crate::config::get_bool(&crate::config::read(), "startupEnabled") || BUSY.swap(true, Ordering::SeqCst) {
        return Ok(json!({ "launched": false }));
    }
    let r = (|| -> Res<Value> {
        let marker = runtime_dir().join("homeplus-startup-requested");
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&marker) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(json!({ "launched": false })),
            Err(e) => return Err(e.into()),
        }
        let end = crate::util::now_ms() + 20000;
        let power = POWER.get().map(|f| f());
        let before = power.map(|p| p.1);
        loop {
            if !crate::config::get_bool(&crate::config::read(), "startupEnabled") {
                return Ok(json!({ "launched": false }));
            }
            let r = luna::call(&format!("{MANAGER}getForegroundAppInfo"), json!({}));
            let mut id = foreground_id(&r);
            let mut ready_blank = false;
            if id.is_none() && power_on_home() {
                let p = inspect("luna://com.webos.service.tvpower/power/getPowerState", json!({}));
                if p["returnValue"] == json!(true) && p["state"] == "Active" && !crate::util::truthy(&p["processing"]) {
                    let current = inspect(&format!("{MANAGER}getForegroundAppInfo"), json!({}));
                    if current["returnValue"] == json!(true) {
                        id = foreground_id(&current);
                        ready_blank = id.is_none() && crate::config::get_bool(&crate::config::read(), "startupEnabled");
                    }
                }
            }
            if id.as_deref() == Some(APP) {
                return Ok(json!({ "launched": false }));
            }
            let now = POWER.get().map(|f| f());
            if !crate::config::get_bool(&crate::config::read(), "startupEnabled") || now.map(|n| Some(n.1) != before).unwrap_or(false) {
                return Ok(json!({ "launched": false }));
            }
            if let Some(n) = now {
                if !n.0 {
                    crate::util::sleep_ms(250);
                    if crate::util::now_ms() >= end {
                        break;
                    }
                    continue;
                }
            }
            let idle = id.as_deref().map(|i| i == "com.webos.app.home" || is_tv_or_hdmi(i)).unwrap_or(false);
            if ready_blank || idle {
                accepted(luna::call(&format!("{MANAGER}launch"), json!({ "id": APP, "params": { "source": "homeplus-boot" } })))?;
                foreground(APP)?;
                return Ok(json!({ "launched": true }));
            }
            if id.is_some() {
                return Ok(json!({ "launched": false }));
            }
            crate::util::sleep_ms(250);
            if crate::util::now_ms() >= end {
                break;
            }
        }
        crate::log::log(&["startup screen not ready; keeping the confirmed Home setting"]);
        Ok(json!({ "launched": false }))
    })();
    BUSY.store(false, Ordering::SeqCst);
    r
}

pub fn is_tv_or_hdmi(id: &str) -> bool {
    id == "com.webos.app.livetv" || id.strip_prefix("com.webos.app.hdmi").map(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).unwrap_or(false)
}

/// Remove Home+: nothing of the default Home app to undo in this build.
pub fn remove() -> Res<()> {
    set_enabled(false)
}

/// Recovery after a restart: nothing to recover in this build.
pub fn recover() {}

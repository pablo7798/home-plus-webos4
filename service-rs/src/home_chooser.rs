//! Home Chooser (github.com/webosbrew/home-chooser), installed beside Home+ (`service/home-chooser.js`): while it's
//! there the Home button is its. On webOS 4 and 6 to 9 it also sets the compositor's key filter list, and Home+'s
//! key filter stays out of it.

use crate::error::Res;
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::OnceLock;

pub const ID: &str = "org.webosbrew.homechooser";

struct Hc {
    apps_dir: PathBuf,
    release_file: PathBuf,
    check_ms: u64,
    on_change: fn(bool),
}

static HC: OnceLock<Hc> = OnceLock::new();
static WAS: AtomicBool = AtomicBool::new(false);
static MAJOR: AtomicI64 = AtomicI64::new(-1);
static STOPPED: AtomicBool = AtomicBool::new(false);

pub fn setup(apps_dir: PathBuf, on_change: fn(bool)) {
    let _ = HC.set(Hc {
        apps_dir,
        release_file: crate::util::env("HOMEPLUS_STARFISH_RELEASE").map(PathBuf::from).unwrap_or_else(|| "/etc/starfish-release".into()),
        check_ms: crate::util::env("HOMEPLUS_HOME_CHOOSER_CHECK_MS").and_then(|s| s.parse().ok()).filter(|&n| n > 0).unwrap_or(60000),
        on_change,
    });
}

fn hc() -> &'static Hc {
    HC.get().expect("home chooser not set up")
}

/// The release's major, as Home Chooser reads it in /etc/starfish-release ("... release 9.2.1-2608 (...)" is 9).
pub fn release_major(text: &str) -> i64 {
    let re = regex_lite::Regex::new(r"release (\d+)\.\d+\.\d+").unwrap();
    re.captures(text).and_then(|c| c[1].parse().ok()).unwrap_or(0)
}

/// By a file of its package: an app's folders can outlive it.
pub fn installed() -> bool {
    HC.get().map(|h| h.apps_dir.join(ID).join("appinfo.json").exists()).unwrap_or(false)
}

pub fn release() -> i64 {
    let m = MAJOR.load(Ordering::Relaxed);
    if m >= 0 {
        return m;
    }
    let v = std::fs::read_to_string(&hc().release_file).map(|t| release_major(&t)).unwrap_or(0);
    MAJOR.store(v, Ordering::Relaxed);
    v
}

/// Home Chooser sets the compositor's key filter list on this TV (a release that can't be read counts as one where
/// it does).
pub fn owns_key_filters() -> bool {
    installed() && !(release() == 5 || release() >= 10)
}

fn check() {
    let now = installed();
    if now == WAS.load(Ordering::SeqCst) {
        return;
    }
    WAS.store(now, Ordering::SeqCst);
    crate::log!("Home Chooser", if now { "is installed: it sets what the Home button opens" } else { "was removed" });
    let f = hc().on_change;
    std::thread::spawn(move || f(now));
}

/// Looks for it: every half second (the JS watched the apps' folder, then looked 0.5 s later), and every
/// `HOMEPLUS_HOME_CHOOSER_CHECK_MS` besides.
pub fn start() {
    check();
    std::thread::spawn(|| {
        let every = hc().check_ms.min(500);
        while !STOPPED.load(Ordering::Relaxed) {
            crate::util::sleep_ms(every);
            check();
        }
    });
}

pub fn stop() {
    STOPPED.store(true, Ordering::Relaxed);
}

/// Asks Home Chooser to make appId the Home button's app: it opens and asks the owner.
pub fn request(app_id: &str) -> Res<bool> {
    if !installed() {
        return Err(crate::error::Fail::new("Home Chooser isn't installed"));
    }
    let r = crate::luna::call("luna://com.webos.applicationManager/launch", json!({ "id": ID, "params": { "request": app_id } }));
    if r.is_null() || r["returnValue"] == json!(false) {
        return Err(crate::problem!("Home Chooser didn't open: %s", r["errorText"].as_str().unwrap_or("no answer")));
    }
    crate::log!("Home Chooser asked to use", app_id);
    Ok(true)
}

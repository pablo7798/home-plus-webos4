//! Stremio's streaming server (io.strem.tv.server) keeps running after Stremio closes (`service/stremio-server.js`):
//! once Stremio has closed and stayed closed for a moment, it's stopped.

use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};

const APP: &str = "io.strem.tv";
const SERVER: &str = "io.strem.tv.server";

fn proc_dir() -> String {
    crate::util::env("HOMEPLUS_PROC").unwrap_or_else(|| "/proc".into())
}
fn grace_ms() -> u64 {
    crate::util::env("HOMEPLUS_STREMIO_GRACE_MS").and_then(|s| s.parse().ok()).filter(|&n| n > 0).unwrap_or(10000)
}

static TIMER: AtomicU64 = AtomicU64::new(0);

fn pids() -> Vec<u32> {
    let p = proc_dir();
    let Ok(rd) = std::fs::read_dir(&p) else { return vec![] };
    rd.filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let comm = std::fs::read(format!("{p}/{name}/comm")).ok()?;
            let comm = String::from_utf8_lossy(&comm).trim().to_string();
            if comm != SERVER[..15] && comm != "node" {
                return None;
            }
            let cmd = std::fs::read(format!("{p}/{name}/cmdline")).ok()?;
            let first = cmd.split(|b| *b == 0).next().unwrap_or(&[]);
            (String::from_utf8_lossy(first).trim() == SERVER).then(|| name.parse().ok()).flatten()
        })
        .collect()
}

fn stremio_running() -> Option<bool> {
    let r = crate::luna::call("luna://com.webos.applicationManager/running", json!({}));
    if r["returnValue"] == json!(false) {
        return None;
    }
    let list = r["running"].as_array()?;
    Some(list.iter().any(|a| a["id"] == APP))
}

#[cfg(unix)]
fn kill(pid: u32) -> std::io::Result<()> {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    if unsafe { kill(pid as i32, 15) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}
#[cfg(not(unix))]
fn kill(_pid: u32) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "not on this system"))
}

fn stop(why: &str) {
    if stremio_running() != Some(false) {
        return;
    }
    for pid in pids() {
        match kill(pid) {
            Ok(()) => crate::log::log(&[&format!("stremio: stopped its server, pid {pid} ({why})")]),
            Err(e) => crate::log::log(&[&format!("stremio: couldn't stop its server, pid {pid}: {e}")]),
        }
    }
}

fn later(why: &'static str) {
    let t = TIMER.fetch_add(1, Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        crate::util::sleep_ms(grace_ms());
        if TIMER.load(Ordering::SeqCst) == t {
            stop(why);
        }
    });
}

/// An app life event: Stremio closed, or is on its way again.
pub fn on_life(app_id: &str, event: &str) {
    if app_id != APP {
        return;
    }
    TIMER.fetch_add(1, Ordering::SeqCst);
    if event == "close" || event == "stop" {
        later("Stremio closed");
    }
}

/// App life events are (again) being heard: a server Stremio left meanwhile.
pub fn check() {
    later("Stremio isn't open");
}

#[allow(dead_code)]
fn _v(_: Value) {}

//! LG's Quick Settings and Input picker opening by themselves when the compositor rebuilds its key filters
//! (`service/reload-guard.js`): for a while after a rebuild, one that comes on screen unasked is closed again,
//! once a rebuild.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;

const SYSUI: &str = "luna://com.webos.service.systemUIManager";
pub const QUICK_SETTINGS: &str = "com.webos.app.quicksettings";
pub const INPUT_PICKER: &str = "com.webos.app.quickinputpicker";
pub const WATCH_MS: u64 = 8000;
const ASKED_MS: u64 = 3000;

fn panel(id: &str) -> Option<&'static str> {
    match id {
        QUICK_SETTINGS => Some("LG's Quick Settings"),
        INPUT_PICKER => Some("LG's Input picker"),
        _ => None,
    }
}

#[derive(Default)]
struct State {
    armed: HashMap<String, u64>,
    asked: HashMap<String, u64>,
    since: u64,
    why: String,
    shown: Option<Vec<String>>,
    refused: String,
}

static S: Mutex<Option<State>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut g = S.lock().unwrap();
    f(g.get_or_insert_with(State::default))
}

fn on_screen(apps: &[Value]) {
    let ids: Vec<String> = apps.iter().filter_map(|a| a["appId"].as_str().filter(|s| !s.is_empty()).map(str::to_string)).collect();
    let now = crate::util::now_ms();
    let close: Vec<(String, String)> = with(|s| {
        let before = s.shown.replace(ids.clone());
        let Some(before) = before else { return vec![] };
        let mut out = vec![];
        for id in &ids {
            let Some(name) = panel(id) else { continue };
            if before.contains(id) || !(now < *s.armed.get(id).unwrap_or(&0)) {
                continue;
            }
            if s.asked.get(id).map(|&t| now.saturating_sub(t) < ASKED_MS).unwrap_or(false) {
                continue;
            }
            s.armed.insert(id.clone(), 0);
            out.push((id.clone(), format!("key filters rebuilt: {name} came on screen by itself {} ms after {}; closing it", now - s.since, s.why)));
        }
        out
    });
    for (id, line) in close {
        crate::log::log(&[&line]);
        std::thread::spawn(move || {
            let r = crate::luna::call(&format!("{SYSUI}/closeByAppId"), json!({ "appId": id }));
            if r.is_null() || r["returnValue"] == json!(false) {
                crate::log!(format!("key filters rebuilt: {} didn't close:", panel(&id).unwrap_or("")), r["errorText"].as_str().unwrap_or("no answer"));
            }
        });
    }
}

pub fn start() {
    watch();
}

fn watch() {
    let over = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let id_cell: std::sync::Arc<Mutex<Option<u64>>> = Default::default();
    let (o, idc) = (over.clone(), id_cell.clone());
    let id = crate::luna::bus().subscribe(&format!("{SYSUI}/getForegroundAppInfo"), &json!({ "subscribe": true }), Box::new(move |p: Value| {
        if let Some(list) = p["foregroundAppInfo"].as_array() {
            with(|s| s.refused.clear());
            return on_screen(list);
        }
        if p["returnValue"] != json!(false) {
            return;
        }
        let text = p["errorText"].as_str().unwrap_or("refused").to_string();
        let first = with(|s| {
            let f = s.refused != text;
            s.refused = text.clone();
            f
        });
        if first {
            crate::log!("LG's system UIs on screen: can't watch them:", text);
        }
        if o.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        with(|s| s.shown = None);
        if let Some(id) = *idc.lock().unwrap() {
            let _ = std::thread::spawn(move || crate::luna::bus().cancel(id));
        }
        std::thread::spawn(|| {
            crate::util::sleep_ms(60000);
            watch();
        });
    }));
    *id_cell.lock().unwrap() = Some(id);
}

/// The compositor rebuilds its key filters now (what: for the log).
pub fn rebuilt(what: &str) {
    with(|s| {
        s.since = crate::util::now_ms();
        s.why = what.to_string();
        for id in [QUICK_SETTINGS, INPUT_PICKER] {
            s.armed.insert(id.into(), s.since + WATCH_MS);
        }
    });
}

/// The owner asked for this panel (its key, through Home+), or Home+ opens it itself.
pub fn asked(app_id: &str) {
    with(|s| {
        s.asked.insert(app_id.to_string(), crate::util::now_ms());
    });
}

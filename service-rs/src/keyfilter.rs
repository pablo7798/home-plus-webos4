//! The remote's Home, Settings and Input keys without LG Input Hook (`service/keyfilter.js`): Home+'s own filter in
//! configd's `com.webos.surfacemanager.keyFilters` (a volatile value), before LG's handleSystemKeys.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const CONFIGD: &str = "luna://com.webos.service.config";
pub const KEY_FILTERS: &str = "com.webos.surfacemanager.keyFilters";
pub const HANDLER: &str = "handleHomePlusKeys";
const BEFORE: &str = "handleSystemKeys";
const PREFIX: &str = "keyfilter-";
const KEYS: [&str; 3] = ["home", "settings", "input"];

fn ours(f: &Value) -> bool {
    f["handler"].as_str() == Some(HANDLER)
}

/// The compositor's list with Home+'s filter (file) in it, before LG's Home key's, or without it (no file).
/// None: a list Home+ doesn't know (no handleSystemKeys), which it leaves as it is.
pub fn with_filter(list: &Value, file: Option<&str>) -> Option<Value> {
    let list = list.as_array()?;
    let lg: Vec<Value> = list.iter().filter(|f| !ours(f)).cloned().collect();
    let Some(file) = file else { return Some(Value::Array(lg)) };
    let at = lg.iter().position(|f| f["handler"].as_str() == Some(BEFORE))?;
    let mut out = lg[..at].to_vec();
    out.push(json!({ "file": file, "handler": HANDLER }));
    out.extend_from_slice(&lg[at..]);
    Some(Value::Array(out))
}

fn s(v: &Value) -> String {
    v.to_string()
}

/// The filter, as the compositor includes it into its key filter shell (Qt.include).
pub fn filter_source(keys: &Value, api: &str, token: &str, app_id: &str, lg_home: &str) -> String {
    let launch_home = s(&Value::String(json!({ "id": app_id }).to_string()));
    let launch_lg = s(&Value::String(json!({ "id": lg_home }).to_string()));
    format!(
        r#"// Home+'s key filter, run by LG's compositor from configd's {KEY_FILTERS}. Written by
// Home+'s service (service/keyfilter.js); a reboot, or Remove Home+, takes it out of the list.
// Home: Home+, else LG's home screen. Settings, Input: whatever Home+'s service makes of them (the
// Control Center, its inputs), else LG's Quick Settings and Input picker. Keys LG would ignore just
// now (in its first-time setup, under an alert) go on to LG's own filters.

var homeplusKeys = {keys};

function init() {{
}}

// what LG's own filters check before they act on these keys (launchHomeApp, handleHomeKeys, handleHotkeys)
function homeplusAllowed(key) {{
    try {{
        if (bootManager.bootFirstUse && !systemPropertyService.powerOnlyMode)
            return false;
        if (key === Qt.Key_Super_L)
            return !modalAlert.visible && !settingsService.disableHome;
    }} catch (e) {{
    }}
    return true;
}}

function homeplusAnswer(payload) {{
    try {{
        return typeof payload === "string" ? JSON.parse(payload) : (payload || {{}});
    }} catch (e) {{
        return {{}};
    }}
}}

// Home+, or LG's home screen when it doesn't open (Home+ is gone)
function homeplusHome() {{
    lunaCall.send("com.webos.applicationManager", "/launch", {launch_home}, function (payload) {{
        if (!homeplusAnswer(payload).returnValue)
            lunaCall.send("com.webos.applicationManager", "/launch", {launch_lg});
    }});
}}

// Home+'s service, or LG's own system UI (lgApp) when it doesn't answer in 2 s
function homeplusAsk(key, lgApp) {{
    var done = false, timer = 0, xhr = null;
    var lg = function () {{
        if (done)
            return;
        done = true;
        lunaCall.send("com.webos.service.systemUIManager", "/launch", JSON.stringify({{"appId": lgApp}}));
    }};
    try {{
        xhr = new XMLHttpRequest();
        xhr.onreadystatechange = function () {{
            if (xhr.readyState !== 4 || done)
                return;
            if (timer)
                genericTimer.cancel(timer);
            if (xhr.status === 200)
                done = true;
            else
                lg();
        }};
        xhr.open("POST", {api});
        xhr.setRequestHeader("Content-Type", "application/json");
        xhr.setRequestHeader("X-Homeplus-Token", {token});
        xhr.send(JSON.stringify({{"key": key}}));
    }} catch (e) {{
        lg();
        return;
    }}
    try {{
        timer = genericTimer.set(2000, function () {{
            lg();
            try {{ xhr.abort(); }} catch (e) {{}}
        }});
    }} catch (e) {{
    }}
}}

function {HANDLER}(key, pressed, autoRepeat) {{
    var name = key === Qt.Key_Super_L ? "home" : key === WebOS.Key_webOS_Settings ? "settings"
             : key === WebOS.Key_webOS_InputSource ? "input" : "";
    if (!name || !homeplusKeys[name] || !homeplusAllowed(key))
        return KeyPolicy.NextPolicy;
    if (pressed && !autoRepeat) {{
        if (name === "home")
            homeplusHome();
        else if (name === "settings")
            homeplusAsk("settings", "com.webos.app.quicksettings");
        else
            homeplusAsk("input", "com.webos.app.quickinputpicker");
    }}
    return KeyPolicy.Accepted;
}}
"#,
        keys = s(keys),
        api = s(&Value::String(api.into())),
        token = s(&Value::String(token.into())),
    )
}

pub struct Setup {
    pub dir: fn() -> PathBuf,
    pub api: String,
    pub token: fn() -> String,
    pub app_id: String,
    pub lg_home: String,
}

#[derive(Default)]
struct State {
    list: Option<Value>,
    wanted: Option<Map<String, Value>>,
    placed: Option<(String, Map<String, Value>)>,
    failed: String,
    mine: Option<String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// one change at a time
static BUSY: Mutex<()> = Mutex::new(());
static SETUP: std::sync::OnceLock<Setup> = std::sync::OnceLock::new();

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut g = STATE.lock().unwrap();
    f(g.get_or_insert_with(State::default))
}

pub fn setup(s: Setup) {
    let _ = SETUP.set(s);
}

fn cfg() -> &'static Setup {
    SETUP.get().expect("key filter not set up")
}

fn pick(keys: &Map<String, Value>) -> Map<String, Value> {
    KEYS.iter().map(|k| (k.to_string(), Value::Bool(keys.get(*k).map(truthy).unwrap_or(false)))).collect()
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Null => false,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// The compositor has a list Home+ can put its filter in.
pub fn available() -> bool {
    with(|s| s.list.as_ref().map(|l| with_filter(l, Some("x")).is_some()).unwrap_or(false))
}

/// The filter in the list takes this key.
pub fn takes(key: &str) -> bool {
    with(|s| s.placed.as_ref().map(|(_, k)| k.get(key) == Some(&Value::Bool(true))).unwrap_or(false))
}

fn tidy(keep: Option<&Path>) {
    let d = (cfg().dir)();
    if let Ok(rd) = std::fs::read_dir(&d) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with(PREFIX) && n.ends_with(".js") && Some(e.path().as_path()) != keep {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

fn settle() {
    with(|s| s.failed.clear());
    if with(|s| s.wanted.is_none()) || !available() {
        return;
    }
    let keys = pick(with(|s| s.wanted.clone()).as_ref().unwrap());
    let c = cfg();
    let mut file: Option<PathBuf> = None;
    if KEYS.iter().any(|k| keys[*k] == Value::Bool(true)) {
        let text = filter_source(&Value::Object(keys.clone()), &c.api, &(c.token)(), &c.app_id, &c.lg_home);
        let name = format!("{PREFIX}{}.js", &crate::util::sha1_hex(text.as_bytes())[..12]);
        let f = (c.dir)().join(name);
        if !f.exists() {
            if let Err(e) = crate::config::write_file_atomic(&f, text.as_bytes(), 0o600) {
                with(|s| s.failed = e.to_string());
                crate::log!("key filter:", e.to_string());
                return;
            }
        }
        file = Some(f);
    }
    let file_s = file.as_ref().map(|f| f.to_string_lossy().into_owned());
    let (list, there_ok) = with(|s| {
        let list = s.list.clone().unwrap_or(Value::Null);
        let there = list.as_array().and_then(|l| l.iter().find(|f| ours(f)).cloned());
        let ok = match &there {
            Some(t) => t["file"].as_str() == file_s.as_deref(),
            None => file_s.is_none(),
        };
        (list, ok)
    });
    if there_ok {
        with(|s| s.placed = file_s.clone().map(|f| (f, keys.clone())));
        return tidy(file.as_deref());
    }
    let new_list = with_filter(&list, file_s.as_deref());
    with(|s| s.mine = Some(new_list.clone().unwrap_or(Value::Null).to_string()));
    crate::reload_guard::rebuilt("Home+ changed the list");
    let value = if file_s.is_some() { new_list.clone().unwrap_or(Value::Null) } else { Value::Null };
    let r = crate::luna::call(&format!("{CONFIGD}/setConfigs"), json!({ "configs": { KEY_FILTERS: value }, "volatile": true }));
    if r.is_null() || r["returnValue"] == json!(false) {
        let why = r["errorText"].as_str().unwrap_or("no answer").to_string();
        with(|s| {
            s.mine = None;
            s.failed = why.clone();
        });
        crate::log!("key filter: configd refused it:", why);
        return;
    }
    with(|s| {
        s.failed.clear();
        s.list = new_list.clone();
        s.placed = file_s.clone().map(|f| (f, keys.clone()));
    });
    let what = if file_s.is_some() { KEYS.iter().filter(|k| keys[**k] == Value::Bool(true)).cloned().collect::<Vec<_>>().join(", ") } else { "off".into() };
    crate::log!("key filter:", what);
    tidy(file.as_deref());
}

fn queue() -> String {
    let _g = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    settle();
    with(|s| s.failed.clone())
}

/// The compositor's list now, and whenever it changes: a configd reconfigure drops volatile values, so Home+'s filter
/// is put back.
pub fn start() {
    let first = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    crate::luna::bus().subscribe(
        &format!("{CONFIGD}/getConfigs"),
        &json!({ "configNames": [KEY_FILTERS], "subscribe": true }),
        Box::new(move |p: Value| {
            if p.get("configs").is_none() && p.get("missingConfigs").is_none() {
                return;
            }
            let now = p["configs"][KEY_FILTERS].clone();
            let list = if now.is_array() { Some(now) } else { None };
            let echo = with(|s| {
                let e = Some(list.clone().unwrap_or(Value::Null).to_string()) == s.mine;
                s.mine = None;
                s.list = list.clone();
                if let Some((f, _)) = &s.placed {
                    let still = list.as_ref().and_then(Value::as_array).map(|l| l.iter().any(|x| ours(x) && x["file"].as_str() == Some(f))).unwrap_or(false);
                    if !still {
                        s.placed = None;
                    }
                }
                e
            });
            let was_first = first.swap(false, std::sync::atomic::Ordering::SeqCst);
            if !echo && !was_first {
                crate::reload_guard::rebuilt("the list changed");
            }
            std::thread::spawn(queue);
        }),
    );
}

/// The keys to take now: Ok, or why not (configd refused, or didn't answer).
pub fn set(home: bool, settings: bool, input: bool) -> Result<(), String> {
    let mut m = Map::new();
    m.insert("home".into(), Value::Bool(home));
    m.insert("settings".into(), Value::Bool(settings));
    m.insert("input".into(), Value::Bool(input));
    with(|s| s.wanted = Some(m));
    let failed = queue();
    if failed.is_empty() { Ok(()) } else { Err(failed) }
}

/// Remove Home+: out of the list, and its files gone.
pub fn remove() -> Result<(), String> {
    with(|s| s.wanted = Some(pick(&Map::new())));
    let failed = queue();
    tidy(None);
    if failed.is_empty() { Ok(()) } else { Err(failed) }
}

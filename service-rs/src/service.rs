//! The service's core (`service/service.js`): its identity, start-up, the launcher's events, the API token, the
//! language, the TV's apps and their pictures, Recents, and the luna methods.

use crate::lang;
use crate::luna::{self, Request};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const NATIVE_ID: &str = "com.github.pbalazaar.homeplus";
pub const OLD_ID: &str = "com.github.pmiraka.homeplus";
pub const APPMGR: &str = "luna://com.webos.applicationManager";
pub const LG_HOME: &str = "com.webos.app.home";

pub fn name() -> String {
    crate::util::env("HOMEPLUS_SERVICE_ID").unwrap_or_else(|| format!("{NATIVE_ID}.service"))
}

/// Root: Homebrew Channel has elevated it. In the preview and tests, as the harness had the JS service believe:
/// root unless `HOMEPLUS_PREVIEW_UNROOTED`.
pub fn is_root() -> bool {
    if crate::net::preview() {
        return std::env::var_os("HOMEPLUS_PREVIEW_UNROOTED").is_none();
    }
    crate::util::is_root()
}

pub fn uid() -> Option<u32> {
    if crate::net::preview() {
        return Some(if is_root() { 0 } else { 1000 });
    }
    crate::util::uid()
}

pub fn port() -> u16 {
    crate::util::env("HOMEPLUS_PORT").and_then(|s| s.parse().ok()).filter(|&n| n > 0).unwrap_or(47823)
}

/// The launcher's folder (`HOMEPLUS_APP_DIR`: tests), beside the service's in the package.
pub fn app_dir() -> PathBuf {
    if let Some(d) = crate::util::env("HOMEPLUS_APP_DIR") {
        return d.into();
    }
    crate::util::normalize(&service_dir().join("..").join("..").join("applications").join(NATIVE_ID))
}

/// The folder the binary is in (usr/palm/services/<name>/ on the TV).
pub fn service_dir() -> PathBuf {
    if let Some(d) = crate::util::env("HOMEPLUS_SERVICE_DIR") {
        return d.into(); /* (tests: upstream's service folder, whose scripts the binds name) */
    }
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_else(|| ".".into())
}

pub static UNINSTALLING: AtomicBool = AtomicBool::new(false);
pub fn uninstalling() -> bool {
    UNINSTALLING.load(Ordering::SeqCst)
}

// ---------------------------------------------------------------- the launcher's events

/// A request for /api/events, held open until something happens or 15 s go by.
pub type Waiting = tiny_http::Request;

struct Events {
    listeners: Vec<(u64, Waiting)>,
    unheard: Vec<(String, u64)>,
    next: u64,
}

static EVENTS: Mutex<Events> = Mutex::new(Events { listeners: vec![], unheard: vec![], next: 1 });

pub fn emit(name: &str) {
    let ls: Vec<Waiting> = {
        let mut e = EVENTS.lock().unwrap();
        if e.listeners.is_empty() {
            e.unheard.push((name.to_string(), crate::util::now_ms()));
            return;
        }
        e.listeners.drain(..).map(|(_, r)| r).collect()
    };
    for r in ls {
        crate::api::send_json(r, 200, &json!({ "events": [name] }));
    }
}

pub fn listen(req: Waiting) {
    let id = {
        let mut e = EVENTS.lock().unwrap();
        let now = crate::util::now_ms();
        let recent: Vec<String> = e.unheard.iter().filter(|(_, at)| now - at < 3000).map(|(n, _)| n.clone()).collect();
        e.unheard.clear();
        if !recent.is_empty() {
            drop(e);
            return crate::api::send_json(req, 200, &json!({ "events": recent }));
        }
        let id = e.next;
        e.next += 1;
        e.listeners.push((id, req));
        id
    };
    std::thread::spawn(move || {
        crate::util::sleep_ms(15000);
        let r = {
            let mut e = EVENTS.lock().unwrap();
            e.listeners.iter().position(|(i, _)| *i == id).map(|p| e.listeners.remove(p).1)
        };
        if let Some(r) = r {
            crate::api::send_json(r, 200, &json!({ "events": [] }));
        }
    });
}

// ---------------------------------------------------------------- the API's token

static TOKEN: OnceLock<String> = OnceLock::new();
pub fn token() -> &'static str {
    TOKEN.get_or_init(|| crate::util::hex(&crate::util::random_bytes(24)))
}

/// A file the launcher reads, in its folder (standIn: where the preview and the tests have it instead). True once
/// it's written somewhere. Written beside it, then renamed over it: a link in its place is replaced, never followed.
pub fn write_for_launcher(name: &str, stand_in: Option<String>, text: &str) -> bool {
    let mut files = vec![crate::util::normalize(&service_dir().join("..").join("..").join("applications").join(NATIVE_ID).join(name))];
    if let Some(s) = stand_in {
        files.push(s.into());
    }
    let mut written = 0;
    for f in files {
        let part = PathBuf::from(format!("{}.{}.part", f.display(), std::process::id()));
        let _ = std::fs::remove_file(&part);
        let r = (|| -> std::io::Result<()> {
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o644);
            }
            use std::io::Write;
            let mut fh = o.open(&part)?;
            fh.write_all(text.as_bytes())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fh.set_permissions(std::fs::Permissions::from_mode(0o644))?;
            }
            drop(fh);
            std::fs::rename(&part, &f)
        })();
        match r {
            Ok(()) => written += 1,
            Err(_) => {
                let _ = std::fs::remove_file(&part);
            }
        }
    }
    written > 0
}

pub static TOKEN_WRITTEN: AtomicBool = AtomicBool::new(false);
pub fn write_token() -> bool {
    let w = write_for_launcher("api-token", crate::util::env("HOMEPLUS_TOKEN_FILE"), token());
    TOKEN_WRITTEN.store(w, Ordering::SeqCst);
    w
}

/// The key filter's own token, good for POST /api/key only; kept beside config.json, so a restart writes the same
/// filter.
pub fn key_token() -> String {
    static K: Mutex<String> = Mutex::new(String::new());
    let mut k = K.lock().unwrap();
    if !k.is_empty() {
        return k.clone();
    }
    let file = crate::config::dir().join("key-token");
    if let Ok(kept) = std::fs::read_to_string(&file) {
        let kept = kept.trim();
        if kept.len() == 48 && kept.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)) {
            *k = kept.to_string();
            return k.clone();
        }
    }
    let made = crate::util::hex(&crate::util::random_bytes(24));
    if let Err(e) = crate::config::write_file_atomic(&file, made.as_bytes(), 0o600) {
        crate::log!("key filter: its token not kept:", e.to_string());
    }
    *k = made;
    k.clone()
}

// ---------------------------------------------------------------- the language

fn locales_dir() -> PathBuf {
    crate::util::env("HOMEPLUS_LOCALES_DIR").map(Into::into).unwrap_or_else(|| app_dir().join("assets").join("locales"))
}

static TV_LANGUAGE: Mutex<String> = Mutex::new(String::new());
static NO_FILE_SAID: Mutex<String> = Mutex::new(String::new());

pub fn write_language() {
    write_for_launcher("language", crate::util::env("HOMEPLUS_LANGUAGE_FILE"), &lang::tag());
}

fn language_picked() -> String {
    crate::config::read().get("language").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("auto").to_string()
}

/// Uses the language that's due now, and writes it for the launcher. True if it's another than before.
pub fn use_language() -> bool {
    let picked = language_picked();
    let before = lang::tag();
    let tv = TV_LANGUAGE.lock().unwrap().clone();
    let list = lang::languages(&locales_dir());
    let wanted = lang::choose(Some(&picked), if tv.is_empty() { None } else { Some(&tv) }, &list);
    {
        let mut said = NO_FILE_SAID.lock().unwrap();
        if picked != "auto" && picked != wanted && *said != picked {
            *said = picked.clone();
            crate::log!("language", picked.clone(), "has no file that can be used:", if wanted == "en" { "English".to_string() } else { wanted.clone() });
        }
    }
    if wanted != before {
        lang::use_language(&wanted, &locales_dir());
    }
    write_language();
    lang::tag() != before
}

fn language_changed() {
    crate::log!("Home+ is in", lang::tag(), "now");
    crate::tmdb::forget();
    emit("language");
}

fn watch_language() {
    let refused = Arc::new(AtomicBool::new(false));
    luna::bus().subscribe(
        "luna://com.webos.settingsservice/getSystemSettings",
        &json!({ "keys": ["localeInfo"], "subscribe": true }),
        Box::new(move |p: Value| {
            if uninstalling() {
                return;
            }
            let ui = p["settings"]["localeInfo"]["locales"]["UI"].as_str().unwrap_or("").to_string();
            if ui.is_empty() {
                if p["returnValue"] == json!(false) && !refused.load(Ordering::SeqCst) {
                    crate::log!("the TV didn't say which language it's in:", p["errorText"].as_str().unwrap_or("no reason given"));
                }
                if p["returnValue"] == json!(false) {
                    refused.store(true, Ordering::SeqCst);
                }
                return;
            }
            {
                let mut tv = TV_LANGUAGE.lock().unwrap();
                if *tv == ui {
                    return;
                }
                *tv = ui.clone();
            }
            crate::log!("the TV is in", ui);
            std::thread::spawn(|| {
                if use_language() {
                    language_changed();
                } else if language_state().get("offer").is_some() {
                    emit("language");
                }
            });
        }),
    );
}

pub fn language_state() -> Value {
    let cfg = crate::config::read();
    let list = lang::languages(&locales_dir());
    let picked = language_picked();
    let choice = if list.iter().any(|l| l["tag"] == picked.as_str()) { picked } else { "auto".into() };
    let tv = TV_LANGUAGE.lock().unwrap().clone();
    let offered = lang::offer(Some(&choice), if tv.is_empty() { None } else { Some(&tv) }, &list, crate::util::truthy(cfg.get("languageOffered").unwrap_or(&Value::Null)));
    let mut st = json!({
        "language": lang::tag(), "choice": choice, "tv": tv,
        "languages": list.iter().map(|l| json!({ "tag": l["tag"], "name": l["name"], "status": l["status"] })).collect::<Vec<_>>()
    });
    if let Some(o) = offered {
        st["offer"] = json!({ "tag": o["tag"], "name": o["name"] });
    }
    st
}

pub fn set_language(b: &Value) -> crate::error::Res<()> {
    if b["offered"] == json!(true) && b.get("language").is_none() {
        crate::config::update(|c| {
            c.insert("languageOffered".into(), json!(true));
        })?;
        return Ok(());
    }
    let picked = b["language"].as_str().unwrap_or("").to_string();
    if picked != "auto" && !lang::languages(&locales_dir()).iter().any(|l| l["tag"] == picked.as_str()) {
        return Err(crate::error::Fail::new("no such language"));
    }
    crate::config::update(|c| {
        c.insert("language".into(), Value::from(picked.clone()));
        if picked != "auto" || b["offered"] == json!(true) {
            c.insert("languageOffered".into(), json!(true));
        }
    })?;
    if use_language() {
        language_changed();
    }
    Ok(())
}

// ---------------------------------------------------------------- the TV's apps

#[derive(Clone, Default)]
pub struct AppImages {
    pub icon: Vec<String>,
    pub art: Vec<String>,
    pub folder: Option<String>,
}

pub static IMAGES: Mutex<Option<HashMap<String, AppImages>>> = Mutex::new(None);
pub static TITLES: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
static LOGGED_SAMPLE: AtomicBool = AtomicBool::new(false);

fn generic_art(name: &str) -> bool {
    let l = name.to_lowercase();
    l.contains("default_background") || l.ends_with("_preview.png") || l.ends_with("_preview.jpg") || l.ends_with("_preview.jpeg")
}

fn resolve(p: &Value, folder: Option<&str>) -> Option<String> {
    let p = p.as_str().filter(|s| !s.is_empty())?;
    Some(if p.starts_with('/') { p.to_string() } else { PathBuf::from(folder.unwrap_or("/")).join(p).to_string_lossy().into_owned() })
}

fn index_apps(apps: &[Value]) {
    if !apps.is_empty() && !LOGGED_SAMPLE.swap(true, Ordering::SeqCst) {
        let sample: Vec<Value> = apps.iter().take(3).map(|a| {
            let mut o = Map::new();
            for k in ["id", "folderPath", "icon", "largeIcon", "mediumIcon", "bgImage"] {
                if let Some(v) = a.get(k) {
                    o.insert(k.into(), v.clone());
                }
            }
            Value::Object(o)
        }).collect();
        crate::log!("listApps", json!(apps.len()), "apps; sample:", Value::Array(sample));
    }
    let mut next = HashMap::new();
    let mut titles = HashMap::new();
    for a in apps {
        let id = a["id"].as_str().unwrap_or("").to_string();
        let f = a["folderPath"].as_str();
        let icon = ["extraLargeIcon", "mediumLargeIcon", "largeIcon", "icon", "mediumIcon"].iter().filter_map(|k| resolve(&a[*k], f)).collect();
        let art = resolve(&a["bgImage"], f).into_iter().filter(|p| !generic_art(std::path::Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().as_str())).collect();
        next.insert(id.clone(), AppImages { icon, art, folder: f.map(str::to_string) });
        titles.insert(id.clone(), a["title"].as_str().filter(|s| !s.is_empty()).unwrap_or(&id).to_string());
    }
    *IMAGES.lock().unwrap() = Some(next);
    *TITLES.lock().unwrap() = Some(titles);
}

pub fn list_apps() -> Value {
    let r = luna::call(&format!("{APPMGR}/listApps"), json!({}));
    if let Some(apps) = r["apps"].as_array() {
        index_apps(apps);
    }
    r
}

pub fn title_of(id: &str) -> Option<String> {
    TITLES.lock().unwrap().as_ref().and_then(|t| t.get(id).cloned())
}

fn mime(path: &std::path::Path) -> Option<&'static str> {
    Some(match path.extension()?.to_string_lossy().to_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

pub fn mime_of(path: &str) -> &'static str {
    mime(std::path::Path::new(path)).unwrap_or("application/octet-stream")
}

/// An image file inside the app's own folder, links resolved; else None.
fn inside_app(file: &str, folder: &str) -> Option<String> {
    let real = std::fs::canonicalize(file).ok()?;
    let dir = std::fs::canonicalize(folder).ok()?;
    (real.starts_with(&dir) && real != dir && mime(&real).is_some() && real.is_file()).then(|| real.to_string_lossy().into_owned())
}

fn guess_icon(folder: &str) -> Option<String> {
    let re = regex_lite::Regex::new(r"(?i)icon.*\.(png|jpe?g|webp)$").unwrap();
    let big = regex_lite::Regex::new(r"(?i)large|big|130|256|512").unwrap();
    let mut names: Vec<String> = std::fs::read_dir(folder).ok()?.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| re.is_match(n)).collect();
    names.sort_by_key(|n| if big.is_match(n) { 0 } else { 1 });
    names.first().and_then(|n| inside_app(&PathBuf::from(folder).join(n).to_string_lossy(), folder))
}

pub fn image_file(kind: &str, id: &str) -> Option<String> {
    let known = IMAGES.lock().unwrap().as_ref().map(|m| m.contains_key(id)).unwrap_or(false);
    if !known {
        list_apps();
    }
    let entry = IMAGES.lock().unwrap().as_ref().and_then(|m| m.get(id).cloned());
    let Some(entry) = entry else {
        crate::log!("image: unknown app", id);
        return None;
    };
    let folder = entry.folder.clone()?;
    let list = if kind == "icon" { &entry.icon } else { &entry.art };
    let mut file = list.iter().find_map(|f| inside_app(f, &folder));
    if file.is_none() && kind == "icon" {
        file = guess_icon(&folder);
    }
    if file.is_none() && kind == "icon" {
        crate::log!("image: no icon file for", id, json!(entry.icon), "folder", folder);
    }
    file
}

// ---------------------------------------------------------------- Recents

fn recents_file() -> String {
    crate::util::env("HOMEPLUS_RECENTS_FILE").unwrap_or_else(|| "/tmp/homeplus-recents.json".into())
}

pub static LAST_USED: Mutex<Option<Vec<(String, f64)>>> = Mutex::new(None);

pub fn last_used<T>(f: impl FnOnce(&mut Vec<(String, f64)>) -> T) -> T {
    let mut g = LAST_USED.lock().unwrap();
    let v = g.get_or_insert_with(|| {
        crate::tmp::read(&recents_file())
            .ok()
            .and_then(|t| serde_json::from_str::<Map<String, Value>>(&t).ok())
            .map(|m| m.into_iter().map(|(k, v)| (k, v.as_f64().unwrap_or(0.0))).collect())
            .unwrap_or_default()
    });
    f(v)
}

pub fn save_recents() {
    let o: Map<String, Value> = last_used(|v| v.iter().map(|(k, at)| (k.clone(), crate::media_server::num(*at))).collect());
    let _ = crate::tmp::write(&recents_file(), Value::Object(o).to_string().as_bytes());
}

// ---------------------------------------------------------------- luna methods

fn fail(r: Request, text: &str) {
    r.respond(json!({ "returnValue": false, "errorText": text }));
}

/// Who may call Home+'s luna methods: luna-send (the TV's own tools, LG Input Hook's scripts) and Home+ itself.
pub fn trusted(sender: &str) -> bool {
    sender == NATIVE_ID || sender.strip_prefix("com.webos.lunasend-").map(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).unwrap_or(false)
}

fn register(method: &'static str, handler: fn(Request)) {
    luna::bus().register(method, Arc::new(move |r: Request| {
        if !trusted(&r.sender) {
            let s: String = r.sender.chars().take(80).collect();
            crate::log!("luna: refused", method, "from", if s.is_empty() { "?".to_string() } else { s });
            return fail(r, "not permitted: Home+ answers only luna-send and Home+");
        }
        handler(r)
    }));
}

fn with_return(v: Value) -> Value {
    let mut o = json!({ "returnValue": true });
    if let (Some(a), Some(b)) = (o.as_object_mut(), v.as_object()) {
        for (k, x) in b {
            a.insert(k.clone(), x.clone());
        }
    }
    o
}

fn register_methods() {
    luna::bus().register("ping", Arc::new(|r: Request| {
        r.respond(json!({ "returnValue": true, "version": VERSION, "uid": uid(), "imagePort": port() }))
    }));
    register("startup", |r| {
        let v = if crate::home_chooser::installed() { Ok(json!({ "launched": false })) } else { crate::default_home::startup() };
        match v {
            Ok(v) => r.respond(with_return(v)),
            Err(e) => fail(r, &e.message),
        }
    });
    register("setHomeOverride", |r| match crate::home::set_home_override(&r.payload) {
        Ok(v) => r.respond(v),
        Err(e) => fail(r, &e.message),
    });
    register("control", |r| {
        let p = r.payload.clone();
        match crate::control::act(p["action"].as_str().unwrap_or(""), &p["value"], &p).and_then(|_| crate::control::state()) {
            Ok(st) => r.respond(with_return(st)),
            Err(e) => fail(r, &e.message),
        }
    });
    register("tmdbSetup", |r| {
        let p = r.payload.clone();
        let res = (|| {
            let mut st = crate::tmdb::status();
            if p.get("region").is_some() {
                st = crate::tmdb::set_region(p["region"].as_str().unwrap_or(""))?;
            }
            if p.get("key").is_some() {
                crate::tmdb::set_key(p["key"].as_str().unwrap_or(""))?;
                st = crate::tmdb::status();
            }
            Ok::<Value, crate::error::Fail>(st)
        })();
        match res {
            Ok(st) => r.respond(with_return(st)),
            Err(e) => fail(r, &e.message),
        }
    });
    register("traktSetup", |r| {
        let id = r.payload["clientId"].as_str().unwrap_or("").to_string();
        if id.is_empty() {
            return fail(r, "clientId is required");
        }
        let st = crate::trakt::setup(&id, r.payload["clientSecret"].as_str().unwrap_or(""));
        r.respond(with_return(st))
    });
    register("traktStatus", |r| r.respond(with_return(crate::trakt::status())));
    register("traktLink", |r| match crate::trakt::start_device() {
        Ok(st) => r.respond(with_return(st)),
        Err(e) => fail(r, &e.message),
    });
    register("traktDisconnect", |r| r.respond(with_return(crate::trakt::disconnect())));
    register("stremioStatus", |r| {
        let cfg = crate::config::read();
        r.respond(json!({ "returnValue": true, "connected": cfg.get("stremioAuthKey").map(crate::util::truthy).unwrap_or(false),
            "email": cfg.get("stremioEmail").and_then(Value::as_str).unwrap_or("") }))
    });
    register("stremioLogin", |r| {
        let (email, password) = (r.payload["email"].as_str().unwrap_or("").to_string(), r.payload["password"].as_str().unwrap_or("").to_string());
        if email.is_empty() || password.is_empty() {
            return fail(r, "email and password are required");
        }
        match crate::api::stremio_login(&email, &password) {
            Ok(()) => r.respond(json!({ "returnValue": true, "connected": true })),
            Err(e) => fail(r, &e.message),
        }
    });
    register("stremioLogout", |r| {
        crate::api::stremio_sign_out();
        r.respond(json!({ "returnValue": true, "connected": false }))
    });
    register("jellyfinServer", |r| match crate::jellyfin::set_server(r.payload["url"].as_str().unwrap_or("")) {
        Ok(()) => r.respond(with_return(crate::jellyfin::status())),
        Err(e) => fail(r, &e.message),
    });
}

// ---------------------------------------------------------------- start-up

fn power() -> (bool, u64) {
    crate::home::power()
}

pub fn start() {
    let t0 = std::time::Instant::now();
    crate::log::start();
    crate::log!("start", json!({ "version": VERSION, "uid": uid(), "rust": true }));
    std::panic::set_hook(Box::new(|info| {
        crate::log!("uncaught:", info.to_string());
    }));
    if let Err(e) = luna::init(&name()) {
        crate::log!("luna:", e);
        std::process::exit(1);
    }
    let _ = crate::default_home::POWER.set(power);
    crate::home_chooser::setup(app_dir().parent().map(|p| p.to_path_buf()).unwrap_or_else(|| ".".into()), crate::home::on_home_chooser);
    crate::keyfilter::setup(crate::keyfilter::Setup {
        dir: crate::config::dir,
        api: format!("http://127.0.0.1:{}/api/key", port()),
        token: key_token,
        app_id: NATIVE_ID.into(),
        lg_home: LG_HOME.into(),
    });
    crate::settings::setup(crate::settings::Deps {
        set_prefs: crate::api::set_prefs,
        home: crate::home::home_state,
        set_home: crate::home::set_home,
        apps: || crate::api::api_apps().unwrap_or_default(),
        tv_apps: || crate::api::api_system()["settings"].as_array().cloned().unwrap_or_default(),
        accounts: crate::api::accounts,
        version: VERSION,
        elevated: is_root,
        updates_automatic: Some(crate::updates::automatic),
        updates_set_automatic: Some(crate::updates::set_automatic),
        language: language_state,
    });
    register_methods();
    crate::home::start();
    write_token();
    use_language();
    watch_language();
    crate::ambient::init();
    crate::updates::init();
    crate::updates::start();
    crate::youtube::start();
    crate::api::serve(t0);
}

pub fn tv_region() -> Option<String> {
    static C: Mutex<Option<String>> = Mutex::new(None);
    let mut c = C.lock().unwrap();
    if c.is_none() {
        let r = luna::call("luna://com.webos.settingsservice/getSystemSettings", json!({ "category": "option", "keys": ["smartServiceCountryCode2"] }));
        *c = Some(r["settings"]["smartServiceCountryCode2"].as_str().unwrap_or("").to_string());
    }
    c.clone().filter(|s| !s.is_empty())
}

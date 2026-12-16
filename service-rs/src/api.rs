//! The local HTTP API on 127.0.0.1 (`service/service.js`'s `handleApi` and its image server): the launcher's only way
//! in. Each request needs the per-start token (but /api/status and /api/restart); a browser's (an Origin) or one for
//! another host is refused. And what its routes need: the apps, Continue Watching, the Top Shelf, opening apps,
//! pictures through the service, Stremio.

use crate::error::{Fail, Res};
use crate::lang::tr;
use crate::luna;
use crate::service::{self, APPMGR, NATIVE_ID, OLD_ID};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::Read;
use std::sync::Mutex;

const STREMIO_API: &str = "https://api.strem.io/api/";
const CACHE_MS: u64 = 60 * 1000;
const META: &str = "https://images.metahub.space";
const IMAGE_CACHE_MAX: u64 = 64 * 1024 * 1024;
const IMAGE_MAX_BYTES: usize = 8 * 1024 * 1024;
const HIDDEN_APPS: [&str; 5] = [NATIVE_ID, OLD_ID, "com.webos.app.home", "com.webos.app.homeconnect", "com.webos.app.voice"];
const KEEP_APPS: [&str; 3] = ["org.webosbrew.hbchannel", "org.webosbrew.inputhook", NATIVE_ID];

// ---------------------------------------------------------------- answers

pub fn send_json(req: tiny_http::Request, code: u16, v: &Value) {
    let r = tiny_http::Response::from_data(v.to_string().into_bytes())
        .with_status_code(code)
        .with_header(tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap());
    let _ = req.respond(r);
}

fn send_bytes(req: tiny_http::Request, code: u16, kind: &str, data: Vec<u8>, cache: &str) {
    let mut r = tiny_http::Response::from_data(data).with_status_code(code).with_header(tiny_http::Header::from_bytes("Content-Type", kind).unwrap());
    if !cache.is_empty() {
        r = r.with_header(tiny_http::Header::from_bytes("Cache-Control", cache).unwrap());
    }
    let _ = req.respond(r);
}

fn send_status(req: tiny_http::Request, code: u16) {
    let _ = req.respond(tiny_http::Response::empty(code));
}

fn header(req: &tiny_http::Request, name: &str) -> Option<String> {
    req.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name)).map(|h| h.value.as_str().to_string())
}

fn read_body(req: &mut tiny_http::Request) -> Value {
    let mut buf = vec![];
    let _ = req.as_reader().take(65536).read_to_end(&mut buf);
    let v: Value = serde_json::from_slice(if buf.is_empty() { b"{}" } else { &buf }).unwrap_or_else(|_| json!({}));
    if v.is_object() { v } else { json!({}) }
}

// ---------------------------------------------------------------- pictures through the service

static REMOTE: Mutex<Option<HashMap<String, (String, String)>>> = Mutex::new(None);

fn image_key(s: &str) -> String {
    crate::util::sha1_hex(s.as_bytes())[..16].to_string()
}

/// A picture's address for the launcher: through the service, only those that came back in Home+'s own results.
pub fn proxied(url: &Value, fallback: &Value) -> Value {
    let Some(u) = url.as_str().filter(|s| !s.is_empty()) else { return json!("") };
    let fb = fallback.as_str().unwrap_or("");
    let key = image_key(&if fb.is_empty() { u.to_string() } else { format!("{u}\0{fb}") });
    REMOTE.lock().unwrap().get_or_insert_with(HashMap::new).insert(key.clone(), (u.to_string(), fb.to_string()));
    json!(format!("/img/{key}"))
}

fn p(v: &Value) -> Value {
    proxied(v, &Value::Null)
}

fn image_cache_dir() -> Option<std::path::PathBuf> {
    let d = crate::config::dir().join("images");
    std::fs::create_dir_all(&d).ok()?;
    Some(d)
}

fn image_timeout() -> u64 {
    crate::util::env("HOMEPLUS_FETCH_TIMEOUT_MS").and_then(|s| s.parse().ok()).filter(|&n| n > 0).unwrap_or(15000)
}
fn image_deadline() -> u64 {
    crate::util::env("HOMEPLUS_FETCH_DEADLINE_MS").and_then(|s| s.parse().ok()).filter(|&n| n > 0).unwrap_or(30000)
}

/// Where a picture may come from: another web server, not this TV. None: nowhere.
fn picture_url(location: &str, from: Option<&str>, first: bool) -> Option<String> {
    let abs = if location.contains("://") {
        location.to_string()
    } else {
        let base = from?;
        let (scheme, rest) = base.split_once("://")?;
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        if location.starts_with("//") {
            format!("{scheme}:{location}")
        } else if location.starts_with('/') {
            format!("{scheme}://{host}{location}")
        } else {
            let path = &rest[host.len()..];
            let dir = path.split(['?', '#']).next().unwrap_or("").rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            format!("{scheme}://{host}{dir}/{location}")
        }
    };
    let lower = abs.to_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    let host = crate::net::host_of(&abs);
    let preview_art = if std::env::var_os("HOMEPLUS_PREVIEW_ART_STRICT").is_none() { crate::util::env("HOMEPLUS_PREVIEW_ART") } else { None };
    let ours = first && preview_art.map(|a| abs.starts_with(&format!("{a}/"))).unwrap_or(false);
    (ours || !crate::net::on_this_tv(&host)).then_some(abs)
}

fn trim_images() {
    static PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if PENDING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        crate::util::sleep_ms(10000);
        PENDING.store(false, std::sync::atomic::Ordering::SeqCst);
        let Some(dir) = image_cache_dir() else { return };
        let mut files: Vec<(std::path::PathBuf, std::time::SystemTime, u64)> = std::fs::read_dir(&dir)
            .map(|rd| rd.flatten().filter_map(|e| { let m = e.metadata().ok()?; Some((e.path(), m.modified().ok()?, m.len())) }).collect())
            .unwrap_or_default();
        let mut total: u64 = files.iter().map(|f| f.2).sum();
        if total <= IMAGE_CACHE_MAX {
            return;
        }
        files.sort_by_key(|f| f.1);
        for (f, _, size) in files {
            if total <= IMAGE_CACHE_MAX * 8 / 10 {
                break;
            }
            let _ = std::fs::remove_file(f);
            total -= size;
        }
    });
}

/// A picture's server answering: its body to stream, and its type. Err: the status to answer with instead.
fn fetch_picture(url: &str, started: u64) -> Result<(String, crate::net::Resp), u16> {
    let mut u = match picture_url(url, None, true) {
        Some(u) => u,
        None => {
            crate::log::log(&["image: a picture from the TV itself, or not from a web server, refused"]);
            return Err(404);
        }
    };
    for depth in 0..5 {
        let left = (started + image_deadline()).saturating_sub(crate::util::now_ms());
        if left == 0 {
            return Err(502);
        }
        let req = crate::net::Req::new("GET", &u).timeout_ms(image_timeout().min(left)).kind(crate::net::Kind::Get).off_tv().streaming();
        let resp = crate::net::send(req).map_err(|_| 502u16)?;
        if (300..400).contains(&resp.status) && depth < 4 {
            if let Some(loc) = resp.header("location").map(str::to_string) {
                match picture_url(&loc, Some(&u), false) {
                    Some(next) => {
                        u = next;
                        continue;
                    }
                    None => {
                        crate::log::log(&["image: a redirect to the TV itself, or not to a web server, refused"]);
                        return Err(502);
                    }
                }
            }
        }
        if resp.status != 200 {
            return Err(404);
        }
        if resp.header("content-length").and_then(|l| l.parse::<usize>().ok()).map(|l| l > IMAGE_MAX_BYTES).unwrap_or(false) {
            return Err(502);
        }
        let kind = resp.header("content-type").unwrap_or("image/jpeg").to_string();
        return Ok((kind, resp));
    }
    Err(502)
}

/// The picture on its way: what comes is passed on and, with a cache, written beside it, kept once it's whole. Past
/// its deadline, too big, or cut short by its server, it ends in an error (the launcher's copy is cut short too) and
/// what came of it goes. The launcher hanging up (it's dropped): with a cache, the download goes on into it; without,
/// it stops.
struct Tee {
    up: Box<dyn Read + Send>,
    file: Option<(std::fs::File, std::path::PathBuf, std::path::PathBuf)>,
    deadline: u64,
    got: usize,
    over: bool,
}

impl Tee {
    fn step(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if crate::util::now_ms() >= self.deadline {
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "took too long"));
        }
        let n = self.up.read(buf)?;
        self.got += n;
        if self.got > IMAGE_MAX_BYTES {
            return Err(std::io::Error::new(std::io::ErrorKind::Other, "too big"));
        }
        if let Some((f, _, _)) = self.file.as_mut() {
            use std::io::Write;
            f.write_all(&buf[..n])?;
        }
        Ok(n)
    }
    fn finish(&mut self, whole: bool) {
        self.over = true;
        if let Some((f, part, keep)) = self.file.take() {
            drop(f);
            if whole && std::fs::rename(&part, &keep).is_ok() {
                trim_images();
            } else {
                let _ = std::fs::remove_file(&part);
            }
        }
    }
}

impl Read for Tee {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.over {
            return Ok(0);
        }
        match self.step(buf) {
            Ok(0) => {
                self.finish(true);
                Ok(0)
            }
            Ok(n) => Ok(n),
            Err(e) => {
                self.finish(false);
                Err(e)
            }
        }
    }
}

impl Drop for Tee {
    fn drop(&mut self) {
        if self.over {
            return;
        }
        if self.file.is_none() {
            return; /* (no cache: the download stops with the launcher's) */
        }
        // the launcher hung up: it still comes into the cache, there the next time it's on show
        let mut rest = Tee { up: std::mem::replace(&mut self.up, Box::new(std::io::empty())), file: self.file.take(), deadline: self.deadline, got: self.got, over: false };
        self.over = true;
        std::thread::spawn(move || {
            let mut buf = [0u8; 16384];
            loop {
                match rest.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });
    }
}

fn send_image(req: tiny_http::Request, key: &str, url: &str, fallback: &str) {
    let started = crate::util::now_ms();
    let mut tries = vec![(key.to_string(), url.to_string())];
    if !fallback.is_empty() {
        tries.push((image_key(fallback), fallback.to_string()));
    }
    let mut last = 404;
    for (i, (k, u)) in tries.iter().enumerate() {
        if i > 0 && crate::util::now_ms() - started >= image_deadline() {
            break;
        }
        let file = image_cache_dir().map(|d| d.join(k));
        if let Some(f) = &file {
            if let Ok(buf) = std::fs::read(f) {
                if !buf.is_empty() {
                    let _ = std::fs::File::options().append(true).open(f).and_then(|fh| fh.set_modified(std::time::SystemTime::now()));
                    let kind = if buf[0] == 0x89 { "image/png" } else { "image/jpeg" };
                    return send_bytes(req, 200, kind, buf, "max-age=86400");
                }
            }
        }
        match fetch_picture(u, started) {
            Ok((kind, resp)) => {
                static PARTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let cache = file.and_then(|f| {
                    let part = std::path::PathBuf::from(format!("{}.{}.part", f.display(), PARTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1));
                    std::fs::File::create(&part).ok().map(|fh| (fh, part, f))
                });
                let mut tee = Tee { up: resp.body, file: cache, deadline: started + image_deadline(), got: 0, over: false };
                // written here, chunked: cut short, the connection is let go at once, and the launcher sees it wasn't whole
                let mut w = req.into_writer();
                use std::io::Write;
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nCache-Control: max-age=86400\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
                if w.write_all(head.as_bytes()).and_then(|_| w.flush()).is_err() {
                    return; /* (the launcher went: the Tee carries on into the cache, or stops) */
                }
                let mut buf = vec![0u8; 16384];
                loop {
                    match tee.read(&mut buf) {
                        Ok(0) => {
                            let _ = w.write_all(b"0\r\n\r\n").and_then(|_| w.flush());
                            break;
                        }
                        Ok(n) => {
                            let ok = w.write_all(format!("{n:x}\r\n").as_bytes()).and_then(|_| w.write_all(&buf[..n])).and_then(|_| w.write_all(b"\r\n")).and_then(|_| w.flush());
                            if ok.is_err() {
                                break; /* (hung up: dropping the Tee keeps it coming into the cache) */
                            }
                        }
                        Err(_) => {
                            // cut short: a chunk that can't be read ends it for the launcher at once (the connection
                            // itself stays tiny_http's, which would hold it open for its next request)
                            let _ = w.write_all(b"\r\nx\r\n").and_then(|_| w.flush());
                            break;
                        }
                    }
                }
                drop(w);
                return;
            }
            Err(code) => last = code,
        }
    }
    send_status(req, last)
}

// ---------------------------------------------------------------- the apps

fn hex_color(c: &Value) -> String {
    let s = c.as_str().unwrap_or("").trim_start_matches('#');
    if s.len() == 6 && s.chars().all(|x| x.is_ascii_hexdigit()) { format!("#{}", s.to_lowercase()) } else { String::new() }
}

fn deletable(a: &Value) -> bool {
    a["removable"] == json!(true) && !crate::util::truthy(&a["systemApp"]) && !KEEP_APPS.contains(&a["id"].as_str().unwrap_or(""))
}

pub fn api_apps() -> Res<Vec<Value>> {
    let r = service::list_apps();
    let Some(apps) = r["apps"].as_array() else {
        return Err(Fail::new(format!("the TV didn't list its apps: {}", r["errorText"].as_str().unwrap_or("no answer"))));
    };
    let images = service::IMAGES.lock().unwrap().clone().unwrap_or_default();
    Ok(apps
        .iter()
        .filter(|a| a["visible"] != json!(false) && !HIDDEN_APPS.contains(&a["id"].as_str().unwrap_or("")) && !a["id"].as_str().unwrap_or("").starts_with("com.atvlauncher."))
        .map(|a| {
            let id = a["id"].as_str().unwrap_or("");
            let e = images.get(id).cloned().unwrap_or_default();
            let c = hex_color(&a["iconColor"]);
            json!({
                "id": id, "title": a["title"].as_str().filter(|s| !s.is_empty()).unwrap_or(id),
                "icon": if e.icon.is_empty() { String::new() } else { format!("/icon/{}", crate::util::encode_component(id)) },
                "art": if e.art.is_empty() { String::new() } else { format!("/art/{}", crate::util::encode_component(id)) },
                "color": if c.is_empty() { hex_color(&a["bgColor"]) } else { c }, "removable": deletable(a)
            })
        })
        .collect())
}

pub fn api_system() -> Value {
    let r = service::list_apps();
    let ids: Vec<&str> = r["apps"].as_array().map(|a| a.iter().filter_map(|x| x["id"].as_str()).collect()).unwrap_or_default();
    let settings: Vec<Value> = crate::home::SETTINGS_APPS.iter().filter(|(id, _)| ids.contains(id)).map(|(id, label)| json!({ "id": id, "label": tr(label) })).collect();
    json!({ "settings": settings })
}

pub fn api_running() -> Res<Value> {
    let r = luna::call(&format!("{APPMGR}/running"), json!({}));
    let apps = api_apps()?;
    let running: Vec<String> = r["running"].as_array().map(|a| a.iter().filter_map(|x| x["id"].as_str().map(str::to_string)).collect()).unwrap_or_default();
    if !r.is_null() && r["returnValue"] != json!(false) {
        service::last_used(|v| v.retain(|(k, _)| running.contains(k)));
        service::save_recents();
    }
    let used = service::last_used(|v| v.clone());
    let mut opened: Vec<(&Value, f64)> = running
        .iter()
        .filter_map(|id| {
            let a = apps.iter().find(|a| a["id"] == id.as_str())?;
            let at = used.iter().find(|(k, _)| k == id)?.1;
            Some((a, at))
        })
        .collect();
    opened.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    Ok(json!({ "apps": opened.into_iter().map(|(a, _)| a.clone()).collect::<Vec<_>>() }))
}

pub fn overlay_recents() -> Res<Value> {
    let apps: Vec<Value> = api_running()?["apps"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|a| {
            let id = a["id"].as_str().unwrap_or("");
            let icon = if crate::util::truthy(&a["icon"]) { service::image_file("icon", id) } else { None };
            json!({ "id": id, "title": a["title"], "color": a["color"], "icon": icon.map(|i| format!("file://{}", i.replace(' ', "%20"))).unwrap_or_default() })
        })
        .collect();
    Ok(json!({ "returnValue": true, "apps": apps, "front": crate::home::last_foreground() }))
}

fn delete_app(id: &str) -> Res<Value> {
    let r = service::list_apps();
    let a = r["apps"].as_array().and_then(|l| l.iter().find(|x| x["id"] == id).cloned());
    let Some(a) = a.filter(deletable) else {
        let name = r["apps"].as_array().and_then(|l| l.iter().find(|x| x["id"] == id)).and_then(|x| x["title"].as_str().filter(|s| !s.is_empty())).unwrap_or(id).to_string();
        return Err(crate::problem!("%s can't be deleted", name));
    };
    let dev = a["folderPath"].as_str().unwrap_or("").starts_with("/media/developer/");
    let r = if dev {
        luna::call("luna://com.webos.appInstallService/dev/remove", json!({ "id": id }))
    } else {
        luna::call(&format!("{APPMGR}/removeLaunchPoint"), json!({ "launchPointId": format!("{id}_default") }))
    };
    if r.is_null() || r["returnValue"] == json!(false) {
        return Err(Fail::new(r["errorText"].as_str().unwrap_or("the TV didn't delete it")));
    }
    crate::log!("deleted", id, if dev { "(developer app)" } else { "" });
    service::last_used(|v| v.retain(|(k, _)| k != id));
    service::save_recents();
    Ok(json!({ "returnValue": true, "deleted": id }))
}

// ---------------------------------------------------------------- the Top Shelf

fn api_featured(id: &str) -> Value {
    if service::title_of(id).is_none() {
        service::list_apps();
    }
    let has_art = service::IMAGES.lock().unwrap().as_ref().and_then(|m| m.get(id).map(|e| !e.art.is_empty())).unwrap_or(false);
    let prefs = crate::config::read().get("prefs").cloned().unwrap_or_else(|| json!({}));
    let details = prefs["topShelfDetails"] != "off";
    let own = !prefs["hiddenRecommendations"].as_array().map(|a| a.iter().any(|x| x == id)).unwrap_or(false);
    let title = service::title_of(id);
    let f = crate::youtube::featured(id)
        .or_else(|| if own { crate::recommendations::featured(id, title.as_deref().unwrap_or(""), details) } else { None })
        .unwrap_or_else(|| crate::tmdb::featured(title.as_deref(), has_art));
    let items: Vec<Value> = f["items"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|mut it| {
            let fb = it.as_object_mut().and_then(|o| o.remove("backgroundFallback")).unwrap_or(Value::Null);
            it["background"] = proxied(&it["background"], &fb);
            it["logo"] = p(&it["logo"]);
            it
        })
        .collect();
    json!({ "kind": f["kind"], "provider": f["provider"], "items": items })
}

// ---------------------------------------------------------------- Continue Watching

struct Stremio {
    cache: (u64, Option<Vec<Value>>),
    continued: Vec<Value>,
    pending: Option<(Value, Value, u64)>,
    error: String,
    poll: u64,
}
static ST: Mutex<Stremio> = Mutex::new(Stremio { cache: (0, None), continued: vec![], pending: None, error: String::new(), poll: 0 });

fn stremio(method: &str, body: &Value) -> Res<Value> {
    let r = crate::net::post_json(&format!("{STREMIO_API}{method}"), body)?;
    if crate::util::truthy(&r["error"]) {
        let e = &r["error"];
        return Err(Fail::new(e["message"].as_str().map(str::to_string).unwrap_or_else(|| e.to_string())));
    }
    Ok(r["result"].clone())
}

fn parse_video_id(v: &str) -> (i64, i64) {
    let re = regex_lite::Regex::new(r"^(.+):(\d+):(\d+)$").unwrap();
    let Some(m) = re.captures(v) else { return (0, 0) };
    let ep: i64 = m[3].parse().unwrap_or(0);
    if ["kitsu", "mal", "anilist", "anidb"].contains(&&m[1]) {
        return (0, ep);
    }
    (m[2].parse().unwrap_or(0), ep)
}

fn enc(s: &str) -> String {
    crate::util::encode_component(s).replace("%3A", ":").replace("%3a", ":")
}

fn to_item(li: &Value) -> Value {
    let st = &li["state"];
    let id = li["_id"].as_str().unwrap_or("").to_string();
    let imdb = id.len() > 2 && id.starts_with("tt") && id[2..].chars().all(|c| c.is_ascii_digit());
    let kind = li["type"].as_str().unwrap_or("").to_string();
    let vid = st["video_id"].as_str().filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| if kind == "movie" { id.clone() } else { String::new() });
    let (season, episode) = parse_video_id(&vid);
    let duration = st["duration"].as_f64().unwrap_or(0.0);
    let offset = st["timeOffset"].as_f64().unwrap_or(0.0);
    let large = |u: &Value| -> String {
        let s = u.as_str().unwrap_or("");
        let re = regex_lite::Regex::new(r"^https://images\.metahub\.space/(background|poster)/(?:small|medium)/").unwrap();
        re.replace(s, |c: &regex_lite::Captures| format!("{META}/{}/large/", &c[1])).into_owned()
    };
    let bg = large(&li["background"]);
    let background = if !bg.is_empty() { bg.clone() } else if imdb { format!("{META}/background/large/{id}/img") } else { String::new() };
    let thumbnail = if imdb { format!("{META}/background/medium/{id}/img") } else if !bg.is_empty() { bg } else { large(&li["poster"]) };
    let num = crate::media_server::num;
    json!({
        "id": id, "type": li["type"], "name": li["name"],
        "poster": li["poster"].as_str().unwrap_or(""), "background": background, "thumbnail": thumbnail,
        "logo": li["logo"].as_str().filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| if imdb { format!("{META}/logo/medium/{id}/img") } else { String::new() }),
        "season": season, "episode": episode,
        "progress": num(if duration > 0.0 { (offset / duration).min(1.0) } else { 0.0 }),
        "remainingMin": num(if duration > 0.0 { ((duration - offset) / 60000.0).round().max(1.0) } else { 0.0 }),
        "videoId": if vid.is_empty() { id.clone() } else { vid.clone() },
        "position": num((offset / 1000.0).floor()),
        "lastWatched": if crate::util::truthy(&st["lastWatched"]) { st["lastWatched"].clone() } else if crate::util::truthy(&li["_mtime"]) { li["_mtime"].clone() } else { json!("") },
        "deepLink": format!("stremio:///detail/{}/{}{}", enc(&kind), enc(&id), if vid.is_empty() { String::new() } else { format!("/{}", enc(&vid)) }),
    })
}

fn continue_watching(auth: &str) -> Res<Vec<Value>> {
    let lib = stremio("datastoreGet", &json!({ "authKey": auth, "collection": "libraryItem", "ids": [], "all": true }))?;
    let lw = |li: &Value| li["state"]["lastWatched"].as_str().unwrap_or("").to_string();
    let mut list: Vec<Value> = lib
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|li| (!crate::util::truthy(&li["removed"]) || crate::util::truthy(&li["temp"])) && crate::util::truthy(&li["state"]) && li["state"]["timeOffset"].as_f64().unwrap_or(0.0) > 0.0)
        .collect();
    list.sort_by(|a, b| lw(b).cmp(&lw(a)));
    Ok(list.iter().take(15).map(to_item).collect())
}

fn js_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "undefined".into(),
        other => other.to_string(),
    }
}

pub fn api_continue() -> Value {
    let cfg = crate::config::read();
    let auth = cfg.get("stremioAuthKey").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let mut lists: Vec<Vec<Value>> = vec![];
    if let Some(auth) = &auth {
        let r = (|| -> Res<Vec<Value>> {
            let fresh = { let s = ST.lock().unwrap(); s.cache.1.is_some() && crate::util::now_ms() - s.cache.0 <= CACHE_MS };
            if !fresh {
                match continue_watching(auth) {
                    Ok(items) => ST.lock().unwrap().cache = (crate::util::now_ms(), Some(items)),
                    Err(e) => {
                        let mut s = ST.lock().unwrap();
                        if s.cache.1.is_none() {
                            return Err(e);
                        }
                        crate::log!("stremio: refresh failed, keeping the last list:", e.message);
                        s.cache.0 = crate::util::now_ms() - CACHE_MS + 60 * 1000;
                    }
                }
            }
            let items = ST.lock().unwrap().cache.1.clone().unwrap_or_default();
            Ok(items.into_iter().map(|mut it| {
                let mut o = Map::new();
                o.insert("source".into(), json!("stremio"));
                for (k, v) in it.as_object_mut().unwrap().iter() {
                    o.insert(k.clone(), v.clone());
                }
                Value::Object(o)
            }).collect())
        })();
        lists.push(r.unwrap_or_else(|e| {
            crate::log!("continue source failed", e.message);
            vec![]
        }));
    }
    lists.push(crate::trakt::playback().unwrap_or_else(|e| {
        crate::log!("continue source failed", e.message);
        vec![]
    }));
    let mut by_id: Vec<Value> = vec![];
    for it in lists.into_iter().flatten() {
        match by_id.iter_mut().find(|p| p["id"] == it["id"]) {
            Some(prev) => {
                if js_str(&it["lastWatched"]) > js_str(&prev["lastWatched"]) {
                    *prev = it;
                }
            }
            None => by_id.push(it),
        }
    }
    by_id.sort_by(|a, b| js_str(&b["lastWatched"]).cmp(&js_str(&a["lastWatched"])));
    by_id.truncate(16);
    ST.lock().unwrap().continued = by_id.clone();
    let off = cfg.get("prefs").map(|p| p["topShelfDetails"] == "off").unwrap_or(false);
    let items: Vec<Value> = by_id
        .iter()
        .map(|it| {
            let mut o = it.clone();
            if !off {
                if let Some(d) = crate::tmdb::details_by_imdb(it["id"].as_str().unwrap_or(""), it["type"].as_str().unwrap_or("")) {
                    for (k, v) in d.as_object().unwrap() {
                        o[k] = v.clone();
                    }
                }
            }
            o["background"] = p(&it["background"]);
            o["thumbnail"] = p(&it["thumbnail"]);
            o["logo"] = p(&it["logo"]);
            o["poster"] = p(&it["poster"]);
            o
        })
        .collect();
    let t = crate::trakt::status();
    json!({
        "source": "stremio", "connected": auth.is_some() || t["connected"] == json!(true), "stremio": auth.is_some(), "trakt": t, "items": items,
        "jellyfin": crate::jellyfin::status(), "plex": crate::plex::status(), "emby": crate::emby::status(), "tmdb": crate::tmdb::status(),
        "youtube": crate::youtube::status(), "stremioOrigin": crate::stremio_origin::status()
    })
}

fn media_items(source: &str) -> Res<Vec<Value>> {
    match source {
        "jellyfin" => crate::jellyfin::items(false),
        "plex" => crate::plex::items(),
        _ => crate::emby::items(false),
    }
}

fn media_status(source: &str) -> Value {
    match source {
        "jellyfin" => crate::jellyfin::status(),
        "plex" => crate::plex::status(),
        _ => crate::emby::status(),
    }
}

fn api_media_continue(source: &str) -> Value {
    let items = media_items(source).unwrap_or_else(|e| {
        crate::log!(source, "continue failed", e.message);
        vec![]
    });
    let items: Vec<Value> = items.into_iter().map(|mut it| {
        it["background"] = p(&it["background"]);
        it["thumbnail"] = p(&it["thumbnail"]);
        it["logo"] = p(&it["logo"]);
        it
    }).collect();
    json!({ "source": source, "connected": media_status(source)["connected"], "items": items })
}

pub fn accounts() -> Value {
    json!({ "stremio": stremio_status(), "trakt": crate::trakt::status(), "jellyfin": crate::jellyfin::status(), "plex": crate::plex::status(),
        "emby": crate::emby::status(), "tmdb": crate::tmdb::status(), "youtube": crate::youtube::status(), "stremioOrigin": crate::stremio_origin::status() })
}

// ---------------------------------------------------------------- Stremio sign-in

fn stremio_link() -> String {
    crate::util::env("HOMEPLUS_STREMIO_LINK").unwrap_or_else(|| "https://link.stremio.com".into())
}

pub fn stremio_status() -> Value {
    let cfg = crate::config::read();
    let mut s = ST.lock().unwrap();
    if s.pending.as_ref().map(|p| crate::util::now_ms() > p.2).unwrap_or(false) {
        s.pending = None;
    }
    json!({
        "connected": cfg.get("stremioAuthKey").map(crate::util::truthy).unwrap_or(false),
        "user": cfg.get("stremioEmail").and_then(Value::as_str).unwrap_or(""),
        "pending": s.pending.as_ref().map(|p| json!({ "code": p.0, "url": "link.stremio.com", "qr": p.1 })).unwrap_or(Value::Null),
        "error": s.error,
    })
}

fn stremio_start_link() -> Res<Value> {
    ST.lock().unwrap().error.clear();
    let r = crate::net::request_json("GET", &format!("{}/api/v2/create?type=Create", stremio_link()), &[], None, 10000)?;
    let res = r.1.as_ref().map(|j| j["result"].clone()).unwrap_or(Value::Null);
    if r.0 != 200 || !crate::util::truthy(&res["code"]) {
        ST.lock().unwrap().error = tr("Stremio didn\u{2019}t give a sign-in code. Try again.");
        return Ok(stremio_status());
    }
    let gen = {
        let mut s = ST.lock().unwrap();
        s.pending = Some((res["code"].clone(), res["qrcode"].clone(), crate::util::now_ms() + 10 * 60 * 1000));
        s.poll += 1;
        s.poll
    };
    crate::log::log(&["stremio: link code issued"]);
    std::thread::spawn(move || loop {
        crate::util::sleep_ms(3000);
        let code = {
            let mut s = ST.lock().unwrap();
            if s.poll != gen {
                return;
            }
            match &s.pending {
                Some(p) if crate::util::now_ms() <= p.2 => p.0.clone(),
                _ => {
                    s.pending = None;
                    return;
                }
            }
        };
        match crate::net::request_json("GET", &format!("{}/api/v2/read?type=Read&code={}", stremio_link(), crate::util::encode_component(&js_str(&code))), &[], None, 10000) {
            Ok((_, Some(j))) if crate::util::truthy(&j["result"]["authKey"]) => {
                let key = j["result"]["authKey"].clone();
                let _ = crate::config::update(|c| {
                    c.insert("stremioAuthKey".into(), key);
                });
                let mut s = ST.lock().unwrap();
                s.cache = (0, None);
                s.pending = None;
                drop(s);
                crate::log::log(&["stremio: signed in with a code"]);
                return;
            }
            Ok(_) => {}
            Err(e) => crate::log!("stremio: link poll error", e.message),
        }
    });
    Ok(stremio_status())
}

pub fn stremio_sign_out() -> Value {
    let cfg = crate::config::read();
    if let Some(k) = cfg.get("stremioAuthKey").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        let _ = stremio("logout", &json!({ "type": "Logout", "authKey": k }));
    }
    let _ = crate::config::update(|c| {
        c.remove("stremioAuthKey");
        c.remove("stremioEmail");
    });
    {
        let mut s = ST.lock().unwrap();
        s.cache = (0, None);
        s.pending = None;
        s.poll += 1;
    }
    stremio_status()
}

pub fn stremio_login(email: &str, password: &str) -> Res<()> {
    let r = stremio("login", &json!({ "type": "Login", "email": email, "password": password, "facebook": false }))?;
    let Some(k) = r["authKey"].as_str().filter(|s| !s.is_empty()).map(str::to_string) else { return Err(Fail::new("No auth key returned")) };
    crate::config::update(|c| {
        c.insert("stremioAuthKey".into(), Value::from(k));
        c.insert("stremioEmail".into(), Value::from(email));
    })?;
    ST.lock().unwrap().cache = (0, None);
    Ok(())
}

// ---------------------------------------------------------------- opening apps

static HINT: Mutex<Option<(String, u64)>> = Mutex::new(None);
static HINT_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn show_toast(message: &str) {
    let m: String = message.chars().take(200).collect();
    luna::call("luna://com.webos.notification/createToast", json!({ "sourceId": NATIVE_ID, "message": m }));
}

fn open_app(id: &str, params: &Value, toast: Option<&str>, recommendation: Option<&str>) -> Value {
    crate::home::clear_wake();
    let video = recommendation.and_then(|r| crate::youtube::content_id(id, r));
    let direct = if let Some(v) = &video {
        crate::recommendations::open(id, v).ok().flatten().or_else(|| Some(luna::call(&format!("{APPMGR}/launch"), json!({ "id": id, "params": { "contentTarget": v } }))))
    } else if let Some(r) = recommendation {
        crate::recommendations::launch(id, r)
    } else {
        None
    };
    let opened_title = direct.as_ref().map(|d| d["returnValue"] != json!(false)).unwrap_or(false);
    let r = if opened_title {
        direct.unwrap()
    } else if crate::util::truthy(params) {
        luna::call(&format!("{APPMGR}/launch"), json!({ "id": id, "params": params }))
    } else {
        luna::call(&format!("{APPMGR}/launch"), json!({ "id": id }))
    };
    if let Some(t) = toast.filter(|t| !t.is_empty()) {
        if !opened_title && !r.is_null() && r["returnValue"] != json!(false) {
            let g = HINT_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            *HINT.lock().unwrap() = Some((t.to_string(), g));
            std::thread::spawn(move || {
                crate::util::sleep_ms(1500);
                let m = {
                    let mut h = HINT.lock().unwrap();
                    match h.as_ref() {
                        Some((m, gg)) if *gg == g => {
                            let m = m.clone();
                            *h = None;
                            Some(m)
                        }
                        _ => None,
                    }
                };
                if let Some(m) = m {
                    show_toast(&m);
                }
            });
        }
    }
    r
}

/// What happened since: the hint says this instead, or, gone already, this follows it.
fn tell_instead(message: &str) {
    let mut h = HINT.lock().unwrap();
    if let Some(x) = h.as_mut() {
        x.0 = message.to_string();
    } else {
        drop(h);
        show_toast(message);
    }
}

fn where_it_is(app: &str, item: &Value) -> String {
    if service::title_of(app).is_none() {
        service::list_apps();
    }
    crate::tr!("“%s” is in %s’s Continue Watching", js_str(&item["name"]), service::title_of(app).unwrap_or_else(|| app.to_string()))
}

const PAIR_HINT: &str = "Note the code at the top of the screen, then press Home and type it in Home+";

fn stremio_known(id: &str) -> Option<Value> {
    let has = ST.lock().unwrap().continued.iter().any(|i| i["id"] == id);
    if !has {
        api_continue();
    }
    ST.lock().unwrap().continued.iter().find(|i| i["id"] == id).cloned().filter(|it| !it["id"].as_str().unwrap_or("").starts_with("trakt-"))
}

fn resume(b: &Value) -> (u16, Value) {
    let app = b["app"].as_str().unwrap_or("").to_string();
    let source = b["source"].as_str().unwrap_or("").to_string();
    let id = b["id"].as_str().map(str::to_string).unwrap_or_else(|| js_str(&b["id"]));
    let from_start = crate::util::truthy(&b["fromStart"]);
    let origin = source == "stremio";
    let can = if origin { app == crate::stremio_origin::APP } else { source == "jellyfin" };
    let run = crate::home::new_resume_run(&app);
    if app.is_empty() || !can {
        return (400, json!({ "returnValue": false, "errorText": "app and a source that can play are required" }));
    }
    let item = if origin { stremio_known(&id) } else { crate::jellyfin::known(&id) };
    let Some(item) = item else { return (404, json!({ "returnValue": false, "errorText": "that title isn't in the list" })) };
    let has_pos = crate::util::truthy(&item["positionTicks"]) || crate::util::truthy(&item["position"]);
    let hint = crate::tr!(if has_pos && !from_start { "Resuming “%s”" } else { "Playing “%s”" }, js_str(&item["name"]));
    if origin && !from_start && crate::stremio_origin::takes_links() {
        let Some(target) = crate::stremio_origin::title_link(&item) else {
            return (404, json!({ "returnValue": false, "errorText": "Stremio Origin can't be sent to that title" }));
        };
        let front = crate::home::last_foreground();
        if !crate::stremio_origin::closed(&|| crate::home::resume_wanted(run) && crate::home::last_foreground() == front) {
            return (200, json!({ "returnValue": true, "superseded": true }));
        }
        return (200, open_app(&app, &json!({ "contentTarget": target }), Some(&hint), None));
    }
    if origin && !from_start && crate::stremio_origin::status()["paired"] != json!(true) {
        let w = where_it_is(&app, &item);
        return (200, open_app(&app, &Value::Null, Some(&w), None));
    }
    let r = open_app(&app, &if origin { json!({ "cast": 1 }) } else { Value::Null }, Some(&hint), None);
    if !r.is_null() && r["returnValue"] != json!(false) {
        let (app2, item2) = (app.clone(), item.clone());
        std::thread::spawn(move || {
            let wanted = || crate::home::resume_wanted(run);
            let played = if origin {
                let r = crate::stremio_origin::play(&item2, from_start, &wanted);
                if r["unpaired"] == json!(true) && wanted() {
                    tell_instead(&tr("Stremio Origin no longer knows Home+. Pair them again in Home+’s Settings → Accounts."));
                    true
                } else {
                    r["played"] == json!(true)
                }
            } else {
                crate::jellyfin::play_on_tv(item2["id"].as_str().unwrap_or(""), from_start, &wanted)
            };
            if played || !wanted() {
                return;
            }
            tell_instead(&where_it_is(&app2, &item2));
        });
    }
    (200, r)
}

// ---------------------------------------------------------------- prefs

pub fn set_prefs(bd: &Value) -> Res<Value> {
    let prefs = crate::config::update(|c| {
        let mut p = c.get("prefs").and_then(Value::as_object).cloned().unwrap_or_default();
        if let Some(o) = bd.as_object() {
            for (k, v) in o {
                p.insert(k.clone(), v.clone());
            }
        }
        c.insert("prefs".into(), Value::Object(p.clone()));
        Value::Object(p)
    })?;
    Ok(prefs)
}

// ---------------------------------------------------------------- the routes

fn with_qr(mut st: Value) -> Value {
    if crate::util::truthy(&st["pending"]["qr"]) {
        let q = p(&st["pending"]["qr"]);
        st["pending"]["qr"] = q;
    }
    st
}

fn route(req: tiny_http::Request, path: &str, query: &str) {
    let method = req.method().clone();
    let mut slot = Some(req);
    let post = method == tiny_http::Method::Post;
    let q = |k: &str| -> Option<String> {
        query.split('&').filter_map(|kv| kv.split_once('=').or(Some((kv, "")))).find(|(a, _)| *a == k).map(|(_, v)| crate::util::decode_component(&v.replace('+', " ")))
    };
    let r: Res<Option<(u16, Value)>> = (|| {
        Ok(Some(match path {
            "/api/updates" => {
                if !(post || method == tiny_http::Method::Get) {
                    (405, json!({ "returnValue": false, "errorText": "Method not allowed" }))
                } else if post {
                    (200, crate::updates::act(&read_body(slot.as_mut().unwrap()))?)
                } else {
                    (200, crate::updates::state())
                }
            }
            "/api/apps" => (200, json!({ "apps": api_apps()? })),
            "/api/stremio" | "/api/continue" => {
                let s = q("source").unwrap_or_default();
                (200, if ["jellyfin", "plex", "emby"].contains(&s.as_str()) { api_media_continue(&s) } else { api_continue() })
            }
            "/api/featured" => (200, api_featured(&q("app").unwrap_or_default())),
            "/api/overlay" if post => (200, crate::home::overlay_event(&read_body(slot.as_mut().unwrap()))?.unwrap_or_else(|| json!({ "returnValue": true }))),
            "/api/control" => {
                if post {
                    let bd = read_body(slot.as_mut().unwrap());
                    if bd["action"] == "input" {
                        crate::home::clear_wake();
                    }
                    crate::control::act(bd["action"].as_str().unwrap_or(""), &bd["value"], &bd)?;
                    crate::log!("control:", bd["action"].clone(), if bd.get("value").is_none() { json!("") } else { bd["value"].clone() });
                }
                (200, crate::control::state()?)
            }
            "/api/system" => (200, api_system()),
            "/api/running" => (200, api_running()?),
            "/api/close" if post => {
                let bd = read_body(slot.as_mut().unwrap());
                let ids: Vec<String> = if crate::util::truthy(&bd["all"]) {
                    api_running()?["apps"].as_array().map(|a| a.iter().filter_map(|x| x["id"].as_str().map(str::to_string)).collect()).unwrap_or_default()
                } else {
                    vec![js_str(&bd["id"])].into_iter().filter(|s| !s.is_empty() && s != "undefined").collect()
                };
                for id in &ids {
                    luna::call(&format!("{APPMGR}/closeByAppId"), json!({ "id": id }));
                    service::last_used(|v| v.retain(|(k, _)| k != id));
                }
                service::save_recents();
                crate::log!("closed", json!(ids));
                (200, json!({ "returnValue": true, "closed": ids }))
            }
            "/api/remove" if post => {
                let bd = read_body(slot.as_mut().unwrap());
                (200, delete_app(bd["id"].as_str().unwrap_or(""))?)
            }
            "/api/uninstall" if post => {
                let mut v = json!({ "returnValue": true });
                for (k, x) in crate::home::uninstall()?.as_object().unwrap() {
                    v[k] = x.clone();
                }
                (200, v)
            }
            "/api/home" => {
                if post {
                    let bd = read_body(slot.as_mut().unwrap());
                    crate::home::set_home(&bd)?;
                }
                (200, crate::home::home_state()?)
            }
            "/api/settings" if post => {
                let bd = read_body(slot.as_mut().unwrap());
                if crate::util::truthy(&bd["row"]) {
                    let dir = if bd["dir"] == json!(-1) || bd["dir"] == "next" { bd["dir"].clone() } else { json!(1) };
                    crate::settings::act(&js_str(&bd["row"]), &dir)?;
                }
                let mut st = crate::settings::state()?;
                st["frame"] = json!("");
                (200, st)
            }
            "/api/events" => {
                service::listen(slot.take().unwrap());
                return Ok(None);
            }
            "/api/key" if post => {
                let bd = read_body(slot.as_mut().unwrap());
                (200, crate::home::remote_key(&js_str(&bd["key"]))?)
            }
            "/api/keys" => (200, crate::keys::status()),
            "/api/keys/open" if post => {
                let bd = read_body(slot.as_mut().unwrap());
                match crate::keys::open(bd["for"].as_str().unwrap_or("")) {
                    Ok(v) => (200, v),
                    Err(e) => (200, json!({ "open": false, "errorText": e.shown() })),
                }
            }
            "/api/keys/close" if post => {
                crate::keys::close();
                (200, crate::keys::status())
            }
            "/api/keys/qr" => match crate::keys::qr_png() {
                Some(png) => {
                    send_bytes(slot.take().unwrap(), 200, "image/png", png, "no-store");
                    return Ok(None);
                }
                None => (404, json!({ "returnValue": false, "errorText": "the keys page isn't open" })),
            },
            "/api/trakt/status" => (200, crate::trakt::status()),
            "/api/trakt/link" if post => (200, crate::trakt::start_device()?),
            "/api/trakt/disconnect" if post => (200, crate::trakt::disconnect()),
            "/api/youtube/status" => (200, crate::youtube::status()),
            "/api/youtube/link" if post => (200, crate::youtube::start_device()?),
            "/api/youtube/disconnect" if post => (200, crate::youtube::disconnect()),
            "/api/launch" if post => {
                let bd = read_body(slot.as_mut().unwrap());
                let id = bd["id"].as_str().unwrap_or("").to_string();
                if id.is_empty() {
                    (400, json!({ "returnValue": false, "errorText": "id is required" }))
                } else {
                    (200, open_app(&id, &bd["params"], bd["toast"].as_str(), bd["recommendationId"].as_str()))
                }
            }
            "/api/resume" if post => {
                let bd = read_body(slot.as_mut().unwrap());
                resume(&bd)
            }
            "/api/layout" => {
                let l = if post { Some(read_body(slot.as_mut().unwrap())) } else { None };
                let layout = match l {
                    Some(l) => {
                        let strs = |v: &Value| v.as_array().map(|a| a.iter().map(|x| Value::from(js_str(x))).collect::<Vec<_>>()).unwrap_or_default();
                        let lay = json!({ "order": strs(&l["order"]), "hidden": strs(&l["hidden"]) });
                        let lc = lay.clone();
                        crate::config::update(|c| {
                            c.insert("layout".into(), lc);
                        })?;
                        lay
                    }
                    None => crate::config::read().get("layout").filter(|v| crate::util::truthy(v)).cloned().unwrap_or_else(|| json!({ "order": [], "hidden": [] })),
                };
                (200, layout)
            }
            "/api/language" => {
                if post {
                    service::set_language(&read_body(slot.as_mut().unwrap()))?;
                }
                (200, service::language_state())
            }
            "/api/prefs" => {
                if post {
                    (200, set_prefs(&read_body(slot.as_mut().unwrap()))?)
                } else {
                    (200, crate::config::read().get("prefs").cloned().unwrap_or_else(|| json!({})))
                }
            }
            "/api/log" if post => {
                let bd = read_body(slot.as_mut().unwrap());
                let m: String = js_str(&bd["message"]).chars().take(500).collect();
                crate::log!("native:", if bd.get("message").map(|v| v.is_null()).unwrap_or(true) { String::new() } else { m });
                (200, json!({ "returnValue": true }))
            }
            _ => {
                // /api/<account>/...
                let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
                if parts.len() == 3 && parts[0] == "api" && ["stremio", "jellyfin", "plex", "emby"].contains(&parts[1]) && ["status", "link", "disconnect", "server"].contains(&parts[2]) {
                    let (who, what) = (parts[1], parts[2]);
                    let status = || match who {
                        "stremio" => stremio_status(),
                        other => media_status(other),
                    };
                    if what == "status" {
                        return Ok(Some((200, with_qr(status()))));
                    }
                    if !post {
                        return Ok(Some((405, json!({ "returnValue": false, "errorText": "POST only" }))));
                    }
                    let v = match (who, what) {
                        ("stremio", "link") => Some(with_qr(stremio_start_link()?)),
                        ("jellyfin", "link") => Some(with_qr(crate::jellyfin::start_link()?)),
                        ("plex", "link") => Some(with_qr(crate::plex::start_link()?)),
                        ("stremio", "disconnect") => Some(stremio_sign_out()),
                        ("jellyfin", "disconnect") => Some(crate::jellyfin::disconnect()),
                        ("plex", "disconnect") => Some(crate::plex::disconnect()),
                        ("emby", "disconnect") => Some(crate::emby::disconnect()),
                        ("jellyfin", "server") => {
                            let bd = read_body(slot.as_mut().unwrap());
                            crate::jellyfin::set_server(bd["url"].as_str().unwrap_or(""))?;
                            Some(crate::jellyfin::status())
                        }
                        _ => None,
                    };
                    if let Some(v) = v {
                        return Ok(Some((200, v)));
                    }
                }
                if let Some(name) = path.strip_prefix("/api/about/qr/").filter(|n| !n.is_empty() && !n.contains('/')) {
                    return match crate::updates::about_qr(name) {
                        Some(png) => {
                            send_bytes(slot.take().unwrap(), 200, "image/png", png, "no-store");
                            Ok(None)
                        }
                        None => Ok(Some((404, json!({ "returnValue": false, "errorText": "not found" })))),
                    };
                }
                if let Some(so) = path.strip_prefix("/api/stremio-origin/") {
                    match so {
                        "status" => return Ok(Some((200, crate::stremio_origin::status()))),
                        "pair" | "code" | "cancel" | "forget" if !post => return Ok(Some((405, json!({ "returnValue": false, "errorText": "POST" })))),
                        "pair" => {
                            let r = open_app(crate::stremio_origin::APP, &Value::Null, Some(&tr(PAIR_HINT)), None);
                            if r.is_null() || r["returnValue"] == json!(false) {
                                return Ok(Some((200, json!({ "error": "unopened" }))));
                            }
                            std::thread::spawn(|| {
                                let p = crate::stremio_origin::pair();
                                match p["error"].as_str() {
                                    Some("unreachable") => tell_instead(&tr("Stremio Origin didn’t answer Home+. Open it once, then try again.")),
                                    Some("locked") => tell_instead(&tr("Stremio Origin takes no codes for a minute after three wrong ones. Try again then.")),
                                    _ => {}
                                }
                            });
                            return Ok(Some((200, crate::stremio_origin::status())));
                        }
                        "code" => {
                            let bd = read_body(slot.as_mut().unwrap());
                            let c = if bd.get("code").map(crate::util::truthy).unwrap_or(false) { js_str(&bd["code"]) } else { String::new() };
                            return Ok(Some((200, crate::stremio_origin::code(&c))));
                        }
                        "cancel" => {
                            crate::stremio_origin::cancel();
                            return Ok(Some((200, crate::stremio_origin::status())));
                        }
                        "forget" => {
                            crate::stremio_origin::forget("in Settings");
                            return Ok(Some((200, crate::stremio_origin::status())));
                        }
                        _ => {}
                    }
                }
                if let Some(key) = path.strip_prefix("/img/").filter(|k| k.len() == 16 && k.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))) {
                    let found = REMOTE.lock().unwrap().as_ref().and_then(|m| m.get(key).cloned());
                    if let Some((u, fb)) = found {
                        send_image(slot.take().unwrap(), key, &u, &fb);
                        return Ok(None);
                    }
                }
                (404, json!({ "returnValue": false, "errorText": "not found" }))
            }
        }))
    })();
    match r {
        Ok(Some((code, v))) => send_json(slot.take().unwrap(), code, &v),
        Ok(None) => {}
        Err(e) => {
            crate::log!("api error", path, e.message.clone());
            send_json(slot.take().unwrap(), 500, &json!({ "returnValue": false, "errorText": e.shown() }));
        }
    }
}

fn token_is(req: &tiny_http::Request, want: &str) -> bool {
    let got = header(req, "X-Homeplus-Token").unwrap_or_default();
    !want.is_empty() && crate::util::same(got.as_bytes(), want.as_bytes())
}

fn allowed(req: &tiny_http::Request) -> bool {
    let host = header(req, "Host").unwrap_or_default();
    let re = regex_lite::Regex::new(r"^(127\.0\.0\.1|localhost)(:\d+)?$").unwrap();
    if !re.is_match(&host) || header(req, "Origin").is_some() {
        return false;
    }
    if token_is(req, service::token()) {
        return true;
    }
    *req.method() == tiny_http::Method::Post && req.url() == "/api/key" && token_is(req, &service::key_token())
}

fn handle(req: tiny_http::Request) {
    let url = req.url().to_string();
    let origin = header(&req, "Origin").is_some();
    if url == "/api/status" && !origin {
        let written = service::write_token();
        service::write_language();
        let c = crate::config::read();
        return send_json(req, 200, &json!({
            "id": service::name(), "version": service::VERSION, "elevated": service::is_root(), "token": written,
            "bootScript": crate::home::initd_exists(), "homeAsked": c.get("homeAsked").map(crate::util::truthy).unwrap_or(false),
            "homeMode": crate::home::home_mode(&c), "onboarded": crate::home::onboarded(&c),
            "tmdbConfigured": c.get("tmdbKey").map(crate::util::truthy).unwrap_or(false), "language": crate::lang::tag()
        }));
    }
    if url == "/api/restart" && *req.method() == tiny_http::Method::Post && !origin && !service::is_root() {
        crate::log::log(&["restart requested (not elevated yet)"]);
        send_json(req, 200, &json!({ "returnValue": true }));
        std::thread::spawn(|| {
            crate::util::sleep_ms(200);
            std::process::exit(0);
        });
        return;
    }
    if !allowed(&req) {
        return send_status(req, 403);
    }
    let (path, query) = url.split_once('?').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or((url.clone(), String::new()));
    if path.starts_with("/api/") || path.starts_with("/img/") {
        return route(req, &path, &query);
    }
    let file = ["icon", "art"].iter().find_map(|kind| {
        let rest = url.strip_prefix(&format!("/{kind}/"))?;
        let raw = rest.split(['/', '?']).next().filter(|s| !s.is_empty())?;
        let id = percent_encoding::percent_decode_str(raw).decode_utf8().ok()?.into_owned();
        service::image_file(kind, &id)
    });
    match file.and_then(|f| std::fs::read(&f).ok().map(|d| (f, d))) {
        Some((f, data)) => send_bytes(req, 200, service::mime_of(&f), data, "max-age=604800"),
        None => send_status(req, 404),
    }
}

/// The image server: 127.0.0.1 only, each request on a thread of its own.
pub fn serve(t0: std::time::Instant) {
    let port = service::port();
    let server = match tiny_http::Server::http(("127.0.0.1", port)) {
        Ok(s) => s,
        Err(e) => {
            crate::log!("image server error", e.to_string());
            // (the old Home+'s service may have the port: keep the luna side up)
            loop {
                crate::util::sleep_ms(3600 * 1000);
            }
        }
    };
    crate::log!("image server listening on", json!(port));
    crate::log!(format!("(started in {} ms)", t0.elapsed().as_millis()));
    for req in server.incoming_requests() {
        std::thread::spawn(move || handle(req));
    }
}

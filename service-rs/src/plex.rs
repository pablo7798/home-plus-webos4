//! Plex (`service/plex.js`): Continue Watching from your Plex Media Server. Sign-in is Plex's PIN (plex.tv/link);
//! then your server (owned first), its local address before remote ones, relay last.

use crate::error::{Fail, Res};
use crate::lang::tr;
use crate::media_server::num;
use serde_json::{json, Value};
use std::sync::Mutex;

fn plex_tv() -> String {
    crate::util::env("HOMEPLUS_PLEX_TV").unwrap_or_else(|| "https://plex.tv".into())
}
fn plex_clients() -> String {
    crate::util::env("HOMEPLUS_PLEX_CLIENTS").unwrap_or_else(|| "https://clients.plex.tv".into())
}

struct Pending {
    id: Value,
    code: Value,
    qr: Value,
    expires_at: u64,
}

struct St {
    pending: Option<Pending>,
    error: String,
    poll: u64,
    cache: (u64, Option<Vec<Value>>),
}

static S: Mutex<St> = Mutex::new(St { pending: None, error: String::new(), poll: 0, cache: (0, None) });

fn account() -> Option<Value> {
    crate::config::read().get("plex").cloned().filter(crate::util::truthy)
}

fn headers(token: Option<&str>) -> Vec<(String, String)> {
    let client = {
        let cfg = crate::config::read();
        match cfg.get("plexClient").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            Some(c) => c.to_string(),
            None => crate::config::update(|c| {
                if let Some(v) = c.get("plexClient").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    return v.to_string();
                }
                let v = crate::util::hex(&crate::util::random_bytes(12));
                c.insert("plexClient".into(), Value::from(v.clone()));
                v
            })
            .unwrap_or_default(),
        }
    };
    let mut h = vec![
        ("X-Plex-Product".to_string(), "Home+".to_string()),
        ("X-Plex-Version".into(), crate::service::VERSION.into()),
        ("X-Plex-Client-Identifier".into(), client),
        ("X-Plex-Platform".into(), "webOS".into()),
        ("X-Plex-Device".into(), "LG TV".into()),
        ("X-Plex-Device-Name".into(), "Home+".into()),
    ];
    if let Some(t) = token.filter(|t| !t.is_empty()) {
        h.push(("X-Plex-Token".into(), t.into()));
    }
    h
}

fn get(url: &str, token: Option<&str>, method: &str, timeout: u64) -> Res<(u16, Option<Value>)> {
    let h = headers(token);
    let hr: Vec<(&str, &str)> = h.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    crate::net::request_json(method, url, &hr, None, timeout)
}

pub fn status() -> Value {
    let a = account();
    let mut s = S.lock().unwrap();
    if s.pending.as_ref().map(|p| crate::util::now_ms() > p.expires_at).unwrap_or(false) {
        s.pending = None;
    }
    json!({
        "connected": a.as_ref().map(|a| crate::util::truthy(&a["serverToken"])).unwrap_or(false),
        "server": a.as_ref().map(|a| a["server"].clone()).unwrap_or(json!("")),
        "user": a.as_ref().map(|a| a["user"].clone()).unwrap_or(json!("")),
        "pending": s.pending.as_ref().map(|p| json!({ "code": p.code, "url": "plex.tv/link", "qr": p.qr })).unwrap_or(Value::Null),
        "error": s.error,
    })
}

fn pick_server(token: &str) -> Res<Option<Value>> {
    let r = get(&format!("{}/api/v2/resources?includeHttps=1&includeRelay=1", plex_clients()), Some(token), "GET", 10000)?;
    let Some(Value::Array(all)) = r.1.filter(|_| r.0 == 200) else {
        return Err(Fail::new(format!("Plex didn't list your servers ({})", r.0)));
    };
    let mut servers: Vec<Value> = all.into_iter().filter(|d| d["provides"].as_str().unwrap_or("").split(',').any(|p| p == "server")).collect();
    servers.sort_by_key(|s| if crate::util::truthy(&s["owned"]) { 0 } else { 1 });
    for s in servers {
        let mut conns = s["connections"].as_array().cloned().unwrap_or_default();
        let rank = |c: &Value| if crate::util::truthy(&c["relay"]) { 2 } else if crate::util::truthy(&c["local"]) { 0 } else { 1 };
        conns.sort_by_key(rank);
        let tok = s["accessToken"].as_str().filter(|t| !t.is_empty()).unwrap_or(token).to_string();
        for c in conns {
            let uri = c["uri"].as_str().unwrap_or("");
            if let Ok(id) = get(&format!("{uri}/identity"), Some(&tok), "GET", 4000) {
                if id.0 == 200 {
                    return Ok(Some(json!({ "url": uri.trim_end_matches('/'), "server": s["name"], "serverToken": tok })));
                }
            }
        }
    }
    Ok(None)
}

fn finish(token: &str) -> Res<()> {
    let Some(server) = pick_server(token)? else {
        S.lock().unwrap().error = tr("Signed in, but none of your Plex servers answered from this TV.");
        return Ok(());
    };
    let user = get(&format!("{}/api/v2/user", plex_tv()), Some(token), "GET", 10000)
        .ok()
        .and_then(|u| u.1)
        .map(|j| if crate::util::truthy(&j["username"]) { j["username"].clone() } else { j["title"].clone() })
        .filter(crate::util::truthy)
        .unwrap_or(json!(""));
    let mut a = json!({ "token": token, "user": user });
    for (k, v) in server.as_object().unwrap() {
        a[k] = v.clone();
    }
    crate::config::update(|c| {
        c.insert("plex".into(), a);
    })?;
    S.lock().unwrap().cache = (0, None);
    crate::log!("plex: connected to", server["server"].clone(), "at", server["url"].clone());
    Ok(())
}

pub fn start_link() -> Res<Value> {
    S.lock().unwrap().error.clear();
    let r = get(&format!("{}/api/v2/pins", plex_tv()), None, "POST", 10000)?;
    let pin = r.1.unwrap_or(Value::Null);
    if (r.0 != 200 && r.0 != 201) || !crate::util::truthy(&pin["code"]) {
        S.lock().unwrap().error = crate::tr!("Plex didn't give a code (%d).", r.0);
        return Ok(status());
    }
    let secs = pin["expiresIn"].as_f64().filter(|n| *n != 0.0).unwrap_or(900.0);
    let gen = {
        let mut s = S.lock().unwrap();
        s.pending = Some(Pending { id: pin["id"].clone(), code: pin["code"].clone(), qr: if crate::util::truthy(&pin["qr"]) { pin["qr"].clone() } else { json!("") }, expires_at: crate::util::now_ms() + (secs * 1000.0) as u64 });
        s.poll += 1;
        s.poll
    };
    crate::log::log(&["plex: link code issued"]);
    std::thread::spawn(move || loop {
        crate::util::sleep_ms(3000);
        let id = {
            let mut s = S.lock().unwrap();
            if s.poll != gen {
                return;
            }
            match &s.pending {
                Some(p) if crate::util::now_ms() <= p.expires_at => p.id.clone(),
                _ => {
                    s.pending = None;
                    return;
                }
            }
        };
        let idv = id.as_str().map(str::to_string).unwrap_or_else(|| id.to_string());
        match get(&format!("{}/api/v2/pins/{idv}", plex_tv()), None, "GET", 10000) {
            Ok((200, Some(j))) if crate::util::truthy(&j["authToken"]) => {
                S.lock().unwrap().pending = None;
                if let Err(e) = finish(j["authToken"].as_str().unwrap_or("")) {
                    crate::log!("plex: poll error", e.message);
                }
                return;
            }
            Ok((404, _)) => {
                let mut s = S.lock().unwrap();
                s.error = tr("The code expired. Try again.");
                s.pending = None;
                return;
            }
            Ok(_) => {}
            Err(e) => crate::log!("plex: poll error", e.message),
        }
    });
    Ok(status())
}

pub fn disconnect() -> Value {
    let _ = crate::config::update(|c| {
        c.remove("plex");
    });
    {
        let mut s = S.lock().unwrap();
        s.pending = None;
        s.error.clear();
        s.cache = (0, None);
        s.poll += 1;
    }
    status()
}

fn to_item(a: &Value, m: &Value) -> Value {
    let ep = m["type"] == "episode";
    let url = a["url"].as_str().unwrap_or("");
    let tok = a["serverToken"].as_str().unwrap_or("");
    let photo = |p: &Value, w: u32, h: u32| match p.as_str().filter(|s| !s.is_empty()) {
        Some(p) => format!("{url}/photo/:/transcode?width={w}&height={h}&minSize=1&upscale=1&url={}&X-Plex-Token={tok}", crate::util::encode_component(p)),
        None => String::new(),
    };
    let t = crate::util::truthy;
    let art = if t(&m["art"]) { m["art"].clone() } else if t(&m["grandparentArt"]) { m["grandparentArt"].clone() } else { json!("") };
    let duration = m["duration"].as_f64().unwrap_or(0.0);
    let offset = m["viewOffset"].as_f64().unwrap_or(0.0);
    let clear = m["Image"].as_array().and_then(|l| l.iter().find(|im| im["type"] == "clearLogo")).cloned();
    let logo = clear
        .and_then(|c| c["url"].as_str().filter(|s| !s.is_empty()).map(str::to_string))
        .map(|u| format!("{url}{u}{}X-Plex-Token={tok}", if u.contains('?') { "&" } else { "?" }))
        .unwrap_or_default();
    let bg = if t(&art) { art.clone() } else { m["thumb"].clone() };
    let th = if ep { if t(&m["thumb"]) { m["thumb"].clone() } else { art.clone() } } else if t(&art) { art.clone() } else { m["thumb"].clone() };
    let last = m["lastViewedAt"].as_f64().filter(|n| *n != 0.0).map(|s| crate::util::iso_time(std::time::UNIX_EPOCH + std::time::Duration::from_millis((s * 1000.0) as u64))).unwrap_or_default();
    json!({
        "id": m["ratingKey"].as_str().map(str::to_string).unwrap_or_else(|| m["ratingKey"].to_string()),
        "source": "plex", "type": if ep { "series" } else { "movie" },
        "name": if ep && t(&m["grandparentTitle"]) { m["grandparentTitle"].clone() } else { m["title"].clone() },
        "background": photo(&bg, 1920, 1080), "thumbnail": photo(&th, 480, 270), "logo": logo, "poster": "",
        "season": if ep && t(&m["parentIndex"]) { m["parentIndex"].clone() } else { json!(0) },
        "episode": if ep && t(&m["index"]) { m["index"].clone() } else { json!(0) },
        "progress": num(if duration > 0.0 { (offset / duration).clamp(0.0, 1.0) } else { 0.0 }),
        "remainingMin": num(if duration > 0.0 { ((duration - offset) / 60000.0).round().max(1.0) } else { 0.0 }),
        "lastWatched": last, "deepLink": ""
    })
}

pub fn items() -> Res<Vec<Value>> {
    {
        let s = S.lock().unwrap();
        if s.cache.1.is_some() && crate::util::now_ms() - s.cache.0 < 60 * 1000 {
            return Ok(s.cache.1.clone().unwrap());
        }
    }
    match fetch_items() {
        Ok(v) => Ok(v),
        Err(e) => {
            let mut s = S.lock().unwrap();
            let Some(items) = s.cache.1.clone() else { return Err(e) };
            crate::log!("plex: refresh failed, keeping the last list:", e.message);
            s.cache.0 = crate::util::now_ms();
            Ok(items)
        }
    }
}

fn fetch_items() -> Res<Vec<Value>> {
    let Some(a) = account().filter(|a| crate::util::truthy(&a["serverToken"])) else { return Ok(vec![]) };
    let url = a["url"].as_str().unwrap_or("").to_string();
    let tok = a["serverToken"].as_str().unwrap_or("").to_string();
    let mut r = get(&format!("{url}/hubs/continueWatching?count=16"), Some(&tok), "GET", 10000)?;
    let mut list: Vec<Value> = vec![];
    if r.0 == 200 && r.1.as_ref().map(|j| crate::util::truthy(&j["MediaContainer"])).unwrap_or(false) {
        for hub in r.1.as_ref().unwrap()["MediaContainer"]["Hub"].as_array().cloned().unwrap_or_default() {
            list.extend(hub["Metadata"].as_array().cloned().unwrap_or_default());
        }
    } else if r.0 == 404 {
        r = get(&format!("{url}/library/onDeck"), Some(&tok), "GET", 10000)?;
        if r.0 == 200 {
            if let Some(j) = &r.1 {
                list = j["MediaContainer"]["Metadata"].as_array().cloned().unwrap_or_default();
            }
        }
    }
    if r.0 == 401 {
        crate::log::log(&["plex: token rejected; sign in again"]);
        disconnect();
        return Ok(vec![]);
    }
    if r.0 != 200 {
        return Err(Fail::new(format!("Plex Continue Watching failed ({})", r.0)));
    }
    let items: Vec<Value> = list.iter().take(16).map(|m| to_item(&a, m)).collect();
    S.lock().unwrap().cache = (crate::util::now_ms(), Some(items.clone()));
    Ok(items)
}

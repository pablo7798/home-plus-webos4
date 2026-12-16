//! Trakt.tv (`service/trakt.js`): device sign-in and Continue Watching (paused playback), with an API app of your own.

use crate::error::{Fail, Res};
use crate::media_server::num;
use serde_json::{json, Value};
use std::sync::Mutex;

const API: &str = "https://api.trakt.tv";
const OOB: &str = "urn:ietf:wg:oauth:2.0:oob";
const LOCALHOST: &str = "http://localhost";
const META: &str = "https://images.metahub.space";

fn request(method: &str, path: &str, body: Option<&Value>, client_id: Option<&str>, token: Option<&str>) -> Res<(u16, Option<Value>)> {
    let data = body.map(|b| b.to_string().into_bytes());
    let mut req = crate::net::Req::new(method, &format!("{API}{path}"))
        .timeout_ms(15000)
        .header("Content-Type", "application/json")
        .header("User-Agent", "HomePlus/1.4 (webOS)")
        .header("trakt-api-version", "2");
    if let Some(c) = client_id.filter(|c| !c.is_empty()) {
        req = req.header("trakt-api-key", c);
    }
    if let Some(t) = token {
        req = req.header("Authorization", &format!("Bearer {t}"));
    }
    if let Some(d) = data.filter(|d| !d.is_empty()) {
        req = req.header("Content-Length", &d.len().to_string()).body(d);
    }
    let resp = crate::net::send(req).map_err(|e| if e.message.starts_with("timed out") { Fail::new("Trakt request timed out") } else { e })?;
    let status = resp.status;
    let buf = resp.bytes(16 * 1024 * 1024).map_err(|_| Fail::new("Trakt connection closed before the reply was complete"))?;
    Ok((status, if buf.is_empty() { None } else { serde_json::from_slice(&buf).ok() }))
}

struct Pending {
    code: Value,
    url: Value,
    expires_at: u64,
}

struct St {
    pending: Option<Pending>,
    poll: u64,
    cache: (u64, Option<Vec<Value>>),
}

static S: Mutex<St> = Mutex::new(St { pending: None, poll: 0, cache: (0, None) });

fn creds() -> (crate::config::Config, String, String) {
    let c = crate::config::read();
    let id = c.get("traktClientId").and_then(Value::as_str).unwrap_or("").to_string();
    let secret = c.get("traktClientSecret").and_then(Value::as_str).unwrap_or("").to_string();
    (c, id, secret)
}

fn save_tokens(t: &Value) {
    let exp = crate::util::now_ms() as f64 + t["expires_in"].as_f64().filter(|n| *n != 0.0).unwrap_or(86400.0) * 1000.0;
    let _ = crate::config::update(|c| {
        c.insert("traktAccess".into(), t["access_token"].clone());
        c.insert("traktRefresh".into(), t["refresh_token"].clone());
        c.insert("traktExpires".into(), num(exp));
    });
    S.lock().unwrap().cache = (0, None);
}

fn token() -> Res<Option<String>> {
    let (cfg, client_id, secret) = creds();
    let Some(access) = cfg.get("traktAccess").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string) else { return Ok(None) };
    let expires = cfg.get("traktExpires").and_then(Value::as_f64).unwrap_or(0.0);
    if (crate::util::now_ms() as f64) < expires - 3600.0 * 1000.0 {
        return Ok(Some(access));
    }
    let mut body = json!({
        "refresh_token": cfg.get("traktRefresh").cloned().unwrap_or(Value::Null), "client_id": client_id,
        "redirect_uri": if secret.is_empty() { LOCALHOST } else { OOB }, "grant_type": "refresh_token"
    });
    if !secret.is_empty() {
        body["client_secret"] = Value::from(secret);
    }
    let r = request("POST", "/oauth/token", Some(&body), None, None)?;
    if let (200, Some(j)) = (&r.0, &r.1) {
        if let Some(t) = j["access_token"].as_str().filter(|s| !s.is_empty()) {
            save_tokens(j);
            crate::log::log(&["trakt: token refreshed"]);
            return Ok(Some(t.to_string()));
        }
    }
    crate::log!("trakt: refresh failed", json!(r.0));
    Ok(Some(access))
}

pub fn status() -> Value {
    let (cfg, client_id, _) = creds();
    let mut s = S.lock().unwrap();
    if s.pending.as_ref().map(|p| crate::util::now_ms() > p.expires_at).unwrap_or(false) {
        s.pending = None;
    }
    json!({
        "configured": !client_id.is_empty(),
        "connected": cfg.get("traktAccess").map(crate::util::truthy).unwrap_or(false),
        "pending": s.pending.as_ref().map(|p| json!({ "code": p.code, "url": p.url })).unwrap_or(Value::Null),
    })
}

pub fn setup(client_id: &str, secret: &str) -> Value {
    let _ = crate::config::update(|c| {
        c.insert("traktClientId".into(), Value::from(client_id.trim()));
        c.insert("traktClientSecret".into(), Value::from(secret.trim()));
    });
    status()
}

pub fn start_device() -> Res<Value> {
    let (_, client_id, secret) = creds();
    if client_id.is_empty() {
        return Err(Fail::new("Trakt is not set up: run traktSetup with your Client ID"));
    }
    let r = request("POST", "/oauth/device/code", Some(&json!({ "client_id": client_id })), None, None)?;
    let Some(d) = r.1.filter(|_| r.0 == 200) else { return Err(Fail::new(format!("Trakt device code failed ({})", r.0))) };
    let interval = d["interval"].as_f64().filter(|n| *n != 0.0).unwrap_or(5.0);
    let gen = {
        let mut s = S.lock().unwrap();
        s.pending = Some(Pending { code: d["user_code"].clone(), url: d["verification_url"].clone(), expires_at: crate::util::now_ms() + (d["expires_in"].as_f64().unwrap_or(0.0) * 1000.0) as u64 });
        s.poll += 1;
        s.poll
    };
    crate::log!("trakt: device code issued", d["user_code"].clone());
    let device_code = d["device_code"].clone();
    std::thread::spawn(move || loop {
        crate::util::sleep_ms((interval * 1000.0) as u64);
        {
            let mut s = S.lock().unwrap();
            if s.poll != gen {
                return;
            }
            if s.pending.as_ref().map(|p| crate::util::now_ms() > p.expires_at).unwrap_or(true) {
                s.pending = None;
                return;
            }
        }
        let mut body = json!({ "code": device_code, "client_id": client_id });
        if !secret.is_empty() {
            body["client_secret"] = Value::from(secret.clone());
        }
        match request("POST", "/oauth/device/token", Some(&body), None, None) {
            Ok((200, Some(t))) if crate::util::truthy(&t["access_token"]) => {
                save_tokens(&t);
                S.lock().unwrap().pending = None;
                crate::log::log(&["trakt: connected"]);
                return;
            }
            Ok((st, _)) if [404, 409, 410, 418].contains(&st) => {
                crate::log!("trakt: device flow ended", json!(st));
                S.lock().unwrap().pending = None;
                return;
            }
            Ok(_) => {}
            Err(e) => crate::log!("trakt: poll error", e.message),
        }
    });
    Ok(status())
}

pub fn disconnect() -> Value {
    let _ = crate::config::update(|c| {
        c.remove("traktAccess");
        c.remove("traktRefresh");
        c.remove("traktExpires");
    });
    {
        let mut s = S.lock().unwrap();
        s.pending = None;
        s.cache = (0, None);
        s.poll += 1;
    }
    status()
}

fn to_item(p: &Value) -> Option<Value> {
    let ep = p["type"] == "episode";
    let media = if ep { &p["show"] } else { &p["movie"] };
    if !crate::util::truthy(media) || !crate::util::truthy(&media["ids"]) {
        return None;
    }
    let imdb = media["ids"]["imdb"].as_str().unwrap_or("").to_string();
    let runtime = if ep { p["episode"]["runtime"].as_f64() } else { media["runtime"].as_f64() }.unwrap_or(0.0);
    let progress = (p["progress"].as_f64().unwrap_or(0.0) / 100.0).clamp(0.0, 1.0);
    let has_ep = ep && crate::util::truthy(&p["episode"]);
    let season = if has_ep { p["episode"]["season"].clone() } else { json!(0) };
    let episode = if has_ep { p["episode"]["number"].clone() } else { json!(0) };
    let js = |v: &Value| v.as_str().map(str::to_string).unwrap_or_else(|| if v.is_null() { "undefined".into() } else { v.to_string() });
    let video_id = if ep { format!("{imdb}:{}:{}", js(&season), js(&episode)) } else { imdb.clone() };
    let kind = if ep { "series" } else { "movie" };
    Some(json!({
        "id": if imdb.is_empty() { format!("trakt-{}", js(&media["ids"]["trakt"])) } else { imdb.clone() },
        "source": "trakt", "type": kind, "name": media["title"],
        "background": if imdb.is_empty() { String::new() } else { format!("{META}/background/large/{imdb}/img") },
        "thumbnail": if imdb.is_empty() { String::new() } else { format!("{META}/background/medium/{imdb}/img") },
        "logo": if imdb.is_empty() { String::new() } else { format!("{META}/logo/medium/{imdb}/img") },
        "poster": "", "season": season, "episode": episode, "progress": num(progress),
        "remainingMin": num(if runtime > 0.0 { (runtime * (1.0 - progress)).round().max(1.0) } else { 0.0 }),
        "videoId": video_id,
        "position": num(if runtime > 0.0 { (runtime * 60.0 * progress).floor() } else { 0.0 }),
        "lastWatched": p["paused_at"].as_str().unwrap_or(""),
        "deepLink": if imdb.is_empty() { String::new() } else { format!("stremio:///detail/{kind}/{imdb}/{video_id}") },
    }))
}

pub fn playback() -> Res<Vec<Value>> {
    {
        let s = S.lock().unwrap();
        if s.cache.1.is_some() && crate::util::now_ms() - s.cache.0 < 60 * 1000 {
            return Ok(s.cache.1.clone().unwrap());
        }
    }
    match fetch_playback() {
        Ok(v) => Ok(v),
        Err(e) => {
            let mut s = S.lock().unwrap();
            let Some(items) = s.cache.1.clone() else { return Err(e) };
            crate::log!("trakt: refresh failed, keeping the last list:", e.message);
            s.cache.0 = crate::util::now_ms();
            Ok(items)
        }
    }
}

fn fetch_playback() -> Res<Vec<Value>> {
    let (_, client_id, _) = creds();
    let t = token()?;
    let (Some(t), false) = (t, client_id.is_empty()) else { return Ok(vec![]) };
    let r = request("GET", "/sync/playback?extended=full&limit=20", None, Some(&client_id), Some(&t))?;
    if r.0 == 401 {
        crate::log::log(&["trakt: token rejected; sign in again"]);
        disconnect();
        return Ok(vec![]);
    }
    let Some(Value::Array(list)) = r.1.filter(|_| r.0 == 200) else { return Err(Fail::new(format!("Trakt playback failed ({})", r.0))) };
    let items: Vec<Value> = list.iter().filter_map(to_item).collect();
    S.lock().unwrap().cache = (crate::util::now_ms(), Some(items.clone()));
    Ok(items)
}

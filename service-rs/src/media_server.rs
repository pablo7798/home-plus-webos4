//! What a Jellyfin and an Emby server have in common (`service/media-server.js`): found on the network, a title
//! described and what you're watching listed the same way. How you sign in to one is its own.

use crate::error::{Fail, Res};
use serde_json::{json, Value};
use std::sync::Mutex;

const TICKS_PER_MIN: f64 = 600000000.0;
const QUERY: &str = "limit=16&mediaTypes=Video&enableImageTypes=Primary,Backdrop,Thumb,Logo&imageTypeLimit=1&enableUserData=true";

pub struct MediaServer {
    pub id: &'static str,
    pub name: &'static str,
    pub api: &'static str,
    pub resume_routes: fn(&str) -> Vec<String>,
    pub forgotten: fn(),
    cache: Mutex<(u64, Option<Vec<Value>>)>,
}

impl MediaServer {
    pub const fn new(id: &'static str, name: &'static str, api: &'static str, resume_routes: fn(&str) -> Vec<String>, forgotten: fn()) -> MediaServer {
        MediaServer { id, name, api, resume_routes, forgotten, cache: Mutex::new((0, None)) }
    }

    /// { url, name, userId, user, token }
    pub fn account(&self) -> Option<Value> {
        crate::config::read().get(self.id).cloned().filter(crate::util::truthy)
    }

    pub fn device_id(&self) -> String {
        let key = format!("{}Device", self.id);
        let cfg = crate::config::read();
        if let Some(v) = cfg.get(&key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            return v.to_string();
        }
        crate::config::update(|c| {
            if let Some(v) = c.get(&key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                return v.to_string();
            }
            let v = crate::util::hex(&crate::util::random_bytes(8));
            c.insert(key.clone(), Value::from(v.clone()));
            v
        })
        .unwrap_or_default()
    }

    /// Jellyfin reads Authorization; older servers (and Emby) X-Emby-Authorization.
    pub fn auth(&self, token: Option<&str>) -> Vec<(String, String)> {
        let mut h = format!(r#"MediaBrowser Client="Home+", Device="LG TV", DeviceId="{}", Version="{}""#, self.device_id(), crate::service::VERSION);
        if let Some(t) = token.filter(|t| !t.is_empty()) {
            h.push_str(&format!(r#", Token="{t}""#));
        }
        vec![("Authorization".into(), h.clone()), ("X-Emby-Authorization".into(), h)]
    }

    pub fn status(&self) -> Value {
        let a = self.account();
        let cfg = crate::config::read();
        json!({
            "connected": a.as_ref().map(|a| crate::util::truthy(&a["token"])).unwrap_or(false),
            "server": a.as_ref().map(|a| a["name"].clone()).unwrap_or(json!("")),
            "user": a.as_ref().map(|a| a["user"].clone()).unwrap_or(json!("")),
            "serverUrl": cfg.get(&format!("{}Server", self.id)).filter(|v| crate::util::truthy(v)).cloned().unwrap_or(json!("")),
        })
    }

    /// Servers on this network answer "who is JellyfinServer?" (or EmbyServer) on UDP 7359.
    pub fn discover(&self, ms: u64) -> Vec<Value> {
        let mut found: Vec<(String, Value)> = vec![];
        let sock = match std::net::UdpSocket::bind("0.0.0.0:0") {
            Ok(s) => s,
            Err(e) => {
                crate::log!(format!("{}: discovery failed", self.id), e.to_string());
                return vec![];
            }
        };
        let _ = sock.set_broadcast(true);
        if let Err(e) = sock.send_to(format!("who is {}Server?", self.name).as_bytes(), "255.255.255.255:7359") {
            crate::log!(format!("{}: discovery failed", self.id), e.to_string());
        }
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
        let mut buf = [0u8; 8192];
        loop {
            let left = end.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break;
            }
            let _ = sock.set_read_timeout(Some(left));
            match sock.recv_from(&mut buf) {
                Ok((n, _)) => {
                    if let Ok(s) = serde_json::from_slice::<Value>(&buf[..n]) {
                        let addr = s["Address"].as_str().map(str::to_string).unwrap_or_else(|| if s["Address"].is_null() { String::new() } else { s["Address"].to_string() });
                        if !addr.is_empty() && on_network(&addr) {
                            let key = s["Id"].as_str().filter(|x| !x.is_empty()).map(str::to_string).unwrap_or_else(|| addr.clone());
                            let item = json!({ "url": addr.trim_end_matches('/'), "name": s["Name"].as_str().filter(|x| !x.is_empty()).unwrap_or(self.name) });
                            if let Some(f) = found.iter_mut().find(|(k, _)| *k == key) {
                                f.1 = item;
                            } else {
                                found.push((key, item));
                            }
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => break,
                Err(_) => continue,
            }
        }
        found.into_iter().map(|(_, v)| v).collect()
    }

    /// A server's address as someone typed it, without what isn't part of it.
    pub fn address(&self, typed: &str) -> Res<String> {
        address(typed)
    }

    pub fn set_server(&self, url: &str) -> Res<()> {
        let key = format!("{}Server", self.id);
        let v = if url.trim().is_empty() { None } else { Some(address(url)?) };
        crate::config::update(|c| match v {
            Some(v) => {
                c.insert(key, Value::from(v));
            }
            None => {
                c.remove(&key);
            }
        })?;
        Ok(())
    }

    pub fn remember(&self, a: Value) {
        let (n, u) = (a["name"].clone(), a["user"].clone());
        let _ = crate::config::update(|c| {
            c.insert(self.id.into(), a);
        });
        *self.cache.lock().unwrap() = (0, None);
        crate::log!(format!("{}: connected to", self.id), n, "as", u);
    }

    pub fn forget(&self) {
        let _ = crate::config::update(|c| {
            c.remove(self.id);
        });
        *self.cache.lock().unwrap() = (0, None);
        (self.forgotten)();
    }

    pub fn sign_out(&self) {
        if let Some(a) = self.account() {
            if let Some(t) = a["token"].as_str().filter(|t| !t.is_empty()) {
                let h = self.auth(Some(t));
                let hr: Vec<(&str, &str)> = h.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                let _ = crate::net::request_json("POST", &format!("{}{}/Sessions/Logout", a["url"].as_str().unwrap_or(""), self.api), &hr, None, 4000);
            }
        }
        self.forget();
    }

    fn to_item(&self, a: &Value, it: &Value) -> Value {
        let ep = it["Type"] == "Episode";
        let ud = &it["UserData"];
        let run = it["RunTimeTicks"].as_f64().unwrap_or(0.0);
        let pos = ud["PlaybackPositionTicks"].as_f64().unwrap_or(0.0);
        let url = a["url"].as_str().unwrap_or("");
        let token = a["token"].as_str().unwrap_or("");
        let api = self.api;
        let s = |v: &Value| v.as_str().map(str::to_string).unwrap_or_else(|| if v.is_null() { "undefined".into() } else { v.to_string() });
        let img = |of: &Value, kind: &str, w: u32, tag: &Value| {
            let t = if crate::util::truthy(tag) { format!("&tag={}", s(tag)) } else { String::new() };
            format!("{url}{api}/Items/{}/Images/{kind}?maxWidth={w}&quality=85{t}&api_key={token}", s(of))
        };
        let tags = &it["ImageTags"];
        let t = crate::util::truthy;
        let mut background = String::new();
        if it["BackdropImageTags"].as_array().map(|a| !a.is_empty()).unwrap_or(false) {
            background = img(&it["Id"], "Backdrop", 1920, &it["BackdropImageTags"][0]);
        } else if t(&it["ParentBackdropItemId"]) {
            background = img(&it["ParentBackdropItemId"], "Backdrop", 1920, &it["ParentBackdropImageTags"][0]);
        } else if ep && t(&tags["Primary"]) {
            background = img(&it["Id"], "Primary", 1920, &tags["Primary"]);
        } else if t(&tags["Thumb"]) {
            background = img(&it["Id"], "Thumb", 1920, &tags["Thumb"]);
        } else if t(&it["ParentThumbItemId"]) {
            background = img(&it["ParentThumbItemId"], "Thumb", 1920, &it["ParentThumbImageTag"]);
        }
        let thumbnail = if ep && t(&tags["Primary"]) {
            img(&it["Id"], "Primary", 480, &tags["Primary"])
        } else if t(&tags["Thumb"]) {
            img(&it["Id"], "Thumb", 480, &tags["Thumb"])
        } else if t(&it["ParentThumbItemId"]) {
            img(&it["ParentThumbItemId"], "Thumb", 480, &it["ParentThumbImageTag"])
        } else if !background.is_empty() {
            background.replacen("maxWidth=1920", "maxWidth=480", 1)
        } else {
            String::new()
        };
        let logo = if t(&tags["Logo"]) {
            img(&it["Id"], "Logo", 500, &tags["Logo"])
        } else if t(&it["ParentLogoItemId"]) {
            img(&it["ParentLogoItemId"], "Logo", 500, &it["ParentLogoImageTag"])
        } else {
            String::new()
        };
        let name = if ep && t(&it["SeriesName"]) { it["SeriesName"].clone() } else { it["Name"].clone() };
        let progress = if run > 0.0 { (pos / run).clamp(0.0, 1.0) } else { ud["PlayedPercentage"].as_f64().unwrap_or(0.0) / 100.0 };
        let remaining = if run > 0.0 { (((run - pos) / TICKS_PER_MIN).round()).max(1.0) } else { 0.0 };
        json!({
            "id": it["Id"], "source": self.id, "type": if ep { "series" } else { "movie" }, "name": name,
            "background": background, "thumbnail": thumbnail, "logo": logo, "poster": "",
            "season": if ep { it["ParentIndexNumber"].as_f64().filter(|n| *n != 0.0).map(Value::from).unwrap_or(json!(0)) } else { json!(0) },
            "episode": if ep { it["IndexNumber"].as_f64().filter(|n| *n != 0.0).map(Value::from).unwrap_or(json!(0)) } else { json!(0) },
            "positionTicks": num(pos), "progress": num(progress), "remainingMin": num(remaining),
            "lastWatched": ud["LastPlayedDate"].as_str().unwrap_or(""), "deepLink": ""
        })
    }

    /// A call to the server, signed in: None once it says the token's no good (and Home+ forgets it).
    pub fn call(&self, method: &str, a: &Value, path: &str, timeout_ms: u64) -> Res<Option<(u16, Option<Value>)>> {
        let h = self.auth(a["token"].as_str());
        let hr: Vec<(&str, &str)> = h.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let r = crate::net::request_json(method, &format!("{}{}{}", a["url"].as_str().unwrap_or(""), self.api, path), &hr, None, timeout_ms)?;
        if r.0 == 401 {
            crate::log!(format!("{}: token rejected; sign in again", self.id));
            self.forget();
            return Ok(None);
        }
        Ok(Some(r))
    }

    pub fn get(&self, a: &Value, path: &str) -> Res<Option<(u16, Option<Value>)>> {
        self.call("GET", a, path, 10000)
    }

    pub fn items(&self, fresh: bool) -> Res<Vec<Value>> {
        {
            let c = self.cache.lock().unwrap();
            if !fresh && c.1.is_some() && crate::util::now_ms() - c.0 < 60 * 1000 {
                return Ok(c.1.clone().unwrap());
            }
        }
        match self.fetch_items() {
            Ok(v) => Ok(v),
            Err(e) => {
                let mut c = self.cache.lock().unwrap();
                let Some(items) = c.1.clone() else { return Err(e) };
                crate::log!(format!("{}: refresh failed, keeping the last list:", self.id), e.message);
                c.0 = crate::util::now_ms();
                Ok(items)
            }
        }
    }

    fn fetch_items(&self) -> Res<Vec<Value>> {
        let Some(a) = self.account().filter(|a| crate::util::truthy(&a["token"])) else { return Ok(vec![]) };
        let user = a["userId"].as_str().map(str::to_string).unwrap_or_else(|| a["userId"].to_string());
        let mut resume = None;
        for route in (self.resume_routes)(&user) {
            let r = self.get(&a, &format!("{route}{QUERY}"))?;
            let Some(r) = r else { return Ok(vec![]) };
            let st = r.0;
            resume = Some(r);
            if st != 404 {
                break;
            }
        }
        let resume = resume.unwrap_or((0, None));
        if resume.0 != 200 || resume.1.is_none() {
            return Err(Fail::new(format!("{} resume failed ({})", self.name, resume.0)));
        }
        let next = self.get(&a, &format!("/Shows/NextUp?userId={user}&limit=10&enableImageTypes=Primary,Backdrop,Thumb,Logo&imageTypeLimit=1&enableUserData=true"))?;
        let Some(next) = next else { return Ok(vec![]) };
        let rj = resume.1.unwrap();
        let mut list: Vec<Value> = rj["Items"].as_array().cloned().unwrap_or_default().iter().map(|it| self.to_item(&a, it)).collect();
        let seen: Vec<Value> = list.iter().map(|i| i["id"].clone()).collect();
        if next.0 == 200 {
            if let Some(items) = next.1.as_ref().and_then(|j| j["Items"].as_array()) {
                for it in items {
                    if !seen.contains(&it["Id"]) {
                        list.push(self.to_item(&a, it));
                    }
                }
            }
        }
        list.truncate(16);
        *self.cache.lock().unwrap() = (crate::util::now_ms(), Some(list.clone()));
        Ok(list)
    }

    /// A title as the list has it now (asked only with no list yet).
    pub fn known(&self, title: &str) -> Option<Value> {
        let cached = self.cache.lock().unwrap().1.clone();
        let list = match cached {
            Some(l) => l,
            None => self.items(false).ok()?,
        };
        list.into_iter().find(|it| it["id"] == title)
    }
}

/// A number as JSON gives it: whole numbers without ".0".
pub fn num(f: f64) -> Value {
    if f.fract() == 0.0 && f.abs() < 9.0e15 { Value::from(f as i64) } else { Value::from(f) }
}

/// An answer's address: a web server on the network, not this TV.
pub fn on_network(address: &str) -> bool {
    let lower = address.to_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return false;
    }
    let host = crate::net::host_of(address);
    !host.is_empty() && !crate::net::on_this_tv(&host)
}

pub fn address(typed: &str) -> Res<String> {
    let t = typed.trim();
    let lower = t.to_lowercase();
    let u = if lower.starts_with("http://") {
        format!("http://{}", &t[7..])
    } else if lower.starts_with("https://") {
        format!("https://{}", &t[8..])
    } else {
        t.to_string()
    };
    if !u.is_empty() && !(u.starts_with("http://") || u.starts_with("https://")) {
        return Err(Fail::new("The server URL must start with http:// or https://"));
    }
    let host = crate::net::host_of(&u);
    let port_ok = {
        let rest = u.splitn(2, "://").nth(1).unwrap_or("");
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let after = authority.rsplit_once(']').map(|(_, r)| r).unwrap_or(authority);
        match after.rsplit_once(':') {
            Some((_, p)) => p.is_empty() || (p.chars().all(|c| c.is_ascii_digit()) && p.parse::<u32>().map(|n| n <= 65535).unwrap_or(false)),
            None => true,
        }
    };
    if u.is_empty() || host.is_empty() || host.contains(' ') || !port_ok {
        return Err(Fail::new("That doesn’t look like a valid server URL"));
    }
    Ok(u.trim_end_matches('/').to_string())
}

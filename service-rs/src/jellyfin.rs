//! Jellyfin (`service/jellyfin.js`): Continue Watching from your own server. Sign-in is Quick Connect; OK on a title
//! plays it in Jellyfin's own app, through the server (playOnTV).

use crate::error::{Fail, Res};
use crate::lang::tr;
use crate::media_server::MediaServer;
use serde_json::{json, Value};
use std::sync::Mutex;

const TV_DEVICE: &str = "LG Smart TV";
const SESSION_WAIT_MS: u64 = 25000;
const START_WAIT_MS: u64 = 15000;
const POLL_MS: u64 = 1000;
const REGISTER_MS: u64 = 4000;

fn routes(user: &str) -> Vec<String> {
    vec![format!("/UserItems/Resume?userId={user}&"), format!("/Users/{user}/Items/Resume?")]
}

fn forgotten() {
    let mut s = S.lock().unwrap();
    s.pending = None;
    s.error.clear();
    s.not_found = false;
}

pub static SERVER: MediaServer = MediaServer::new("jellyfin", "Jellyfin", "", routes, forgotten);

struct Pending {
    code: Value,
    secret: String,
    url: String,
    name: String,
    expires_at: u64,
}

struct St {
    pending: Option<Pending>,
    error: String,
    not_found: bool,
    poll: u64,
}

static S: Mutex<St> = Mutex::new(St { pending: None, error: String::new(), not_found: false, poll: 0 });

fn auth_headers(token: Option<&str>) -> Vec<(String, String)> {
    SERVER.auth(token)
}

fn req(method: &str, url: &str, body: Option<&Value>) -> Res<(u16, Option<Value>)> {
    let h = auth_headers(None);
    let hr: Vec<(&str, &str)> = h.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    crate::net::request_json(method, url, &hr, body, 10000)
}

pub fn status() -> Value {
    let mut st = SERVER.status();
    let mut s = S.lock().unwrap();
    if s.pending.as_ref().map(|p| crate::util::now_ms() > p.expires_at).unwrap_or(false) {
        s.pending = None;
    }
    st["pending"] = s.pending.as_ref().map(|p| json!({ "code": p.code, "server": p.name })).unwrap_or(Value::Null);
    st["notFound"] = Value::Bool(s.not_found);
    st["error"] = Value::from(s.error.clone());
    st
}

fn finish(url: &str, name: &str, secret: &str) -> Res<()> {
    let r = req("POST", &format!("{url}/Users/AuthenticateWithQuickConnect"), Some(&json!({ "Secret": secret })))?;
    let j = r.1.unwrap_or(Value::Null);
    if r.0 != 200 || !crate::util::truthy(&j["AccessToken"]) {
        return Err(Fail::new(format!("sign-in failed ({})", r.0)));
    }
    SERVER.remember(json!({ "url": url, "name": name, "userId": j["User"]["Id"], "user": j["User"]["Name"], "token": j["AccessToken"] }));
    Ok(())
}

/// Finds the server, asks it for a Quick Connect code, then waits for approval.
pub fn start_link() -> Res<Value> {
    {
        let mut s = S.lock().unwrap();
        s.error.clear();
        s.not_found = false;
    }
    let given = SERVER.status()["serverUrl"].as_str().unwrap_or("").to_string();
    let at = if !given.is_empty() {
        Some(json!({ "url": given, "name": "Jellyfin" }))
    } else {
        let found = SERVER.discover(2500);
        crate::log!("jellyfin: found", json!(found.len()), "server(s)");
        found.into_iter().next()
    };
    let Some(at) = at else {
        let mut s = S.lock().unwrap();
        s.not_found = true;
        s.error = tr("No Jellyfin server found on this network.");
        drop(s);
        return Ok(status());
    };
    let (url, name) = (at["url"].as_str().unwrap_or("").to_string(), at["name"].as_str().unwrap_or("Jellyfin").to_string());
    let r = req("POST", &format!("{url}/QuickConnect/Initiate"), None)?;
    if r.0 == 401 || r.0 == 403 {
        S.lock().unwrap().error = tr("Quick Connect is off on this server. Turn it on in Jellyfin: Dashboard → General.");
        return Ok(status());
    }
    let j = r.1.unwrap_or(Value::Null);
    if r.0 != 200 || !crate::util::truthy(&j["Secret"]) {
        S.lock().unwrap().error = crate::tr!("%s didn't start Quick Connect (%d).", name, r.0);
        return Ok(status());
    }
    let gen = {
        let mut s = S.lock().unwrap();
        s.pending = Some(Pending {
            code: j["Code"].clone(),
            secret: j["Secret"].as_str().map(str::to_string).unwrap_or_else(|| j["Secret"].to_string()),
            url,
            name: name.clone(),
            expires_at: crate::util::now_ms() + 10 * 60 * 1000,
        });
        s.poll += 1;
        s.poll
    };
    crate::log!("jellyfin: Quick Connect code issued by", name);
    std::thread::spawn(move || loop {
        crate::util::sleep_ms(3000);
        let p = {
            let mut s = S.lock().unwrap();
            if s.poll != gen {
                return;
            }
            match &s.pending {
                Some(p) if crate::util::now_ms() <= p.expires_at => (p.url.clone(), p.name.clone(), p.secret.clone()),
                _ => {
                    s.pending = None;
                    return;
                }
            }
        };
        let r = req("GET", &format!("{}/QuickConnect/Connect?secret={}", p.0, crate::util::encode_component(&p.2)), None);
        match r {
            Ok((200, Some(j))) if crate::util::truthy(&j["Authenticated"]) => {
                if let Err(e) = finish(&p.0, &p.1, &p.2) {
                    crate::log!("jellyfin: poll error", e.message);
                    continue;
                }
                S.lock().unwrap().pending = None;
                return;
            }
            Ok((404, _)) => {
                let mut s = S.lock().unwrap();
                s.error = tr("The code expired. Try again.");
                s.pending = None;
                return;
            }
            Ok(_) => {}
            Err(e) => crate::log!("jellyfin: poll error", e.message),
        }
    });
    Ok(status())
}

/// A server Home+ can't find on its own.
pub fn set_server(url: &str) -> Res<()> {
    SERVER.set_server(url)?;
    let mut s = S.lock().unwrap();
    s.error.clear();
    s.not_found = false;
    Ok(())
}

pub fn disconnect() -> Value {
    SERVER.sign_out();
    status()
}

pub fn items(fresh: bool) -> Res<Vec<Value>> {
    SERVER.items(fresh)
}

pub fn known(title: &str) -> Option<Value> {
    SERVER.known(title)
}

fn sessions(a: &Value) -> Res<Vec<Value>> {
    let r = SERVER.get(a, "/Sessions")?.ok_or_else(|| Fail::new("signed out"))?;
    match r.1 {
        Some(Value::Array(l)) if r.0 == 200 => Ok(l),
        _ => Err(Fail::new(format!("sessions failed ({})", r.0))),
    }
}

fn endpoint(ep: &Value) -> String {
    let s = ep.as_str().unwrap_or("").trim().to_lowercase();
    s.strip_prefix("::ffff:").map(str::to_string).unwrap_or(s)
}

fn is_tv_session(s: &Value, me: &str) -> bool {
    if s.is_null() || s["DeviceId"].as_str() == Some(me) {
        return false;
    }
    let dev = s["DeviceName"].as_str().unwrap_or("");
    let client = s["Client"].as_str().unwrap_or("");
    let webos_word = regex_lite::Regex::new(r"(?i)\bwebos\b").unwrap();
    dev == TV_DEVICE || dev.starts_with(TV_DEVICE) || webos_word.is_match(dev) || client.to_lowercase().contains("webos")
}

fn tv_sessions(list: &[Value]) -> Vec<Value> {
    let me_id = SERVER.device_id();
    let mine = list.iter().find(|s| s["DeviceId"].as_str() == Some(&me_id)).map(|m| endpoint(&m["RemoteEndPoint"])).unwrap_or_default();
    if mine.is_empty() {
        return vec![];
    }
    list.iter().filter(|s| is_tv_session(s, &me_id) && endpoint(&s["RemoteEndPoint"]) == mine).cloned().collect()
}

fn describe_sessions(list: &[Value]) -> String {
    let me_id = SERVER.device_id();
    let me = list.iter().find(|s| s["DeviceId"].as_str() == Some(&me_id));
    let mine = me.map(|m| endpoint(&m["RemoteEndPoint"])).unwrap_or_default();
    let others: Vec<String> = list
        .iter()
        .filter(|s| !s.is_null() && s["DeviceId"].as_str() != Some(&me_id))
        .take(6)
        .map(|s| {
            format!(
                "{}/{}(remote={},same={})",
                s["Client"].as_str().filter(|x| !x.is_empty()).unwrap_or("?"),
                s["DeviceName"].as_str().filter(|x| !x.is_empty()).unwrap_or("?"),
                crate::util::truthy(&s["SupportsRemoteControl"]),
                !mine.is_empty() && endpoint(&s["RemoteEndPoint"]) == mine
            )
        })
        .collect();
    format!("me={} others=[{}]", if me.is_some() { if mine.is_empty() { "no-ip" } else { "ok" } } else { "missing" }, others.join(", "))
}

/// OK on a title: tells Jellyfin's app on this TV to play it, from where it stopped. Whether the title started.
pub fn play_on_tv(id: &str, from_start: bool, still_wanted: &dyn Fn() -> bool) -> bool {
    let began = crate::util::now_ms();
    let say = |what: &str| crate::log!(format!("jellyfin: resume {id} ({:.1} s):", (crate::util::now_ms() - began) as f64 / 1000.0), what);
    let r = (|| -> Res<bool> {
        let Some(a) = SERVER.account() else {
            say("signed out");
            return Ok(false);
        };
        let reg = SERVER.call("POST", &a, "/Sessions/Capabilities", REGISTER_MS)?;
        match &reg {
            Some(r) if r.0 < 300 => {}
            _ => return Err(Fail::new(format!("registering failed ({})", reg.map(|r| r.0.to_string()).unwrap_or_else(|| "signed out".into())))),
        }
        let Some(title) = SERVER.items(true)?.into_iter().find(|it| it["id"] == id) else {
            say("it has left the list");
            return Ok(false);
        };
        let end = crate::util::now_ms() + SESSION_WAIT_MS;
        let mut doubled = false;
        let session;
        loop {
            if !still_wanted() {
                return Ok(false);
            }
            let list = sessions(&a)?;
            let open: Vec<Value> = tv_sessions(&list).into_iter().filter(|s| crate::util::truthy(&s["SupportsRemoteControl"])).collect();
            if open.len() == 1 {
                session = open[0].clone();
                break;
            }
            if open.len() > 1 && !doubled {
                doubled = true;
                say("two sessions at this address: picking neither");
            }
            if crate::util::now_ms() >= end {
                say(&format!("no session for this TV; {}", describe_sessions(&list)));
                return Ok(false);
            }
            crate::util::sleep_ms(POLL_MS);
        }
        if !still_wanted() {
            return Ok(false);
        }
        let ticks = if from_start { json!(0) } else { title["positionTicks"].clone() };
        let sid = session["Id"].as_str().map(str::to_string).unwrap_or_else(|| session["Id"].to_string());
        crate::log!(format!("jellyfin: resume {id} ({:.1} s):", (crate::util::now_ms() - began) as f64 / 1000.0), "PlayNow from", ticks.clone(), "to", session["Client"].clone(), session["Id"].clone());
        let sent = SERVER.call(
            "POST",
            &a,
            &format!("/Sessions/{}/Playing?playCommand=PlayNow&itemIds={}&startPositionTicks={}", crate::util::encode_component(&sid), crate::util::encode_component(id), ticks),
            10000,
        )?;
        match &sent {
            Some(r) if r.0 < 300 => {}
            _ => return Err(Fail::new(format!("PlayNow failed ({})", sent.map(|r| r.0.to_string()).unwrap_or_else(|| "signed out".into())))),
        }
        let until = crate::util::now_ms() + START_WAIT_MS;
        while crate::util::now_ms() < until {
            crate::util::sleep_ms(POLL_MS);
            if !still_wanted() {
                return Ok(false);
            }
            if let Some(p) = tv_sessions(&sessions(&a)?).into_iter().find(|s| s["NowPlayingItem"]["Id"] == id) {
                crate::log!(format!("jellyfin: resume {id} ({:.1} s):", (crate::util::now_ms() - began) as f64 / 1000.0), "playing on", p["Client"].clone(), p["Id"].clone());
                return Ok(true);
            }
        }
        say("it didn't start");
        Ok(false)
    })();
    match r {
        Ok(b) => b,
        Err(e) => {
            say(&format!("failed: {}", e.message));
            false
        }
    }
}

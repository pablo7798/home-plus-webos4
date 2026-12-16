//! YouTube (`service/youtube.js`): new videos from the channels you subscribe to, in YouTube's Top Shelf, through the
//! Data API v3 and an OAuth client of your own (Google's device flow, youtube.readonly).

use crate::error::{Fail, Res};
use crate::lang::tr;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

const APP: &str = "youtube.leanback.v4";
const SCOPE: &str = "https://www.googleapis.com/auth/youtube.readonly";
const MAX_CHANNELS: usize = 200;
const PER_CHANNEL: usize = 3;
const MAX_ITEMS: usize = 15;
const PARALLEL: usize = 6;
const DAY_MS: u64 = 24 * 3600 * 1000;
const SUBS_MS: u64 = 6 * 3600 * 1000;
const FEED_MIN_MS: u64 = 30 * 60 * 1000;
const RETRY_MS: u64 = 10 * 60 * 1000;
const DAILY_UNITS: u64 = 7000;
const SHORT_S: u64 = 60;
const MAYBE_SHORT_S: u64 = 180;
const UNREADABLE: [&str; 2] = ["playlistItemsNotAccessible", "playlistOperationUnsupported"];
const FIRST_WAIT_MS: u64 = 5000;
const WARM_MS: u64 = 30 * 1000;

fn oauth_base() -> String {
    crate::util::env("HOMEPLUS_GOOGLE_OAUTH").unwrap_or_else(|| "https://oauth2.googleapis.com".into())
}
fn api_base() -> String {
    crate::util::env("HOMEPLUS_YOUTUBE_API").unwrap_or_else(|| "https://www.googleapis.com/youtube/v3".into())
}

fn form(fields: &[(&str, String)]) -> String {
    fields
        .iter()
        .map(|(k, v)| {
            let enc = |s: &str| {
                let mut o = String::new();
                for b in s.bytes() {
                    match b {
                        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => o.push(b as char),
                        b' ' => o.push('+'),
                        _ => o.push_str(&format!("%{b:02X}")),
                    }
                }
                o
            };
            format!("{}={}", enc(k), enc(v))
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn oauth(path: &str, fields: &[(&str, String)]) -> Res<(u16, Option<Value>)> {
    crate::net::request_raw("POST", &format!("{}{path}", oauth_base()), &[("Content-Type", "application/x-www-form-urlencoded")], Some(form(fields).into_bytes()), 15000)
}

fn is_client_id(id: &str) -> bool {
    id.strip_suffix(".apps.googleusercontent.com").map(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-')).unwrap_or(false)
}
fn is_channel(c: &str) -> bool {
    c.len() == 24 && c.starts_with("UC") && c[2..].chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}
fn is_video(v: &str) -> bool {
    v.len() == 11 && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// "PT1H2M3S" in seconds; live and upcoming videos have "P0D".
pub fn duration(iso: &str) -> u64 {
    let re = regex_lite::Regex::new(r"^P(?:(\d+)D)?(?:T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?)?$").unwrap();
    let Some(m) = re.captures(iso) else { return 0 };
    let g = |i: usize| m.get(i).and_then(|x| x.as_str().parse::<u64>().ok()).unwrap_or(0);
    ((g(1) * 24 + g(2)) * 60 + g(3)) * 60 + g(4)
}

fn picture(t: &Value) -> String {
    ["maxres", "standard", "high", "medium", "default"]
        .iter()
        .filter_map(|k| t[*k]["url"].as_str())
        .find(|u| u.starts_with("https://"))
        .unwrap_or("")
        .to_string()
}

/// At most this many bytes of UTF-8, cut between characters.
pub fn fit(text: &str, bytes: usize) -> String {
    let s = text.trim();
    if s.len() <= bytes {
        return s.to_string();
    }
    let mut used = "…".len();
    let mut out = String::new();
    for c in s.chars() {
        if used + c.len_utf8() > bytes {
            break;
        }
        used += c.len_utf8();
        out.push(c);
    }
    format!("{}…", out.trim())
}

fn blurb(description: &str) -> String {
    let link = regex_lite::Regex::new(r"(?i)https?://|www\.").unwrap();
    let chapter = regex_lite::Regex::new(r"^\(?\d{1,2}:\d{2}").unwrap();
    let hashtags = |l: &str| l.split_whitespace().all(|w| w.starts_with('#') && w.chars().nth(1).map(|c| !c.is_whitespace()).unwrap_or(false));
    let mut out = String::new();
    for l in description.split('\n').map(str::trim).filter(|l| !l.is_empty() && !link.is_match(l) && !hashtags(l) && !chapter.is_match(l)) {
        if !out.is_empty() && out.chars().count() + l.chars().count() > 300 {
            break;
        }
        out = if out.is_empty() { l.to_string() } else { format!("{out} {l}") };
    }
    fit(&out, 400)
}

fn play_time(seconds: u64) -> String {
    let m = ((seconds as f64 / 60.0).round() as u64).max(1);
    if m < 60 {
        crate::tr!("%d min", m)
    } else if m % 60 != 0 {
        crate::tr!("%d hr %d min", m / 60, m % 60)
    } else {
        crate::tr!("%d hr", m / 60)
    }
}

fn age(ms: i64) -> String {
    let ago = |n: i64, one: &str, many: &str| crate::tr!(if n == 1 { one } else { many }, n);
    let min = ms.max(0) / 60000;
    let h = min / 60;
    let d = h / 24;
    if min < 1 {
        tr("Just now")
    } else if min < 60 {
        ago(min, "%d minute ago", "%d minutes ago")
    } else if h < 24 {
        ago(h, "%d hour ago", "%d hours ago")
    } else if d < 7 {
        ago(d, "%d day ago", "%d days ago")
    } else if d < 31 {
        ago(d / 7, "%d week ago", "%d weeks ago")
    } else if d < 365 {
        ago(d / 30, "%d month ago", "%d months ago")
    } else {
        ago(d / 365, "%d year ago", "%d years ago")
    }
}

#[derive(Clone)]
struct Video {
    id: String,
    title: String,
    channel: String,
    description: String,
    seconds: u64,
    at: i64,
    picture: String,
}

struct Pending {
    code: String,
    url: String,
    device: Value,
    expires_at: u64,
    interval: u64,
    gen: u64,
}

struct St {
    pending: Option<Pending>,
    error: String,
    subs: (u64, Vec<String>),
    feed: (u64, Option<Vec<Video>>, u64),
    fetching: bool,
    failed_at: u64,
}

static S: Mutex<St> = Mutex::new(St { pending: None, error: String::new(), subs: (0, vec![]), feed: (0, None, 0), fetching: false, failed_at: 0 });
static SIGN_IN: AtomicU64 = AtomicU64::new(0);
static POLL: AtomicU64 = AtomicU64::new(0);
static RENEW: Mutex<()> = Mutex::new(());

fn creds() -> (crate::config::Config, String, String) {
    let c = crate::config::read();
    let id = c.get("youtubeClientId").and_then(Value::as_str).unwrap_or("").to_string();
    let s = c.get("youtubeClientSecret").and_then(Value::as_str).unwrap_or("").to_string();
    (c, id, s)
}

fn access(c: &crate::config::Config) -> Option<String> {
    c.get("youtubeAccess").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

pub fn status() -> Value {
    let (cfg, id, secret) = creds();
    let mut s = S.lock().unwrap();
    if s.pending.as_ref().map(|p| crate::util::now_ms() > p.expires_at).unwrap_or(false) {
        s.pending = None;
    }
    json!({
        "configured": !id.is_empty() && !secret.is_empty(),
        "connected": access(&cfg).is_some() || cfg.get("youtubeAccess").map(crate::util::truthy).unwrap_or(false),
        "pending": s.pending.as_ref().map(|p| json!({ "code": p.code, "url": p.url })).unwrap_or(Value::Null),
        "error": s.error,
    })
}

/// The sign-in and what came of it go (in cfg, to be written).
fn forget(cfg: &mut crate::config::Config) {
    SIGN_IN.fetch_add(1, Ordering::SeqCst);
    cfg.remove("youtubeAccess");
    cfg.remove("youtubeRefresh");
    cfg.remove("youtubeExpires");
    let mut s = S.lock().unwrap();
    s.subs = (0, vec![]);
    s.feed = (0, None, 0);
}

pub fn setup(client_id: &str, secret: &str) -> Res<()> {
    let (id, s) = (client_id.trim().to_string(), secret.trim().to_string());
    if !is_client_id(&id) {
        return Err(Fail::new("That isn’t a Google OAuth Client ID: one ends in .apps.googleusercontent.com"));
    }
    if s.is_empty() {
        return Err(Fail::new("YouTube needs the client’s secret too"));
    }
    let (was, now) = crate::config::update(|c| {
        let was = access(c).is_some();
        if c.get("youtubeClientId").and_then(Value::as_str) != Some(&id) {
            forget(c);
        }
        c.insert("youtubeClientId".into(), Value::from(id.clone()));
        c.insert("youtubeClientSecret".into(), Value::from(s.clone()));
        (was, access(c).is_some())
    })?;
    S.lock().unwrap().error.clear();
    if was && !now {
        crate::service::emit("featured");
    }
    Ok(())
}

fn save_tokens(t: &Value) {
    let exp = crate::util::now_ms() as f64 + t["expires_in"].as_f64().or_else(|| t["expires_in"].as_str().and_then(|s| s.parse().ok())).filter(|n| *n != 0.0).unwrap_or(3600.0) * 1000.0;
    let _ = crate::config::update(|c| {
        c.insert("youtubeAccess".into(), t["access_token"].clone());
        if crate::util::truthy(&t["refresh_token"]) {
            c.insert("youtubeRefresh".into(), t["refresh_token"].clone());
        }
        c.insert("youtubeExpires".into(), crate::media_server::num(exp));
    });
}

fn refusal(status: u16, j: &Value) -> String {
    let why = j["error"].as_str().filter(|s| !s.is_empty()).or(j["error_code"].as_str()).unwrap_or("").to_string();
    match why.as_str() {
        "invalid_client" => tr("Google doesn’t know that client. It must be a “TVs and Limited Input devices” client"),
        "rate_limit_exceeded" => tr("Google has had too many sign-ins from this client. Try again later"),
        "invalid_scope" | "unauthorized_client" => tr("That client can’t sign in on a TV. Make it a “TVs and Limited Input devices” client"),
        _ => crate::tr!("Google didn’t start the sign-in (%s)", if why.is_empty() { status.to_string() } else { why }),
    }
}

pub fn start_device() -> Res<Value> {
    let (_, id, secret) = creds();
    POLL.fetch_add(1, Ordering::SeqCst);
    {
        let mut s = S.lock().unwrap();
        s.pending = None;
        s.error.clear();
    }
    if id.is_empty() || secret.is_empty() {
        S.lock().unwrap().error = tr("YouTube isn’t set up: add its client on the keys page first");
        return Ok(status());
    }
    let r = match oauth("/device/code", &[("client_id", id.clone()), ("scope", SCOPE.into())]) {
        Ok(r) => r,
        Err(e) => {
            S.lock().unwrap().error = crate::tr!("Couldn’t reach Google: %s", e.message);
            crate::log!("youtube: Couldn’t reach Google:", e.message);
            return Ok(status());
        }
    };
    let d = r.1.clone().unwrap_or(json!({}));
    if r.0 != 200 || !crate::util::truthy(&d["device_code"]) || !crate::util::truthy(&d["user_code"]) {
        S.lock().unwrap().error = refusal(r.0, &d);
        crate::log!("youtube: no code:", json!(r.0), d["error"].as_str().or(d["error_code"].as_str()).unwrap_or(""));
        return Ok(status());
    }
    let url = d["verification_url"].as_str().unwrap_or("https://www.google.com/device");
    let url = regex_lite::Regex::new(r"^https?://(www\.)?").unwrap().replace(url, "").into_owned();
    let gen = POLL.fetch_add(1, Ordering::SeqCst) + 1;
    S.lock().unwrap().pending = Some(Pending {
        code: d["user_code"].as_str().map(str::to_string).unwrap_or_else(|| d["user_code"].to_string()),
        url,
        device: d["device_code"].clone(),
        expires_at: crate::util::now_ms() + (d["expires_in"].as_f64().filter(|n| *n != 0.0).unwrap_or(1800.0) * 1000.0) as u64,
        interval: d["interval"].as_f64().filter(|n| *n > 0.0).map(|n| n as u64).unwrap_or(5),
        gen,
    });
    crate::log::log(&["youtube: sign-in code issued"]);
    std::thread::spawn(move || poll(gen, id, secret));
    Ok(status())
}

fn poll(gen: u64, id: String, secret: String) {
    loop {
        let (interval, device) = {
            let s = S.lock().unwrap();
            match &s.pending {
                Some(p) if p.gen == gen => (p.interval, p.device.clone()),
                _ => return,
            }
        };
        crate::util::sleep_ms(interval * 1000);
        {
            let mut s = S.lock().unwrap();
            match &s.pending {
                Some(p) if p.gen == gen => {
                    if crate::util::now_ms() > p.expires_at {
                        s.pending = None;
                        return;
                    }
                }
                _ => return,
            }
        }
        let dev = device.as_str().map(str::to_string).unwrap_or_else(|| device.to_string());
        let r = oauth("/token", &[("client_id", id.clone()), ("client_secret", secret.clone()), ("device_code", dev), ("grant_type", "urn:ietf:params:oauth:grant-type:device_code".into())]);
        if let Err(e) = &r {
            crate::log!("youtube: poll error", e.message.clone());
        }
        let mut s = S.lock().unwrap();
        if s.pending.as_ref().map(|p| p.gen) != Some(gen) {
            return;
        }
        let (st, j) = match &r {
            Ok((st, j)) => (Some(*st), j.clone().unwrap_or(json!({}))),
            Err(_) => (None, json!({})),
        };
        if st == Some(200) && crate::util::truthy(&j["access_token"]) {
            s.pending = None;
            drop(s);
            save_tokens(&j);
            crate::log::log(&["youtube: connected"]);
            refresh();
            return;
        }
        let err = j["error"].as_str().unwrap_or("").to_string();
        if err == "slow_down" {
            if let Some(p) = s.pending.as_mut() {
                p.interval += 5;
            }
        } else if st.is_some() && err != "authorization_pending" {
            s.pending = None;
            s.error = match err.as_str() {
                "access_denied" => tr("You said no on your phone, so YouTube isn’t connected"),
                "invalid_client" => tr("Google didn’t take the client’s secret. Paste it again on the keys page"),
                "expired_token" | "invalid_grant" => String::new(),
                _ => crate::tr!("Google stopped the sign-in (%s)", if err.is_empty() { st.unwrap().to_string() } else { err.clone() }),
            };
            drop(s);
            crate::log!("youtube: sign-in ended:", json!(st), err);
            return;
        }
    }
}

fn ended_by_google(why: &str) {
    let _ = crate::config::update(|c| forget(c));
    S.lock().unwrap().error = tr("Google ended the YouTube sign-in. Sign in again in Settings → Accounts");
    crate::log!("youtube: signed out by Google:", why);
    crate::service::emit("featured");
}

fn not_signed_in() -> Fail {
    Fail::new("YouTube isn’t signed in").with_code("401")
}

fn renew() -> Res<String> {
    let (cfg, id, secret) = creds();
    let was = SIGN_IN.load(Ordering::SeqCst);
    let Some(refresh) = cfg.get("youtubeRefresh").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string) else {
        ended_by_google("no refresh token");
        return Err(not_signed_in());
    };
    let r = oauth("/token", &[("client_id", id), ("client_secret", secret), ("refresh_token", refresh), ("grant_type", "refresh_token".into())])?;
    if SIGN_IN.load(Ordering::SeqCst) != was {
        return Err(not_signed_in());
    }
    let j = r.1.unwrap_or(json!({}));
    if r.0 == 200 && crate::util::truthy(&j["access_token"]) {
        save_tokens(&j);
        return Ok(j["access_token"].as_str().unwrap_or("").to_string());
    }
    let e = j["error"].as_str().unwrap_or("");
    if ["invalid_grant", "invalid_client", "unauthorized_client"].contains(&e) {
        ended_by_google(e);
        return Err(not_signed_in());
    }
    Err(Fail::new(format!("Google didn’t renew the sign-in ({} {e})", r.0)))
}

fn token() -> Res<String> {
    let cfg = crate::config::read();
    let Some(a) = access(&cfg) else { return Err(not_signed_in()) };
    let exp = cfg.get("youtubeExpires").and_then(Value::as_f64).unwrap_or(0.0);
    if (crate::util::now_ms() as f64) < exp - 5.0 * 60.0 * 1000.0 {
        return Ok(a);
    }
    let _g = RENEW.lock().unwrap_or_else(|e| e.into_inner());
    // another caller may have renewed it while this one waited
    let cfg = crate::config::read();
    if let Some(a) = access(&cfg) {
        if (crate::util::now_ms() as f64) < cfg.get("youtubeExpires").and_then(Value::as_f64).unwrap_or(0.0) - 5.0 * 60.0 * 1000.0 {
            return Ok(a);
        }
    }
    renew()
}

struct ApiErr {
    status: u16,
    reason: String,
}

fn api(name: &str, params: &[(&str, String)], again: bool) -> Result<Value, (Fail, Option<ApiErr>)> {
    let used = token().map_err(|e| (e, None))?;
    let auth = format!("Bearer {used}");
    let r = crate::net::request_json("GET", &format!("{}/{name}?{}", api_base(), form(params)), &[("Authorization", &auth)], None, 15000).map_err(|e| (e, None))?;
    if r.0 == 200 {
        if let Some(j) = r.1 {
            return Ok(j);
        }
    }
    if r.0 == 401 && !again {
        let _ = crate::config::update(|c| {
            if access(c).as_deref() == Some(&used) {
                c.insert("youtubeExpires".into(), json!(0));
            }
        });
        return api(name, params, true);
    }
    let reason = r.1.as_ref().and_then(|j| j["error"]["errors"][0]["reason"].as_str()).unwrap_or("").to_string();
    Err((
        Fail::new(format!("YouTube {name}: {}{}", r.0, if reason.is_empty() { String::new() } else { format!(" {reason}") })),
        Some(ApiErr { status: r.0, reason }),
    ))
}

fn subscriptions() -> Res<(Vec<String>, u64)> {
    {
        let s = S.lock().unwrap();
        if s.subs.0 > 0 && crate::util::now_ms() - s.subs.0 < SUBS_MS {
            return Ok((s.subs.1.clone(), 0));
        }
    }
    let was = SIGN_IN.load(Ordering::SeqCst);
    let mut ids: Vec<String> = vec![];
    let mut page = String::new();
    let mut cost = 0;
    loop {
        let mut p = vec![("part", "snippet".to_string()), ("mine", "true".into()), ("maxResults", "50".into()), ("order", "relevance".into())];
        if !page.is_empty() {
            p.push(("pageToken", page.clone()));
        }
        let j = api("subscriptions", &p, false).map_err(|e| e.0)?;
        cost += 1;
        for s in j["items"].as_array().cloned().unwrap_or_default() {
            if let Some(c) = s["snippet"]["resourceId"]["channelId"].as_str() {
                if is_channel(c) && !ids.iter().any(|x| x == c) {
                    ids.push(c.to_string());
                }
            }
        }
        page = j["nextPageToken"].as_str().unwrap_or("").to_string();
        if page.is_empty() || ids.len() >= MAX_CHANNELS {
            break;
        }
    }
    if SIGN_IN.load(Ordering::SeqCst) != was {
        return Err(not_signed_in());
    }
    ids.truncate(MAX_CHANNELS);
    S.lock().unwrap().subs = (crate::util::now_ms(), ids.clone());
    Ok((ids, cost))
}

fn channel_videos(channel: &str) -> Res<(bool, u64, Vec<Value>)> {
    let mut cost = 0;
    for (list, long) in [(format!("UULF{}", &channel[2..]), true), (format!("UU{}", &channel[2..]), false)] {
        cost += 1;
        match api("playlistItems", &[("part", "contentDetails".into()), ("playlistId", list), ("maxResults", PER_CHANNEL.to_string())], false) {
            Ok(j) => {
                let items = j["items"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|i| i["contentDetails"].clone())
                    .filter(|c| c["videoId"].as_str().map(is_video).unwrap_or(false) && c["videoPublishedAt"].as_str().and_then(crate::util::parse_iso).map(|t| t > 0).unwrap_or(false))
                    .collect();
                return Ok((long, cost, items));
            }
            Err((e, info)) => {
                let skip = info.map(|i| i.status == 404 || UNREADABLE.contains(&i.reason.as_str())).unwrap_or(false);
                if !skip {
                    return Err(e);
                }
            }
        }
    }
    Ok((true, cost, vec![]))
}

fn fetch_feed() -> Res<(Vec<Video>, usize, u64)> {
    let (ids, mut cost) = subscriptions()?;
    // PARALLEL at a time; the first failure stops the rest from starting
    let results: Mutex<Vec<Option<Res<(bool, u64, Vec<Value>)>>>> = Mutex::new((0..ids.len()).map(|_| None).collect());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failed = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|sc| {
        for _ in 0..PARALLEL.min(ids.len()) {
            sc.spawn(|| loop {
                if failed.load(Ordering::SeqCst) {
                    return;
                }
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= ids.len() {
                    return;
                }
                let r = channel_videos(&ids[i]);
                if r.is_err() {
                    failed.store(true, Ordering::SeqCst);
                }
                results.lock().unwrap()[i] = Some(r);
            });
        }
    });
    let mut newest: Vec<(String, i64, bool)> = vec![];
    for r in results.into_inner().unwrap().into_iter().flatten() {
        let (long, c, items) = r?;
        cost += c;
        for it in items {
            let id = it["videoId"].as_str().unwrap().to_string();
            if !newest.iter().any(|n| n.0 == id) {
                newest.push((id, crate::util::parse_iso(it["videoPublishedAt"].as_str().unwrap()).unwrap_or(0), long));
            }
        }
    }
    newest.sort_by(|a, b| b.1.cmp(&a.1));
    newest.truncate(50);
    let mut videos = vec![];
    if !newest.is_empty() {
        let j = api("videos", &[("part", "snippet,contentDetails".into()), ("id", newest.iter().map(|c| c.0.clone()).collect::<Vec<_>>().join(",")), ("maxResults", "50".into())], false).map_err(|e| e.0)?;
        cost += 1;
        let found = j["items"].as_array().cloned().unwrap_or_default();
        for (id, at, long) in &newest {
            let Some(v) = found.iter().find(|v| v["id"].as_str() == Some(id)) else { continue };
            let (sn, cd) = (&v["snippet"], &v["contentDetails"]);
            if !crate::util::truthy(sn) || !crate::util::truthy(cd) || sn["liveBroadcastContent"] != "none" {
                continue;
            }
            let seconds = duration(cd["duration"].as_str().unwrap_or(""));
            if seconds <= if *long { SHORT_S } else { MAYBE_SHORT_S } {
                continue;
            }
            let s = |k: &str| sn[k].as_str().map(str::to_string).unwrap_or_else(|| if sn[k].is_null() { String::new() } else { sn[k].to_string() });
            videos.push(Video { id: id.clone(), title: s("title"), channel: s("channelTitle"), description: s("description"), seconds, at: *at, picture: picture(&sn["thumbnails"]) });
            if videos.len() >= MAX_ITEMS {
                break;
            }
        }
    }
    Ok((videos, ids.len(), cost))
}

fn good_for() -> u64 {
    let cost = S.lock().unwrap().feed.2;
    FEED_MIN_MS.max((cost * DAY_MS).div_ceil(DAILY_UNITS))
}

/// The list again (once at a time); a new one is announced.
fn refresh() {
    {
        let mut s = S.lock().unwrap();
        if s.fetching {
            return;
        }
        s.fetching = true;
    }
    let was = SIGN_IN.load(Ordering::SeqCst);
    std::thread::spawn(move || {
        let r = fetch_feed().and_then(|f| if SIGN_IN.load(Ordering::SeqCst) != was { Err(not_signed_in()) } else { Ok(f) });
        match r {
            Ok((videos, channels, cost)) => {
                let changed = {
                    let mut s = S.lock().unwrap();
                    let before: Vec<String> = s.feed.1.as_ref().map(|v| v.iter().map(|x| x.id.clone()).collect()).unwrap_or_default();
                    let now: Vec<String> = videos.iter().map(|x| x.id.clone()).collect();
                    s.feed = (crate::util::now_ms(), Some(videos.clone()), cost);
                    s.failed_at = 0;
                    s.fetching = false;
                    before != now
                };
                crate::log::log(&[&format!("youtube: {} videos from {channels} channels ({cost} units)", videos.len())]);
                if changed {
                    crate::service::emit("featured");
                }
            }
            Err(e) => {
                let mut s = S.lock().unwrap();
                s.failed_at = crate::util::now_ms();
                s.fetching = false;
                drop(s);
                crate::log!("youtube: list not updated:", e.message);
            }
        }
    });
}

/// YouTube's Top Shelf: the newest videos from the owner's subscriptions, or None.
pub fn featured(app_id: &str) -> Option<Value> {
    if app_id != APP || access(&crate::config::read()).is_none() {
        return None;
    }
    let (resting, has, at) = {
        let s = S.lock().unwrap();
        (s.failed_at > 0 && crate::util::now_ms() - s.failed_at < RETRY_MS, s.feed.1.is_some(), s.feed.0)
    };
    if !resting && has && crate::util::now_ms() - at > good_for() {
        refresh();
    }
    if !resting && !has {
        refresh();
        let end = crate::util::now_ms() + FIRST_WAIT_MS;
        while crate::util::now_ms() < end {
            let s = S.lock().unwrap();
            if s.feed.1.is_some() || !s.fetching {
                break;
            }
            drop(s);
            crate::util::sleep_ms(50);
        }
    }
    let videos = S.lock().unwrap().feed.1.clone()?;
    if videos.is_empty() || access(&crate::config::read()).is_none() {
        return None;
    }
    let now = crate::util::now_ms() as i64;
    Some(json!({ "kind": "subscriptions", "provider": "", "items": videos.iter().map(|v| json!({
        "id": format!("yt:{}", v.id), "name": fit(&v.title, 190), "type": "", "genre": fit(&v.channel, 60), "year": 0, "rating": 0,
        "overview": blurb(&v.description), "note": format!("{}  ·  {}", play_time(v.seconds), age(now - v.at)), "background": v.picture, "logo": ""
    })).collect::<Vec<_>>() }))
}

/// The content id that opens a video of the list in YouTube.
pub fn content_id(app_id: &str, id: &str) -> Option<String> {
    let v = id.strip_prefix("yt:")?;
    (app_id == APP && is_video(v)).then(|| format!("v={v}"))
}

pub fn disconnect() -> Value {
    let grant = crate::config::update(|c| {
        let g = c.get("youtubeRefresh").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string).or_else(|| access(c));
        forget(c);
        g
    })
    .unwrap_or(None);
    POLL.fetch_add(1, Ordering::SeqCst);
    {
        let mut s = S.lock().unwrap();
        s.pending = None;
        s.error.clear();
    }
    if let Some(g) = grant {
        crate::service::emit("featured");
        std::thread::spawn(move || match oauth("/revoke", &[("token", g)]) {
            Ok(r) => crate::log!("youtube: signed out", if r.0 == 200 { "(access revoked)".to_string() } else { format!("(revoke: {})", r.0) }),
            Err(e) => crate::log!("youtube: signed out (revoke failed:", format!("{})", e.message)),
        });
    }
    status()
}

/// The list ready before its Top Shelf is first asked for.
pub fn start() {
    if access(&crate::config::read()).is_some() {
        std::thread::spawn(|| {
            crate::util::sleep_ms(WARM_MS);
            refresh();
        });
    }
}

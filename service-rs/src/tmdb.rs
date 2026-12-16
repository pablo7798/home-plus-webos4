//! TMDB (`service/tmdb.js`): what's popular on a streaming service, for the Top Shelf of streaming apps, and what's
//! trending overall; and a paused title's details. Needs a free TMDB key; lists kept for 12 hours.

use crate::error::{Fail, Res};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Mutex;

const LIST_MS: u64 = 12 * 3600 * 1000;
const PROVIDERS_MS: u64 = 24 * 3600 * 1000;
const GENRE_RETRY_MS: u64 = 5 * 60 * 1000;
const MIN_ITEMS: usize = 3;

fn api() -> String {
    crate::util::env("HOMEPLUS_TMDB").unwrap_or_else(|| "https://api.themoviedb.org/3".into())
}
fn img() -> String {
    crate::util::env("HOMEPLUS_TMDB_IMAGES").unwrap_or_else(|| "https://image.tmdb.org/t/p".into())
}

/// "Disney+" is "Disney Plus", "RaiPlay" is "Rai Play": compared without spaces.
pub fn norm(s: &str) -> String {
    s.to_lowercase().replace('+', "plus").chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).collect()
}

#[derive(Clone)]
struct Provider {
    id: Value,
    name: String,
    key: String,
    priority: f64,
}

#[derive(Default)]
struct St {
    providers: (u64, String, Vec<Provider>),
    lists: HashMap<String, (u64, Vec<Value>)>,
    details: HashMap<String, (u64, Value)>,
    title_details: HashMap<String, (u64, Value)>,
    genres: HashMap<String, (u64, HashMap<i64, String>, HashMap<i64, String>)>,
}

static S: Mutex<Option<St>> = Mutex::new(None);
/// one list (or providers) fetched at a time
static BUILD: Mutex<()> = Mutex::new(());

fn with<T>(f: impl FnOnce(&mut St) -> T) -> T {
    let mut g = S.lock().unwrap();
    f(g.get_or_insert_with(St::default))
}

fn key() -> String {
    crate::config::read().get("tmdbKey").and_then(Value::as_str).unwrap_or("").to_string()
}

/// `URLSearchParams(...).toString()`.
fn query(params: &[(&str, String)]) -> String {
    params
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

fn get(path: &str, params: &[(&str, String)], k: &str, timeout: u64) -> Res<(u16, Option<Value>)> {
    let bearer = k.split('.').count() == 3;
    let mut p: Vec<(&str, String)> = params.to_vec();
    if !bearer {
        p.push(("api_key", k.to_string()));
    }
    let q = query(&p);
    let url = format!("{}{path}{}", api(), if q.is_empty() { String::new() } else { format!("?{q}") });
    let auth = format!("Bearer {k}");
    let h: Vec<(&str, &str)> = if bearer { vec![("Authorization", auth.as_str())] } else { vec![] };
    crate::net::request_json("GET", &url, &h, None, timeout)
}

fn region() -> String {
    let cfg = crate::config::read();
    let r = cfg.get("tmdbRegion").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string).or_else(crate::service::tv_region).unwrap_or_else(|| "US".into());
    r.to_uppercase()
}

fn load_providers() -> Res<()> {
    let reg = region();
    let fresh = with(|s| !s.providers.2.is_empty() && s.providers.1 == reg && crate::util::now_ms() - s.providers.0 < PROVIDERS_MS);
    if fresh {
        return Ok(());
    }
    let _g = BUILD.lock().unwrap_or_else(|e| e.into_inner());
    let mut seen: Vec<Provider> = vec![];
    for kind in ["tv", "movie"] {
        let r = get(&format!("/watch/providers/{kind}"), &[("watch_region", reg.clone())], &key(), 10000)?;
        let Some(j) = r.1.filter(|_| r.0 == 200) else { return Err(Fail::new(format!("TMDB didn't list the streaming services ({})", r.0))) };
        for p in j["results"].as_array().cloned().unwrap_or_default() {
            if seen.iter().any(|s| s.id == p["provider_id"]) {
                continue;
            }
            let prio = p["display_priorities"][&reg].as_f64().unwrap_or(999.0);
            let name = p["provider_name"].as_str().unwrap_or("").to_string();
            seen.push(Provider { id: p["provider_id"].clone(), key: norm(&name), name, priority: prio });
        }
    }
    let n = seen.len();
    with(|s| s.providers = (crate::util::now_ms(), reg.clone(), seen));
    crate::log!("tmdb:", json!(n), "streaming services in", reg);
    Ok(())
}

fn candidates(title: &str) -> Vec<Provider> {
    let t = norm(title);
    if t.len() < 3 {
        return vec![];
    }
    with(|s| {
        let list = &s.providers.2;
        let mut exact: Vec<Provider> = list.iter().filter(|p| p.key == t || p.key == format!("{t}plus")).cloned().collect();
        let mut within: Vec<Provider> = list.iter().filter(|p| !(p.key == t || p.key == format!("{t}plus")) && t.len() >= 4 && p.key.ends_with(&t)).cloned().collect();
        exact.sort_by(|a, b| a.priority.partial_cmp(&b.priority).unwrap());
        within.sort_by(|a, b| a.priority.partial_cmp(&b.priority).unwrap());
        exact.extend(within);
        exact.truncate(3);
        exact
    })
}

fn logo_for(kind: &str, id: &Value, asks: &str, timeout: u64) -> String {
    let own = asks.split('-').next().unwrap_or("en").to_string();
    let country = asks.split('-').nth(1).unwrap_or("").to_string();
    let rank = |l: &Value| -> i32 {
        if l["iso_639_1"].as_str() == Some(&own) {
            if l["iso_3166_1"].as_str() == Some(&country) { 3 } else { 2 }
        } else if l["iso_639_1"] == "en" {
            1
        } else {
            0
        }
    };
    let langs = if own == "en" { "en,null".to_string() } else { format!("{own},en,null") };
    let Ok(r) = get(&format!("/{kind}/{}", js(id) + "/images"), &[("include_image_language", langs)], &key(), timeout) else { return String::new() };
    let mut logos = r.1.and_then(|j| j["logos"].as_array().cloned()).unwrap_or_default();
    logos.sort_by(|a, b| rank(b).cmp(&rank(a)).then_with(|| b["vote_average"].as_f64().unwrap_or(0.0).partial_cmp(&a["vote_average"].as_f64().unwrap_or(0.0)).unwrap()));
    logos.first().map(|l| format!("{}/w500{}", img(), js(&l["file_path"]))).unwrap_or_default()
}

fn js(v: &Value) -> String {
    v.as_str().map(str::to_string).unwrap_or_else(|| if v.is_null() { "undefined".into() } else { v.to_string() })
}

fn genres(asks: &str) -> (HashMap<i64, String>, HashMap<i64, String>) {
    if let Some(g) = with(|s| s.genres.get(asks).filter(|g| crate::util::now_ms() < g.0).map(|g| (g.1.clone(), g.2.clone()))) {
        return g;
    }
    let mut maps = vec![];
    let mut failed: Option<String> = None;
    for kind in ["tv", "movie"] {
        match get(&format!("/genre/{kind}/list"), &[("language", asks.to_string())], &key(), 2500) {
            Ok((200, Some(j))) => maps.push(
                j["genres"].as_array().cloned().unwrap_or_default().iter().filter_map(|g| Some((g["id"].as_i64()?, g["name"].as_str()?.to_string()))).collect::<HashMap<_, _>>(),
            ),
            Ok((st, _)) => failed = Some(format!("TMDB genres failed ({st})")),
            Err(e) => failed = Some(e.message),
        }
        if failed.is_some() {
            break;
        }
    }
    let found = match failed {
        None => (crate::util::now_ms() + PROVIDERS_MS, maps.remove(0), maps.remove(0)),
        Some(m) => {
            crate::log!("tmdb:", m);
            let kept = with(|s| s.genres.get(asks).map(|g| (g.1.clone(), g.2.clone())));
            let (a, b) = kept.unwrap_or_default();
            (crate::util::now_ms() + GENRE_RETRY_MS, a, b)
        }
    };
    let out = (found.1.clone(), found.2.clone());
    with(|s| s.genres.insert(asks.to_string(), found));
    out
}

fn first_genre(m: &Value, names: &HashMap<i64, String>) -> String {
    m["genre_ids"].as_array().and_then(|a| a.iter().filter_map(|g| g.as_i64().and_then(|g| names.get(&g).cloned())).find(|n| !n.is_empty())).unwrap_or_default()
}

fn year_of(m: &Value) -> i64 {
    let d = m["first_air_date"].as_str().filter(|s| !s.is_empty()).or(m["release_date"].as_str()).unwrap_or("");
    d.chars().take(4).collect::<String>().parse().unwrap_or(0)
}

fn rating(m: &Value) -> Value {
    let v = m["vote_average"].as_f64().or_else(|| m["vote_average"].as_str().and_then(|s| s.parse().ok())).unwrap_or(0.0);
    if v > 0.0 && v <= 10.0 { crate::media_server::num((v * 10.0).round() / 10.0) } else { json!(0) }
}

fn overview(m: &Value) -> String {
    m["overview"].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn since(years: f64) -> String {
    let ms = crate::util::now_ms() as f64 - years * 365.0 * 864e5;
    crate::util::iso_time(std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms as u64))[..10].to_string()
}

fn build(p: Option<&Provider>, asks: &str) -> Res<Vec<Value>> {
    let mut found: Vec<(String, Value)> = vec![];
    if let Some(p) = p {
        let reg = with(|s| s.providers.1.clone());
        const NOT_SHOWS: &str = "10763,10764,10766,10767";
        let tries: [Vec<(&str, Vec<(&str, String)>)>; 2] = [
            vec![("tv", vec![("first_air_date.gte", since(4.0)), ("without_genres", NOT_SHOWS.into())]), ("movie", vec![("primary_release_date.gte", since(2.0))])],
            vec![("tv", vec![("without_genres", NOT_SHOWS.into())]), ("movie", vec![])],
        ];
        for t in tries.iter() {
            found.clear();
            for (kind, extra) in t {
                let mut params: Vec<(&str, String)> = vec![
                    ("watch_region", reg.clone()), ("with_watch_providers", js(&p.id)), ("with_watch_monetization_types", "flatrate".into()),
                    ("sort_by", "popularity.desc".into()), ("include_adult", "false".into()), ("language", asks.into()), ("page", "1".into()), ("vote_count.gte", "20".into()),
                ];
                params.extend(extra.iter().cloned());
                let r = get(&format!("/discover/{kind}"), &params, &key(), 10000)?;
                let Some(j) = r.1.filter(|_| r.0 == 200) else { return Err(Fail::new(format!("TMDB discover failed ({})", r.0))) };
                for m in j["results"].as_array().cloned().unwrap_or_default() {
                    if crate::util::truthy(&m["backdrop_path"]) {
                        found.push((kind.to_string(), m));
                    }
                }
            }
            if found.len() >= 6 {
                break;
            }
        }
        found.sort_by(|a, b| b.1["popularity"].as_f64().unwrap_or(0.0).partial_cmp(&a.1["popularity"].as_f64().unwrap_or(0.0)).unwrap());
    } else {
        let r = get("/trending/all/day", &[("language", asks.into())], &key(), 10000)?;
        let Some(j) = r.1.filter(|_| r.0 == 200) else { return Err(Fail::new(format!("TMDB trending failed ({})", r.0))) };
        for m in j["results"].as_array().cloned().unwrap_or_default() {
            let mt = m["media_type"].as_str().unwrap_or("").to_string();
            if crate::util::truthy(&m["backdrop_path"]) && (mt == "tv" || mt == "movie") {
                found.push((mt, m));
            }
        }
    }
    found.truncate(10);
    let (tv, movie) = genres(asks);
    Ok(found
        .iter()
        .map(|(kind, m)| {
            let names = if kind == "tv" { &tv } else { &movie };
            json!({
                "id": format!("{kind}:{}", js(&m["id"])), "type": if kind == "tv" { "series" } else { "movie" },
                "name": m["name"].as_str().filter(|s| !s.is_empty()).or(m["title"].as_str()).unwrap_or(""),
                "genre": first_genre(m, names), "year": year_of(m), "rating": rating(m), "overview": overview(m),
                "background": format!("{}/w1280{}", img(), js(&m["backdrop_path"])), "logo": logo_for(kind, &m["id"], asks, 10000)
            })
        })
        .collect())
}

fn list(p: Option<&Provider>) -> Vec<Value> {
    let asks = crate::lang::tmdb();
    let id = format!("{asks}:{}", p.map(|p| js(&p.id)).unwrap_or_else(|| "trending".into()));
    let c = with(|s| s.lists.get(&id).cloned());
    if let Some(c) = &c {
        if crate::util::now_ms() - c.0 < LIST_MS {
            return c.1.clone();
        }
    }
    let _g = BUILD.lock().unwrap_or_else(|e| e.into_inner());
    match build(p, &asks) {
        Ok(items) => {
            with(|s| s.lists.insert(id, (crate::util::now_ms(), items.clone())));
            items
        }
        Err(e) => {
            crate::log!("tmdb:", p.map(|p| p.name.clone()).unwrap_or_else(|| "trending".into()), e.message);
            c.map(|c| c.1).unwrap_or_default()
        }
    }
}

/// For an app's Top Shelf: what's popular on the streaming service it is, or, for an app with no picture of its own,
/// what's trending; else no items.
pub fn featured(title: Option<&str>, has_art: bool) -> Value {
    let none = json!({ "kind": "", "provider": "", "items": [] });
    let Some(title) = title else { return none };
    if key().is_empty() {
        return none;
    }
    if let Err(e) = load_providers() {
        crate::log!("tmdb:", e.message);
    }
    for p in candidates(title) {
        let items = list(Some(&p));
        if items.len() >= MIN_ITEMS {
            return json!({ "kind": "popular", "provider": p.name, "items": items });
        }
    }
    if has_art {
        return none;
    }
    let items = list(None);
    if items.len() >= MIN_ITEMS { json!({ "kind": "trending", "provider": "", "items": items }) } else { none }
}

/// Stremio and Trakt know the IMDb id of a paused title, but not its synopsis.
pub fn details_by_imdb(id: &str, kind_of: &str) -> Option<Value> {
    let ok_id = id.len() > 2 && id.starts_with("tt") && id[2..].chars().all(|c| c.is_ascii_digit());
    if key().is_empty() || !ok_id || (kind_of != "movie" && kind_of != "series") {
        return None;
    }
    let asks = crate::lang::tmdb();
    let cache_id = format!("{asks}:{kind_of}:{id}");
    let c = with(|s| s.details.get(&cache_id).cloned());
    if let Some(c) = &c {
        if crate::util::now_ms() - c.0 < LIST_MS {
            return Some(c.1.clone()).filter(|v| !v.is_null());
        }
    }
    let kind = if kind_of == "series" { "tv" } else { "movie" };
    let r = (|| -> Res<Value> {
        let r = get(&format!("/find/{id}"), &[("external_source", "imdb_id".into()), ("language", asks.clone())], &key(), 2500)?;
        let (tv, movie) = genres(&asks);
        let Some(j) = r.1.filter(|_| r.0 == 200) else { return Err(Fail::new(format!("TMDB find failed ({})", r.0))) };
        let m = &j[format!("{kind}_results")][0];
        if m.is_null() {
            return Ok(Value::Null);
        }
        Ok(json!({ "genre": first_genre(m, if kind == "tv" { &tv } else { &movie }), "year": year_of(m), "rating": rating(m), "overview": overview(m) }))
    })();
    match r {
        Ok(v) => {
            with(|s| s.details.insert(cache_id, (crate::util::now_ms(), v.clone())));
            Some(v).filter(|v| !v.is_null())
        }
        Err(e) => {
            crate::log!("tmdb: IMDb details", e.message);
            let old = c.map(|c| c.1).unwrap_or(Value::Null);
            with(|s| s.details.insert(cache_id, (crate::util::now_ms() - LIST_MS + GENRE_RETRY_MS, old.clone())));
            Some(old).filter(|v| !v.is_null())
        }
    }
}

/// An app's recommendation card's details, by its title (recommendations.rs). The provider check of upstream is
/// simplified: only an exact name with a clear winner is described.
pub fn details_by_title(input: &str, _provider: &str, hint_year: Option<i64>) -> Option<Value> {
    let title = input.trim().to_string();
    let tk = norm(&title);
    if key().is_empty() || tk.len() < 2 {
        return None;
    }
    let asks = crate::lang::tmdb();
    let cache_id = format!("{asks}:{tk}:{}", hint_year.unwrap_or(0));
    if let Some(c) = with(|s| s.title_details.get(&cache_id).cloned()) {
        if crate::util::now_ms() - c.0 < LIST_MS {
            return Some(c.1).filter(|v| !v.is_null());
        }
    }
    let r = get("/search/multi", &[("query", title.clone()), ("include_adult", "false".into()), ("language", asks.clone()), ("page", "1".into())], &key(), 2500).ok()?;
    let j = r.1.filter(|_| r.0 == 200)?;
    let mut matches: Vec<Value> = j["results"].as_array().cloned().unwrap_or_default().into_iter()
        .filter(|m| (m["media_type"] == "tv" || m["media_type"] == "movie") && [&m["name"], &m["title"], &m["original_name"], &m["original_title"]].iter().any(|n| n.as_str().map(norm).as_deref() == Some(tk.as_str())))
        .collect();
    matches.sort_by(|a, b| b["popularity"].as_f64().unwrap_or(0.0).partial_cmp(&a["popularity"].as_f64().unwrap_or(0.0)).unwrap());
    if let Some(y) = hint_year {
        let same: Vec<Value> = matches.iter().filter(|m| year_of(m) == y).cloned().collect();
        if !same.is_empty() && matches.len() > 1 {
            matches = same;
        }
    }
    let pop = |m: &Value| m["popularity"].as_f64().unwrap_or(0.0);
    let m = match matches.len() {
        0 => None,
        1 => Some(matches[0].clone()),
        _ if pop(&matches[0]) >= 20.0 && pop(&matches[0]) >= 10.0 * pop(&matches[1]) => Some(matches[0].clone()),
        _ => None,
    };
    let v = match m {
        None => Value::Null,
        Some(m) => {
            let kind = m["media_type"].as_str().unwrap_or("movie").to_string();
            let (tv, movie) = genres(&asks);
            json!({
                "type": if kind == "tv" { "series" } else { "movie" }, "genre": first_genre(&m, if kind == "tv" { &tv } else { &movie }),
                "year": year_of(&m), "rating": rating(&m), "overview": overview(&m),
                "background": if crate::util::truthy(&m["backdrop_path"]) { format!("{}/w1280{}", img(), js(&m["backdrop_path"])) } else { String::new() },
                "logo": logo_for(&kind, &m["id"], &asks, 1200)
            })
        }
    };
    with(|s| s.title_details.insert(cache_id, (crate::util::now_ms(), v.clone())));
    Some(v).filter(|v| !v.is_null())
}

pub fn status() -> Value {
    let cfg = crate::config::read();
    let reg = cfg.get("tmdbRegion").filter(|v| crate::util::truthy(v)).cloned().unwrap_or_else(|| Value::from(with(|s| s.providers.1.clone())));
    json!({ "configured": !key().is_empty(), "region": reg })
}

/// Home+ is in another language now: nothing asked in the old one is kept.
pub fn forget() {
    with(|s| {
        s.lists.clear();
        s.details.clear();
        s.title_details.clear();
        s.genres.clear();
    });
}

fn reset() {
    with(|s| {
        s.lists.clear();
        s.details.clear();
        s.title_details.clear();
        s.providers = (0, String::new(), vec![]);
    });
}

pub fn set_region(r: &str) -> Res<Value> {
    let r = r.trim().to_uppercase();
    if !r.is_empty() && !(r.len() == 2 && r.chars().all(|c| c.is_ascii_uppercase())) {
        return Err(Fail::new("the region is a two-letter country code, such as AL or US"));
    }
    crate::config::update(|c| {
        if r.is_empty() {
            c.remove("tmdbRegion");
        } else {
            c.insert("tmdbRegion".into(), Value::from(r.clone()));
        }
    })?;
    reset();
    Ok(status())
}

/// Checks the key with TMDB before keeping it; an empty key removes it.
pub fn set_key(k: &str) -> Res<()> {
    let k = k.trim().to_string();
    if !k.is_empty() {
        let r = get("/configuration", &[], &k, 10000)?;
        if r.0 == 401 {
            return Err(Fail::new("TMDB didn't accept that key"));
        }
        if r.0 != 200 {
            return Err(crate::problem!("TMDB didn't answer (%d)", r.0));
        }
    }
    crate::config::update(|c| {
        if k.is_empty() {
            c.remove("tmdbKey");
        } else {
            c.insert("tmdbKey".into(), Value::from(k.clone()));
        }
    })?;
    reset();
    Ok(())
}

#[allow(dead_code)]
fn _unused(_: Map<String, Value>) {}

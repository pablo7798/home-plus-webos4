//! Titles published by installed streaming apps for LG Home (`service/recommendations.js`). webOS 4 has no
//! `getAllContents`, so its rows are always unavailable there; the larger-backdrop rewrites per CDN and the artwork
//! fallback of upstream aren't ported (the card's own picture is used). `open` (an app's own content id) is whole.

use crate::error::Res;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

const APPMGR: &str = "luna://com.webos.applicationManager";
const CONTENTS: &str = "luna://com.webos.service.applicationmanager/getAllContents";
const MAX_ITEMS: usize = 10;
const ROWS_MS: u64 = 60 * 1000;
const METHOD_WAIT_MS: u64 = 2500;

static ROWS: Mutex<(u64, Vec<Value>)> = Mutex::new((0, vec![]));
static SUPPORTED: Mutex<Option<HashMap<String, (u64, bool)>>> = Mutex::new(None);
static BUILD: Mutex<()> = Mutex::new(());

fn rows(fresh: bool) -> Vec<Value> {
    let _g = BUILD.lock().unwrap();
    {
        let r = ROWS.lock().unwrap();
        if !fresh && r.0 > 0 && crate::util::now_ms() - r.0 < ROWS_MS {
            return r.1.clone();
        }
    }
    let r = crate::luna::call_within(CONTENTS, json!({}), Duration::from_millis(METHOD_WAIT_MS));
    let timed_out = r["errorText"].as_str().map(|t| t.starts_with("no answer from")).unwrap_or(false);
    let available = !timed_out && r["returnValue"] != json!(false) && r["allContents"].is_array();
    let all = if available { r["allContents"].as_array().cloned().unwrap() } else { vec![] };
    if !available {
        crate::log::log(&["recommendations: app recommendations unavailable"]);
    }
    *ROWS.lock().unwrap() = (crate::util::now_ms(), all.clone());
    all
}

pub fn can_open(app_id: &str) -> bool {
    {
        let s = SUPPORTED.lock().unwrap();
        if let Some((at, v)) = s.as_ref().and_then(|m| m.get(app_id)) {
            if crate::util::now_ms() - at < if *v { 3600 * 1000 } else { ROWS_MS } {
                return *v;
            }
        }
    }
    let r = crate::luna::call_within(&format!("{APPMGR}/getAppInfo"), json!({ "id": app_id }), Duration::from_millis(METHOD_WAIT_MS));
    let value = r["appInfo"]["deeplinkingParams"]
        .as_str()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .map(|p| p["contentTarget"] == "$CONTENTID")
        .unwrap_or(false);
    SUPPORTED.lock().unwrap().get_or_insert_with(HashMap::new).insert(app_id.to_string(), (crate::util::now_ms(), value));
    value
}

fn cards(all: &[Value], app_id: &str) -> Vec<Value> {
    let lp = format!("{app_id}_default");
    let Some(row) = all.iter().find(|r| r["launchPointId"] == lp.as_str()) else { return vec![] };
    row["contents"]
        .as_array()
        .map(|c| {
            c.iter()
                .filter(|c| {
                    c["type"] == "content"
                        && c["titleText"].as_str().map(|t| !t.trim().is_empty()).unwrap_or(false)
                        && c["onClick"]["targetAppId"] == app_id
                        && c["onClick"]["contentId"].as_str().map(|s| !s.is_empty()).unwrap_or(false)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn item_id(app_id: &str, title: &str) -> String {
    format!("rec:{}", crate::util::sha1_hex(format!("{app_id}\n{title}").as_bytes()))
}

fn image_url(img: &Value) -> String {
    match img {
        Value::String(s) => s.trim().to_string(),
        Value::Object(_) => img["url"].as_str().map(|s| s.trim().to_string()).unwrap_or_default(),
        _ => String::new(),
    }
}

fn dims(img: &Value) -> (f64, f64) {
    let w = img["width"].as_f64().unwrap_or(0.0);
    let h = img["height"].as_f64().unwrap_or(0.0);
    if w > 0.0 && h > 0.0 { (w, h) } else { (0.0, 0.0) }
}

/// LG Home cards: a small thumbnail in image, a larger one in image_4k; the largest known size.
fn card_image(c: &Value) -> String {
    let choices: Vec<(String, f64)> = [&c["image_4k"], &c["image"]].iter().map(|i| (image_url(i), { let d = dims(i); d.0 * d.1 })).filter(|(u, _)| !u.is_empty()).collect();
    if choices.is_empty() {
        return String::new();
    }
    if choices.len() > 1 && choices[0].1 > 0.0 && choices[1].1 > 0.0 && choices[1].1 > choices[0].1 {
        choices[1].0.clone()
    } else {
        choices[0].0.clone()
    }
}

pub fn featured(app_id: &str, app_title: &str, details: bool) -> Option<Value> {
    let all = rows(false);
    let list = cards(&all, app_id);
    if list.is_empty() || !can_open(app_id) {
        return None;
    }
    let mut links: Vec<(String, Vec<String>)> = vec![];
    let mut items = vec![];
    for c in &list {
        let id = item_id(app_id, c["titleText"].as_str().unwrap());
        let cid = c["onClick"]["contentId"].as_str().unwrap().to_string();
        if let Some(l) = links.iter_mut().find(|(i, _)| *i == id) {
            if !l.1.contains(&cid) {
                l.1.push(cid);
            }
            continue;
        }
        links.push((id, vec![cid]));
        items.push(c.clone());
    }
    items.truncate(MAX_ITEMS);
    let out: Vec<Value> = items
        .iter()
        .map(|c| {
            let title = c["titleText"].as_str().unwrap();
            let id = item_id(app_id, title);
            let cat_title = c["catalog"]["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(title).to_string();
            let year = c["catalog"]["release_year"].as_i64().filter(|y| (1900..=2100).contains(y) && !(c["catalog"]["season_number"].as_f64().unwrap_or(0.0) > 1.0)).unwrap_or(0);
            let info = if details { crate::tmdb::details_by_title(&cat_title, app_title, if year > 0 { Some(year) } else { None }) } else { None };
            let picture = card_image(c);
            let single = links.iter().find(|(i, _)| *i == id).map(|(_, l)| l.len() == 1).unwrap_or(true);
            let mut o = json!({
                "id": if single { id.clone() } else { id.replacen("rec:", "app:", 1) },
                "name": title, "type": "", "genre": "", "year": 0, "rating": 0, "overview": "", "background": picture, "logo": ""
            });
            let tmdb_art = info.as_ref().and_then(|i| i["background"].as_str().filter(|s| !s.is_empty()).map(str::to_string));
            if let Some(i) = info.and_then(|i| i.as_object().cloned()) {
                for (k, v) in i {
                    o[k] = v;
                }
            }
            o["background"] = Value::from(tmdb_art.unwrap_or(picture));
            o
        })
        .collect();
    Some(json!({ "kind": "recommendations", "provider": "", "items": out }))
}

pub fn launch(app_id: &str, id: &str) -> Option<Value> {
    let ok = id.len() == 44 && id.starts_with("rec:") && id[4..].chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase());
    if !ok || !can_open(app_id) {
        return None;
    }
    let all = rows(true);
    let matches: Vec<Value> = cards(&all, app_id).into_iter().filter(|c| item_id(app_id, c["titleText"].as_str().unwrap()) == id).collect();
    let card = matches.first()?;
    if matches.iter().any(|c| c["onClick"]["contentId"] != card["onClick"]["contentId"]) {
        return None;
    }
    open(app_id, card["onClick"]["contentId"].as_str().unwrap()).ok().flatten()
}

/// Opens a title in its app by the app's own content id, as LG's home does (None: the app can't be sent to one).
pub fn open(app_id: &str, content_id: &str) -> Res<Option<Value>> {
    if !can_open(app_id) {
        return Ok(None);
    }
    Ok(Some(crate::luna::call(
        &format!("{APPMGR}/launch"),
        json!({ "id": app_id, "replaceParams": { "deeplinkingParams": { "target": "$CONTENTID", "value": content_id } } }),
    )))
}

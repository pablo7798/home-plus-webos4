//! The Control Center (`service/control.js`): the TV's quick controls through webOS's own services. Which controls it
//! shows, in what order and size, is `controlCenter` in config.json.

use crate::error::{Fail, Res};
use crate::lang::tr;
use crate::luna;
use serde_json::{json, Map, Value};

const POWER: &str = "luna://com.webos.service.tvpower/power";
const SETTINGS: &str = "luna://com.webos.settingsservice";
const TIMER: &str = "luna://com.webos.service.tvReservationAgent/timer/sleep";
const SLEEP: [&str; 9] = ["off", "10", "20", "30", "60", "90", "120", "180", "240"];
const TOGGLE: [&str; 2] = ["tv_speaker", "external_arc"];

fn output_name(o: &str) -> Option<&'static str> {
    Some(match o {
        "tv_speaker" | "tv_speakerbar" => "TV Speakers",
        "external_arc" => "HDMI ARC",
        "external_optical" => "Optical",
        "bt_soundbar" => "Bluetooth",
        "wisa_speaker" => "WiSA Speakers",
        "mobile_phone" => "Phone",
        "lineout" => "Line Out",
        "builtin_soundbar" => "Soundbar",
        "headphone" => "Headphones",
        _ => return None,
    })
}

fn picture_name(m: &str) -> Option<&'static str> {
    Some(match m {
        "normal" | "hdrStandard" | "dolbyHdrStandard" => "Standard",
        "vivid" | "hdrVivid" | "dolbyHdrVivid" => "Vivid",
        "eco" | "hdrEco" => "Eco",
        "cinema" | "hdrCinema" => "Cinema",
        "hdrCinemaBright" | "dolbyHdrCinemaBright" => "Cinema Home",
        "sports" => "Sports",
        "photo" => "Photo",
        "game" | "hdrGame" | "dolbyHdrGame" => "Game Optimizer",
        "filmMaker" | "hdrFilmMaker" | "dolbyHdrCinema" => "Filmmaker Mode",
        "expert1" => "Expert (Bright)",
        "expert2" => "Expert (Dark)",
        "personalized" | "hdrPersonalized" | "dolbyHdrPersonalized" => "Personalized",
        _ => return None,
    })
}

fn names_of(table: &str, v: &str) -> Option<&'static str> {
    match table {
        "sound" => Some(match v {
            "aiSoundPlus" => "AI Sound Pro",
            "aiSound" => "AI Sound",
            "standard" => "Standard",
            "movie" => "Cinema",
            "news" => "Clear Voice",
            "sports" => "Sports",
            "music" => "Music",
            "game" => "Game",
            _ => return None,
        }),
        "energy" => Some(match v {
            "auto" => "Auto",
            "off" => "Off",
            "min" => "Minimum",
            "med" => "Medium",
            "max" => "Maximum",
            _ => return None,
        }),
        "onoff" => Some(match v {
            "on" => "On",
            "off" => "Off",
            _ => return None,
        }),
        "tone" => Some(match v {
            "on" => "On",
            "off" => "Off",
            "HGIG" => "HGIG",
            _ => return None,
        }),
        _ => None,
    }
}

const BRIGHTNESS: [i64; 5] = [20, 40, 60, 80, 100];

fn units(size: &str) -> usize {
    match size {
        "small" => 1,
        "wide" => 2,
        "large" => 4,
        _ => 1,
    }
}
const MAX_UNITS: usize = 28;

fn default_layout() -> Vec<Value> {
    [("power", "large"), ("network", "wide"), ("screenOff", "wide"), ("sound", "wide"), ("sleepTimer", "wide"), ("pictureMode", "wide"),
     ("eyeComfort", "wide"), ("inputs", "small"), ("recents", "small"), ("accessibility", "small"), ("settings", "small")]
        .iter()
        .map(|(id, size)| json!({ "id": id, "size": size }))
        .collect()
}

#[derive(Clone)]
enum Ext {
    Plain,
    /// OK runs `act(<action>, "next")`
    Next(&'static str),
    Setting { category: &'static str, key: &'static str, names: &'static str, steps: bool, skip: &'static [&'static str], off: Option<&'static str> },
    Leds,
    Capture,
}

#[derive(Clone)]
struct Entry {
    id: &'static str,
    title: &'static str,
    short: Option<&'static str>,
    kind: &'static str,
    icon: &'static str,
    group: &'static str,
    sizes: &'static [&'static str],
    pinned: bool,
    ext: Ext,
}

fn catalog() -> Vec<Entry> {
    let e = |id, title, kind, icon, group, sizes, ext| Entry { id, title, short: None, kind, icon, group, sizes, pinned: false, ext };
    let setting = |category, key, names, steps, skip, off| Ext::Setting { category, key, names, steps, skip, off };
    let mut v = vec![
        e("power", "Power Off", "action", "power", "TV", &["large", "small"][..], Ext::Plain),
        e("screenOff", "Screen Off", "action", "screenOff", "TV", &["wide", "small"][..], Ext::Plain),
        e("network", "Wi-Fi", "opens", "wifi", "TV", &["wide"][..], Ext::Plain),
        e("sleepTimer", "Sleep Timer", "stepper", "timer", "TV", &["wide", "small"][..], Ext::Next("sleepTimer")),
        e("inputs", "Inputs", "list", "input", "TV", &["small"][..], Ext::Plain),
        e("pictureMode", "Picture", "list", "picture", "Picture & Sound", &["wide", "small"][..], Ext::Plain),
        e("eyeComfort", "Eye Comfort", "switch", "eye", "Picture & Sound", &["wide", "small"][..], Ext::Next("eyeComfort")),
        e("sound", "Sound", "stepper", "sound", "Picture & Sound", &["wide", "small"][..], Ext::Next("sound")),
        e("soundMode", "Sound Mode", "stepper", "soundMode", "Picture & Sound", &["wide", "small"][..], setting("sound", "soundMode", "sound", false, &[][..], None)),
        Entry { short: Some("Brightness"), ..e("brightness", "OLED Brightness", "stepper", "brightness", "Picture & Sound", &["wide", "small"][..], setting("picture", "backlight", "", true, &[][..], None)) },
        e("energySaving", "Energy Saving", "stepper", "energy", "Picture & Sound", &["wide", "small"][..], setting("picture", "energySaving", "energy", false, &["screen_off", "screenOff"][..], Some("off"))),
        e("gameOptimizer", "Game Optimizer", "switch", "game", "Picture & Sound", &["wide", "small"][..], setting("other", "gameOptimization", "onoff", false, &[][..], Some("off"))),
        Entry { short: Some("Tone Map"), ..e("toneMapping", "Dynamic Tone Mapping", "stepper", "hdr", "Picture & Sound", &["wide", "small"][..], setting("picture", "hdrDynamicToneMapping", "tone", false, &[][..], Some("off"))) },
        // ambient.js's
        Entry { short: Some("Ambient"), ..e("ambientLight", "Ambient Light", "switch", "ambient", "Ambient Light", &["wide", "small"][..], Ext::Leds) },
        Entry { short: Some("Capture"), ..e("screenCapture", "Screen Capture", "switch", "capture", "Ambient Light", &["wide", "small"][..], Ext::Capture) },
        e("recents", "Recents", "opens", "recents", "Home+", &["small"][..], Ext::Plain),
        e("accessibility", "Accessibility", "opens", "access", "Home+", &["small"][..], Ext::Plain),
    ];
    v.push(Entry { pinned: true, ..e("settings", "Settings", "opens", "settings", "Home+", &["small"][..], Ext::Plain) });
    v
}

fn entry(id: &str) -> Option<Entry> {
    catalog().into_iter().find(|e| e.id == id)
}

// ---------------------------------------------------------------- the TV

fn settings(category: &str, keys: &[&str]) -> Map<String, Value> {
    let r = luna::call(&format!("{SETTINGS}/getSystemSettings"), json!({ "category": category, "keys": keys }));
    r["settings"].as_object().cloned().unwrap_or_default()
}

struct Desc {
    values: Vec<String>,
    range: bool,
    usable: bool,
}

fn describe(category: &str, key: &str) -> Option<Desc> {
    let r = luna::call(&format!("{SETTINGS}/getSystemSettingDesc"), json!({ "category": category, "keys": [key] }));
    if r["returnValue"] == json!(false) {
        return None;
    }
    let d = r["results"].get(0)?;
    if !crate::util::truthy(d) {
        return None;
    }
    let v = &d["values"];
    let values = v["arrayExt"].as_array().map(|a| {
        a.iter().filter(|m| crate::util::truthy(&m["visible"]) && crate::util::truthy(&m["active"])).map(|m| m["value"].as_str().map(str::to_string).unwrap_or_else(|| m["value"].to_string())).collect()
    }).unwrap_or_default();
    Some(Desc { values, range: !v["range"].is_null(), usable: d["ui"]["active"] != json!(false) })
}

fn sleep_left() -> f64 {
    let r = luna::call(&format!("{TIMER}/getRemainTime"), json!({}));
    if r.is_null() || r["returnValue"] == json!(false) {
        return 0.0;
    }
    let num = |v: &Value| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0.0);
    num(&r["sleepTimeMinute"]) + num(&r["sleepTimeSecond"]) / 60.0
}

fn picture_modes() -> Vec<Value> {
    describe("picture", "pictureMode")
        .map(|d| d.values)
        .unwrap_or_default()
        .into_iter()
        .map(|id| json!({ "id": id, "label": tr(picture_name(&id).unwrap_or(&id)) }))
        .collect()
}

fn sleep_step(left: f64) -> &'static str {
    if left > 0.0 {
        SLEEP.iter().copied().find(|m| *m != "off" && left <= m.parse::<f64>().unwrap()).unwrap_or("240")
    } else {
        "off"
    }
}

fn inputs() -> Vec<Value> {
    let r = luna::call("luna://com.webos.service.eim/getAllInputStatus", json!({}));
    let apps = luna::call("luna://com.webos.applicationManager/listApps", json!({}));
    let live = apps["apps"].as_array().map(|a| a.iter().any(|x| x["id"] == "com.webos.app.livetv")).unwrap_or(false);
    let mut list = vec![];
    if live {
        list.push(json!({ "appId": "com.webos.app.livetv", "label": tr("Live TV"), "device": "", "plugged": true }));
    }
    for d in r["devices"].as_array().cloned().unwrap_or_default() {
        if !crate::util::truthy(&d["appId"]) {
            continue;
        }
        let label = d["label"].as_str().filter(|s| !s.is_empty()).map(Value::from).unwrap_or_else(|| d["id"].clone());
        list.push(json!({
            "appId": d["appId"], "label": label,
            "device": d["spdProductDescription"].as_str().filter(|s| !s.is_empty()).unwrap_or(""),
            "plugged": crate::util::truthy(&d["hdmiPlugIn"])
        }));
    }
    list
}

fn next<'a>(list: &[&'a str], cur: &str) -> &'a str {
    let i = list.iter().position(|x| *x == cur).map(|i| i as i64).unwrap_or(-1);
    list[((i + 1) as usize) % list.len()]
}

fn ok(r: Value) -> Res<Value> {
    if r.is_null() || r["returnValue"] == json!(false) {
        return Err(Fail::new(r["errorText"].as_str().unwrap_or("the TV didn't answer")));
    }
    Ok(r)
}

fn used() -> Vec<String> {
    crate::config::read().get("soundOutputs").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn remember(out: Option<&str>) {
    let Some(out) = out else { return };
    if out.is_empty() || TOGGLE.contains(&out) || output_name(out).is_none() || used().iter().any(|u| u == out) {
        return;
    }
    let _ = crate::config::update(|c| {
        let mut u: Vec<Value> = c.get("soundOutputs").and_then(Value::as_array).cloned().unwrap_or_default();
        if !u.iter().any(|x| x == out) {
            u.push(Value::from(out));
        }
        c.insert("soundOutputs".into(), Value::Array(u));
    });
}

fn outputs() -> Vec<String> {
    let mut v: Vec<String> = TOGGLE.iter().map(|s| s.to_string()).collect();
    for u in used() {
        if !v.contains(&u) {
            v.push(u);
        }
    }
    v
}

fn setting_value_label(names: &str, v: &Value) -> String {
    let s = v.as_str().map(str::to_string).unwrap_or_else(|| match v {
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    });
    tr(names_of(names, &s).unwrap_or(&s))
}

fn available(e: &Entry) -> bool {
    match &e.ext {
        Ext::Setting { category, key, .. } => describe(category, key).is_some(),
        Ext::Leds => crate::ambient::hyperhdr_dir().exists(),
        Ext::Capture => crate::ambient::piccap_dir().exists(),
        _ => true,
    }
}

fn read(e: &Entry) -> Option<Res<Value>> {
    match &e.ext {
        Ext::Setting { category, key, names, off, .. } => Some((|| {
            let d = describe(category, key);
            let s = settings(category, &[key]);
            let Some(d) = d else { return Ok(json!({ "available": false })) };
            let Some(v) = s.get(*key).filter(|v| !v.is_null()) else { return Ok(json!({ "available": false })) };
            let on = match off { None => Value::Null, Some(o) => Value::Bool(v.as_str() != Some(o)) };
            Ok(json!({ "available": d.usable, "value": setting_value_label(names, v), "on": on }))
        })()),
        Ext::Leds => Some(crate::ambient::leds_read()),
        Ext::Capture => Some(crate::ambient::capture_read()),
        _ => None,
    }
}

fn run(e: &Entry) -> Res<()> {
    match &e.ext {
        Ext::Next(a) => act(a, &json!("next"), &json!({})).map(|_| ()),
        Ext::Setting { category, key, steps, skip, .. } => {
            let d = describe(category, key).filter(|d| d.usable).ok_or_else(|| Fail::new(format!("{key} can't be changed now")))?;
            let cur = settings(category, &[key]).get(*key).cloned().unwrap_or(Value::Null);
            let v: Value = if *steps {
                let c = cur.as_f64().or_else(|| cur.as_str().and_then(|s| s.parse().ok())).unwrap_or(f64::NAN);
                Value::from(BRIGHTNESS.iter().copied().find(|&n| (n as f64) > c).unwrap_or(BRIGHTNESS[0]))
            } else {
                let values: Vec<&str> = d.values.iter().map(String::as_str).filter(|x| !skip.contains(x)).collect();
                if values.is_empty() {
                    return Err(Fail::new(format!("the TV offers no {key} now")));
                }
                Value::from(next(&values, cur.as_str().unwrap_or("")))
            };
            let _ = d.range;
            ok(luna::call(&format!("{SETTINGS}/setSystemSettings"), json!({ "category": category, "settings": { *key: v.clone() } })))?;
            crate::log!("control:", *key, v);
            Ok(())
        }
        Ext::Leds => crate::ambient::leds_run(),
        Ext::Capture => crate::ambient::capture_run(),
        Ext::Plain => Err(Fail::new(format!("not a control that steps or switches: {}", e.id))),
    }
}

/// A list as saved, made one the launcher can show.
pub fn clean(list: &Value) -> Vec<Value> {
    let cat = catalog();
    let mut seen: Vec<&str> = vec![];
    let mut out = vec![];
    let mut used = 0;
    for c in list.as_array().cloned().unwrap_or_default() {
        let Some(e) = c["id"].as_str().and_then(|id| cat.iter().find(|e| e.id == id)) else { continue };
        if seen.contains(&e.id) {
            continue;
        }
        let size = c["size"].as_str().filter(|s| e.sizes.contains(s)).unwrap_or(e.sizes[0]);
        let keep = if e.id == "settings" || seen.contains(&"settings") { 0 } else { 1 };
        if used + units(size) + keep > MAX_UNITS {
            continue;
        }
        seen.push(e.id);
        out.push(json!({ "id": e.id, "size": size }));
        used += units(size);
    }
    if out.is_empty() {
        return default_layout();
    }
    if !seen.contains(&"settings") {
        out.push(json!({ "id": "settings", "size": "small" }));
    }
    out
}

pub fn layout() -> Vec<Value> {
    let cfg = crate::config::read();
    match cfg.get("controlCenter").filter(|v| crate::util::truthy(v)) {
        Some(v) => clean(v),
        None => clean(&Value::Array(default_layout())),
    }
}

pub fn state() -> Res<Value> {
    let placed = layout();
    let cat = catalog();
    let net = luna::call("luna://com.webos.service.connectionmanager/getStatus", json!({}));
    let sound = settings("sound", &["soundOutput", "eArcSupport"]);
    let left = sleep_left();
    let inp = inputs();
    let pic = settings("picture", &["pictureMode", "eyeComfortMode"]);
    let modes = picture_modes();
    let avail: Vec<bool> = cat.iter().map(available).collect();
    let output = sound.get("soundOutput").and_then(Value::as_str).map(str::to_string);
    let wifi = if net["wifi"]["state"] == "connected" {
        net["wifi"]["ssid"].as_str().filter(|s| !s.is_empty()).or(net["wifi"]["displayName"].as_str().filter(|s| !s.is_empty())).map(str::to_string).unwrap_or_else(|| tr("Wi-Fi"))
    } else {
        String::new()
    };
    let wired = net["wired"]["state"] == "connected";
    remember(output.as_deref());
    let out_s = output.clone().unwrap_or_default();
    let network = if !wifi.is_empty() {
        json!({ "kind": "wifi", "name": wifi })
    } else {
        json!({ "kind": if wired { "wired" } else { "none" }, "name": if wired { tr("Connected") } else { tr("Not Connected") } })
    };
    let sound_label = if out_s == "external_arc" && sound.get("eArcSupport").and_then(Value::as_str) == Some("on") {
        "HDMI eARC".to_string()
    } else if !out_s.is_empty() {
        tr(output_name(&out_s).unwrap_or(&out_s))
    } else {
        String::new()
    };
    let sleep_s = if left > 0.0 { (left.ceil() as i64).to_string() } else { "off".into() };
    let pm = pic.get("pictureMode").and_then(Value::as_str).unwrap_or("").to_string();
    let eye = pic.get("eyeComfortMode").and_then(Value::as_str).unwrap_or("").to_string();
    let mut st = json!({
        "network": network,
        "sound": { "output": out_s, "label": sound_label, "outputs": outputs() },
        "sleepTimer": sleep_s,
        "picture": { "mode": pm, "label": if pm.is_empty() { String::new() } else { tr(picture_name(&pm).unwrap_or(&pm)) }, "modes": modes },
        "eyeComfort": eye,
        "inputs": inp,
    });
    let nk = st["network"]["kind"].as_str().unwrap_or("none").to_string();
    let builtin = |id: &str| -> Option<Value> {
        Some(match id {
            "network" => json!({
                "title": if nk == "wired" { tr("Ethernet") } else if nk == "wifi" { tr("Wi-Fi") } else { tr("Network") },
                "icon": if nk == "wired" { "ethernet" } else { "wifi" }, "value": st["network"]["name"], "on": nk != "none"
            }),
            "sleepTimer" => json!({ "value": if sleep_s == "off" { tr("Off") } else { crate::tr!("%d min", sleep_s) }, "on": sleep_s != "off" }),
            "sound" => json!({ "value": st["sound"]["label"], "on": !out_s.is_empty() && !out_s.starts_with("tv_speaker") }),
            "pictureMode" => json!({ "value": st["picture"]["label"] }),
            "eyeComfort" => json!({ "value": if eye == "on" { tr("On") } else { tr("Off") }, "on": eye == "on" }),
            _ => return None,
        })
    };
    let mut controls = vec![];
    for c in &placed {
        let id = c["id"].as_str().unwrap_or("");
        let Some(i) = cat.iter().position(|e| e.id == id) else { continue };
        let e = &cat[i];
        let mut s = builtin(id).unwrap_or_else(|| json!({}));
        if let Some(r) = read(e) {
            s = match r {
                Ok(v) => v,
                Err(err) => {
                    crate::log!("control:", id, err.message);
                    json!({ "available": false })
                }
            };
        }
        let avail_now = avail[i] && s["available"] != json!(false);
        let name = s["title"].as_str().map(str::to_string).unwrap_or_else(|| tr(e.title));
        let mut o = json!({ "id": id, "size": c["size"], "kind": e.kind, "icon": e.icon, "value": "", "on": Value::Null });
        if let (Some(om), Some(sm)) = (o.as_object_mut(), s.as_object()) {
            for (k, v) in sm {
                om.insert(k.clone(), v.clone());
            }
            om.insert("title".into(), Value::from(e.short.map(tr).unwrap_or_else(|| name.clone())));
            om.insert("name".into(), Value::from(name));
            om.insert("available".into(), Value::Bool(avail_now));
            let value = if avail_now { s["value"].as_str().map(str::to_string).filter(|x| !x.is_empty()).map(Value::from).unwrap_or_else(|| if s["value"].is_string() || s["value"].is_null() { Value::from("") } else { s["value"].clone() }) } else { Value::from(tr("Not Available")) };
            om.insert("value".into(), value);
        }
        controls.push(o);
    }
    st["controls"] = Value::Array(controls);
    st["catalog"] = Value::Array(
        cat.iter()
            .enumerate()
            .map(|(i, e)| json!({
                "id": e.id, "title": tr(e.title), "kind": e.kind, "icon": e.icon, "group": tr(e.group), "sizes": e.sizes,
                "available": avail[i], "placed": placed.iter().any(|c| c["id"] == e.id), "pinned": e.pinned
            }))
            .collect(),
    );
    Ok(st)
}

/// The panel's and the luna method's actions.
pub fn act(action: &str, value: &Value, body: &Value) -> Res<Value> {
    let vs = value.as_str().map(str::to_string).unwrap_or_else(|| match value {
        Value::Null => String::new(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    });
    match action {
        "powerOff" => ok(luna::call(&format!("{POWER}/powerOff"), json!({ "reason": "remoteKey" }))),
        "screenOff" => ok(luna::call(&format!("{POWER}/turnOffScreen"), json!({ "standbyMode": "active" }))),
        "sound" => {
            let cur = settings("sound", &["soundOutput"]).get("soundOutput").and_then(Value::as_str).map(str::to_string);
            remember(cur.as_deref());
            let outs = outputs();
            let list: Vec<&str> = outs.iter().map(String::as_str).collect();
            let out = if vs == "next" { next(&list, cur.as_deref().unwrap_or("")).to_string() } else { vs.clone() };
            if output_name(&out).is_none() {
                return Err(Fail::new(format!("not a sound output: {out}")));
            }
            ok(luna::call(&format!("{SETTINGS}/setSystemSettings"), json!({ "category": "sound", "settings": { "soundOutput": out } })))?;
            Ok(json!({ "soundOutput": out }))
        }
        "sleepTimer" => {
            let v = if vs == "next" { next(&SLEEP, sleep_step(sleep_left())).to_string() } else { vs.clone() };
            if !SLEEP.contains(&v.as_str()) {
                return Err(Fail::new(format!("the sleep timer is off or {} minutes", SLEEP[1..].join(", "))));
            }
            let m: i64 = if v == "off" { 0 } else { v.parse().unwrap_or(0) };
            ok(luna::call(&format!("{TIMER}/add"), json!({ "sleepTimeMinute": m })))?;
            Ok(json!({ "sleepTimer": v }))
        }
        "pictureMode" => {
            if !picture_modes().iter().any(|m| m["id"] == *value) {
                return Err(Fail::new(format!("not a picture mode the TV offers now: {vs}")));
            }
            ok(luna::call(&format!("{SETTINGS}/setSystemSettings"), json!({ "category": "picture", "settings": { "pictureMode": value } })))?;
            Ok(json!({ "pictureMode": value }))
        }
        "eyeComfort" => {
            let cur = settings("picture", &["eyeComfortMode"]).get("eyeComfortMode").and_then(Value::as_str).map(str::to_string);
            let v = if vs == "next" { if cur.as_deref() == Some("on") { "off".to_string() } else { "on".to_string() } } else { vs.clone() };
            if v != "on" && v != "off" {
                return Err(Fail::new("Eye Comfort is on or off"));
            }
            ok(luna::call(&format!("{SETTINGS}/setSystemSettings"), json!({ "category": "picture", "settings": { "eyeComfortMode": v } })))?;
            Ok(json!({ "eyeComfort": v }))
        }
        "input" => {
            if !inputs().iter().any(|d| d["appId"] == *value) {
                return Err(Fail::new(format!("not an input: {vs}")));
            }
            ok(luna::call("luna://com.webos.applicationManager/launch", json!({ "id": value })))
        }
        "run" => {
            let e = entry(&vs).filter(|e| !matches!(e.ext, Ext::Plain)).ok_or_else(|| Fail::new(format!("not a control that steps or switches: {vs}")))?;
            if !available(&e) {
                return Err(Fail::new(format!("{} isn't available on this TV", e.title)));
            }
            run(&e)?;
            Ok(json!({ "run": e.id }))
        }
        "layout" => {
            let list = clean(&body["controls"]);
            let l = list.clone();
            crate::config::update(|c| {
                c.insert("controlCenter".into(), Value::Array(l));
            })?;
            Ok(json!({ "controls": list }))
        }
        "reset" => {
            crate::config::update(|c| {
                c.remove("controlCenter");
            })?;
            Ok(json!({ "controls": layout() }))
        }
        _ => Err(Fail::new(format!("unknown action: {action}"))),
    }
}

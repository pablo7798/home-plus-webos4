//! Settings over other apps (`service/settings.js`): the launcher's Settings pages as data, for the Control Center
//! that opens over what's playing. A row's `set` is left out of the answer; the panel asks for a row by its id.

use crate::error::{Fail, Res};
use crate::lang::tr;
use serde_json::{json, Value};
use std::sync::Mutex;

const DIM: [i64; 5] = [1, 2, 5, 10, -1];
const OFF: [i64; 6] = [5, 10, 20, 30, 60, -1];
const DIM_DEFAULT: i64 = 2;
const OFF_DEFAULT: i64 = 10;
const DETAILS: [(&str, &str); 3] = [("off", "Off"), ("compact", "Compact"), ("full", "Full")];
const LOOKS: [(&str, &str, &str); 4] = [
    ("default", "Default", "Each app’s own colours."),
    ("dark", "Dark", "Each logo on a dark tile."),
    ("clear", "Clear", "Frosted glass, with white logos."),
    ("tinted", "Tinted", "Glass in a colour, with the logo in a pale tint of it."),
];
pub const TINTS: [(&str, &str); 10] = [
    ("Red", "#ff453a"), ("Orange", "#ff9f0a"), ("Yellow", "#ffd60a"), ("Green", "#30d158"), ("Teal", "#40c8e0"),
    ("Blue", "#0a84ff"), ("Indigo", "#5e5ce6"), ("Purple", "#bf5af2"), ("Pink", "#ff375f"), ("Graphite", "#8e8e93"),
];
const TINT_DEFAULT: &str = "Indigo";
const APPS_MS: u64 = 60000;
const STREMIO_ORIGIN: &str = "tv.stremioorigin.app";

/// What the pages need of the service.
pub struct Deps {
    pub set_prefs: fn(&Value) -> Res<Value>,
    pub home: fn() -> Res<Value>,
    pub set_home: fn(&Value) -> Res<()>,
    pub apps: fn() -> Vec<Value>,
    pub tv_apps: fn() -> Vec<Value>,
    pub accounts: fn() -> Value,
    pub version: &'static str,
    pub elevated: fn() -> bool,
    pub updates_automatic: Option<fn() -> bool>,
    pub updates_set_automatic: Option<fn(bool) -> Res<()>>,
    pub language: fn() -> Value,
}

static DEPS: std::sync::OnceLock<Deps> = std::sync::OnceLock::new();

pub fn setup(d: Deps) {
    let _ = DEPS.set(d);
}

fn d() -> &'static Deps {
    DEPS.get().expect("settings not set up")
}

fn client(id: &str) -> Option<&'static str> {
    Some(match id {
        "org.litefin.app" | "org.moonfin.webos" | "com.breezyfin.app" | "com.ocenfin.app" => "jellyfin",
        "com.beb.plxnative" => "plex",
        _ => return None,
    })
}

/// The sign-in an app's Top Shelf uses, as the launcher works it out.
pub fn source(app: &Value) -> &'static str {
    let id = app["id"].as_str().unwrap_or("");
    let title = app["title"].as_str().map(str::to_string).unwrap_or_else(|| if app["title"].is_null() { "undefined".into() } else { app["title"].to_string() });
    let name = format!("{id} {title}").to_lowercase();
    if let Some(c) = client(id) {
        return c;
    }
    if id == "youtube.leanback.v4" {
        return "youtube";
    }
    if name.contains("stremio") {
        "stremio"
    } else if name.contains("jellyfin") {
        "jellyfin"
    } else if name.contains("plex") || id == "cdp-30" {
        "plex"
    } else if name.contains("emby") {
        "emby"
    } else {
        ""
    }
}

fn along<T: PartialEq + Copy>(list: &[T], cur: T, dir: i64) -> T {
    let i = list.iter().position(|x| *x == cur).unwrap_or(list.len());
    list[(i + if dir < 0 { list.len() - 1 } else { 1 }) % list.len()]
}

fn minutes(v: &Value, dflt: i64) -> String {
    let n = v.as_f64().unwrap_or(0.0);
    if n < 0.0 {
        tr("Never")
    } else {
        crate::tr!("%d min", if n > 0.0 { fmt_num(n) } else { dflt.to_string() })
    }
}

fn fmt_num(n: f64) -> String {
    if n.fract() == 0.0 { format!("{}", n as i64) } else { n.to_string() }
}

type Set = Box<dyn Fn(&Value) -> Res<()> + Send + Sync>;

struct Row {
    json: Value,
    set: Option<Set>,
}

fn step(id: &str, label: String, value: String, desc: String, set: Set) -> Row {
    Row { json: json!({ "id": id, "kind": "step", "label": label, "value": value, "desc": desc }), set: Some(set) }
}

fn in_home(id: &str, label: String, value: String, desc: String, page: &str) -> Row {
    Row { json: json!({ "id": id, "kind": "home", "label": label, "value": value, "desc": desc, "page": page }), set: None }
}

fn prefs_set(v: Value) -> Set {
    Box::new(move |_| (d().set_prefs)(&v).map(|_| ()))
}

fn on_off(id: &str, label: String, on: bool, desc: String, key: &str) -> Row {
    step(id, label, if on { tr("On") } else { tr("Off") }, desc, prefs_set(json!({ key: !on })))
}

fn dir_of(v: &Value) -> i64 {
    v.as_i64().unwrap_or(1)
}

fn remote(h: &Value) -> (Vec<Row>, String) {
    let mode = h["mode"].as_str().unwrap_or("");
    let (on, chooser) = (mode != "off", mode == "chooser");
    let mut rows = vec![];
    let t = |k: &str| crate::util::truthy(&h[k]);
    if chooser {
        rows.push(Row {
            json: json!({ "id": "homeButton", "kind": "check", "label": tr("Home Button"), "value": "Home Chooser",
                "desc": tr("Home Chooser sets what it opens. OK asks it to use Home+."), "on": false, "closes": true }),
            set: Some(Box::new(|_| (d().set_home)(&json!({ "chooser": true })))),
        });
    } else {
        let to = if on { "off" } else if t("noFlashAvailable") { "redirect" } else { "watch" };
        rows.push(step("homeButton", tr("Home Button"), if on { tr("Opens Home+") } else { tr("Opens LG Home") }, tr("Home+ in place of LG’s home screen, after apps too."),
            Box::new(move |_| (d().set_home)(&json!({ "mode": to, "asked": true })))));
        let (enabled, avail) = (t("defaultHomeEnabled"), t("defaultHomeAvailable"));
        let reason = h["defaultHomeReason"].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        let desc = if avail { tr("Home+ as the TV’s default Home app. LG Home stays available.") } else { reason.clone().unwrap_or_else(|| tr("Default Home+ isn’t available on this TV.")) };
        rows.push(step("defaultHome", tr("Default Home App"), if enabled { "Home+".into() } else { tr("LG Home") }, desc, Box::new(move |_| {
            if !enabled && !avail {
                return Err(Fail::new(reason.clone().unwrap_or_else(|| "Default Home+ isn’t available on this TV.".into())));
            }
            (d().set_home)(&json!({ "defaultHome": !enabled }))
        })));
        let startup = t("startupEnabled");
        rows.push(step("startupHome", tr("Open Home+ at Startup"), if startup { tr("On") } else { tr("Off") }, tr("Open Home+ after the TV starts. Off leaves startup to the TV."),
            Box::new(move |_| (d().set_home)(&json!({ "startupEnabled": !startup })))));
        if on && t("noFlashAvailable") && !enabled {
            let watch = mode == "watch";
            rows.push(step("noFlash", tr("No Flash"), if t("noFlashActive") { tr("On") } else { tr("Off") }, tr("LG’s home screen never shows, not even for a moment."),
                Box::new(move |_| (d().set_home)(&json!({ "mode": if watch { "redirect" } else { "watch" } })))));
        }
    }
    let sk = crate::util::truthy(&h["settingsKey"]["available"]);
    if sk {
        let s_on = crate::util::truthy(&h["settingsKey"]["on"]);
        let i_on = crate::util::truthy(&h["inputKey"]["on"]);
        rows.push(step("settingsButton", tr("Settings Button"), if s_on { tr("Control Center") } else { tr("LG Quick Settings") }, tr("The Control Center, over other apps too."),
            Box::new(move |_| (d().set_home)(&json!({ "settingsKey": !s_on })))));
        rows.push(step("inputButton", tr("Input Button"), if i_on { tr("Home+ Inputs") } else { tr("LG Input Picker") }, tr("The Control Center’s inputs, over other apps too."),
            Box::new(move |_| (d().set_home)(&json!({ "inputKey": !i_on })))));
    }
    let body = if sk {
        String::new()
    } else if chooser {
        tr("LG Input Hook from Homebrew Channel lets the Settings and\nInput buttons open Home+’s Control Center (see the README).")
    } else if !t("noFlashAvailable") {
        tr("On this TV, LG Input Hook from Homebrew Channel opens Home+\nwithout LG’s home screen showing first (see the README).")
    } else {
        String::new()
    };
    (rows, body)
}

fn display(p: &Value) -> Vec<Row> {
    let num = |k: &str| p[k].as_i64().filter(|&n| n != 0);
    let dim = num("dimMinutes").unwrap_or(DIM_DEFAULT);
    let off = num("offMinutes").unwrap_or(OFF_DEFAULT);
    let details = DETAILS.iter().find(|(id, _)| p["topShelfDetails"].as_str() == Some(id)).copied().unwrap_or(DETAILS[2]);
    let turns_off = p["shelfTurns"] == json!(false);
    vec![
        step("dimAfter", tr("Dim After"), minutes(&p["dimMinutes"], DIM_DEFAULT), tr("With no key pressed, all but the focused tile dims."),
            Box::new(move |dir| (d().set_prefs)(&json!({ "dimMinutes": along(&DIM, dim, dir_of(dir)) })).map(|_| ()))),
        step("offAfter", tr("Turn Off After"), minutes(&p["offMinutes"], OFF_DEFAULT), tr("Then the screen fades to black. A key wakes it."),
            Box::new(move |dir| (d().set_prefs)(&json!({ "offMinutes": along(&OFF, off, dir_of(dir)) })).map(|_| ()))),
        on_off("pixelShift", tr("Pixel Shift"), p["pixelShift"] != json!(false), tr("The picture moves a pixel every minute."), "pixelShift"),
        on_off("calmColours", tr("Calm Colours"), p["calmColours"] != json!(false), tr("Dark app backgrounds, so ambient lights stay calm."), "calmColours"),
        step("topShelf", tr("Top Shelf"), if turns_off { tr("Stays Still") } else { tr("Turns Pages") }, tr("A new title every 10 seconds, or only when you ask."),
            prefs_set(json!({ "shelfTurns": turns_off }))),
        step("topShelfDetails", tr("Top Shelf Details"), tr(details.1), tr("Off: open hint. Compact: genre and rating. Full: synopsis."),
            Box::new(move |dir| {
                let ids: Vec<&str> = DETAILS.iter().map(|(i, _)| *i).collect();
                (d().set_prefs)(&json!({ "topShelfDetails": along(&ids, details.0, dir_of(dir)) })).map(|_| ())
            })),
    ]
}

fn tiles(p: &Value) -> Vec<Row> {
    let look = LOOKS.iter().find(|(id, _, _)| p["iconLook"].as_str() == Some(id)).copied().unwrap_or(LOOKS[0]);
    let want = p["iconTint"].as_str().map(str::to_string).unwrap_or_else(|| if p["iconTint"].is_null() { String::new() } else { p["iconTint"].to_string() }).to_lowercase();
    let on = TINTS.iter().position(|(n, _)| n.to_lowercase() == want);
    let tint = on.unwrap_or_else(|| TINTS.iter().position(|(n, _)| *n == TINT_DEFAULT).unwrap());
    let mut rows: Vec<Row> = LOOKS
        .iter()
        .map(|(id, label, desc)| Row {
            json: json!({ "id": format!("look-{id}"), "kind": "check", "label": tr(label), "desc": tr(desc), "on": *id == look.0 }),
            set: Some(prefs_set(json!({ "iconLook": id }))),
        })
        .collect();
    if look.0 == "tinted" {
        rows.push(Row {
            json: json!({ "id": "tint", "kind": "tint", "label": tr(TINTS[tint].0), "desc": tr("Left and Right pick another colour."),
                "colours": TINTS.iter().map(|t| t.1).collect::<Vec<_>>(), "on": tint }),
            set: Some(Box::new(move |dir| {
                let to = if dir == "next" {
                    TINTS[(tint + 1) % TINTS.len()]
                } else {
                    let n = tint as i64 + dir.as_i64().unwrap_or(0);
                    TINTS[n.clamp(0, TINTS.len() as i64 - 1) as usize]
                };
                (d().set_prefs)(&json!({ "iconTint": to.0 })).map(|_| ())
            })),
        });
    }
    rows
}

fn language_row() -> Option<Row> {
    let l = (d().language)();
    let langs = l["languages"].as_array().cloned().unwrap_or_default();
    let name = |t: &Value| -> String { langs.iter().find(|x| x["tag"] == *t).and_then(|x| x["name"].as_str()).unwrap_or("English").to_string() };
    if langs.len() < 2 {
        return None;
    }
    Some(if l["choice"] == "auto" {
        in_home("language", tr("Language"), tr("Automatic"), crate::tr!("Follows the TV’s language. Now: %s.", name(&l["language"])), "general")
    } else {
        in_home("language", tr("Language"), name(&l["choice"]), tr("Home+ stays in this language, whatever the TV’s is."), "general")
    })
}

fn general(p: &Value, hidden: usize, lang: Option<Row>) -> Vec<Row> {
    let mut rows: Vec<Row> = lang.into_iter().collect();
    let sounds_off = p["sounds"] == json!(false);
    let clock24 = crate::util::truthy(&p["clock24"]);
    rows.push(step("sounds", tr("Sounds"), if sounds_off { tr("Off") } else { tr("On") }, tr("A soft tick when focus moves."), prefs_set(json!({ "sounds": sounds_off }))));
    rows.push(step("clock", tr("Clock"), if clock24 { tr("24-Hour") } else { tr("12-Hour") }, tr("The clock at the top right."), prefs_set(json!({ "clock24": !clock24 }))));
    if hidden > 0 {
        rows.push(in_home("hidden", tr("Hidden Apps"), hidden.to_string(), tr("Apps you’ve hidden, to show them again."), "general"));
    }
    rows
}

fn sign_ins(a: &Value, installed: &[String]) -> (Vec<Row>, String) {
    let t = |v: &Value| crate::util::truthy(v);
    let has = |src: &str| t(&a[src]["connected"]) || installed.iter().any(|x| x == src);
    let mut rows = vec![];
    if has("stremio") {
        rows.push(in_home("stremio", "Stremio".into(), if t(&a["stremio"]["connected"]) { tr("Signed In") } else { tr("Not Signed In") }, tr("What you’re partway through, with your Trakt progress."), "accounts"));
    }
    if t(&a["stremioOrigin"]["paired"]) || installed.iter().any(|x| x == "stremio-origin") {
        rows.push(in_home("stremioOrigin", "Stremio Origin".into(), if t(&a["stremioOrigin"]["paired"]) { tr("Paired") } else { tr("Not Paired") }, tr("Play From Beginning, on a title in its Top Shelf."), "accounts"));
    }
    let tk = &a["trakt"];
    rows.push(in_home("trakt", "Trakt".into(), if t(&tk["connected"]) { tr("Connected") } else if t(&tk["configured"]) { tr("Not Connected") } else { tr("Not Set Up") }, tr("Paused playback, in Stremio’s Top Shelf."), "accounts"));
    for (src, label) in [("jellyfin", "Jellyfin"), ("plex", "Plex"), ("emby", "Emby")] {
        if has(src) {
            rows.push(in_home(src, label.into(), if t(&a[src]["connected"]) { tr("Connected") } else { tr("Not Connected") }, tr("What you’re partway through on your server."), "accounts"));
        }
    }
    let yt = &a["youtube"];
    if t(&yt["connected"]) || installed.iter().any(|x| x == "youtube") {
        rows.push(in_home("youtube", "YouTube".into(), if t(&yt["connected"]) { tr("Connected") } else if t(&yt["configured"]) { tr("Not Connected") } else { tr("Not Set Up") },
            tr("New videos from your subscriptions, in YouTube’s Top Shelf."), "accounts"));
    }
    rows.push(in_home("tmdb", "TMDB".into(), if t(&a["tmdb"]["configured"]) { tr("Set Up") } else { tr("Not Set Up") }, tr("What’s popular on your streaming apps."), "accounts"));
    (rows, tr("Each app’s Continue Watching, or what’s popular on it,\nshows when you focus it in the top row."))
}

fn about() -> (Vec<Row>, String) {
    let dd = d();
    let mut rows = vec![];
    if let (Some(auto), Some(_)) = (dd.updates_automatic, dd.updates_set_automatic) {
        let on = auto();
        rows.push(in_home("checkUpdates", tr("Check for Updates"), format!("Home+ {}", dd.version), tr("Check for a newer Home+ release."), "updates"));
        rows.push(step("automaticUpdates", tr("Automatic Update Checks"), if on { tr("On") } else { tr("Off") }, tr("Check daily. Updates are installed in the Homebrew Channel."),
            Box::new(move |_| (d().updates_set_automatic.unwrap())(!on))));
    }
    rows.push(in_home("github", tr("Home+ on GitHub"), String::new(), tr("The guide, the source and new releases, on your phone."), "about"));
    rows.push(in_home("report", tr("Compatibility Report"), String::new(), tr("Say how Home+ runs on this TV, from your phone."), "about"));
    rows.push(in_home("acknowledgements", tr("Acknowledgements"), String::new(), tr("Notices for the services Home+ works with."), "about"));
    let mut remove = in_home("remove", tr("Remove Home+"), String::new(), tr("Undoes everything Home+ set up, then uninstalls it."), "about");
    remove.json["destructive"] = json!(true);
    rows.push(remove);
    let head = if (dd.elevated)() { crate::tr!("Home+ %s, set up with Homebrew Channel", dd.version) } else { crate::tr!("Home+ %s, not set up yet", dd.version) };
    (rows, format!("{head}\n{}", tr("MIT licence · github.com/pbalazaar/home-plus")))
}

struct Known {
    installed: Vec<String>,
    tv: Vec<Value>,
    at: u64,
    lang: String,
}
static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

fn the_apps() -> (Vec<String>, Vec<Value>) {
    let mut k = KNOWN.lock().unwrap();
    let fresh = k.as_ref().map(|k| k.lang == crate::lang::tag() && crate::util::now_ms() - k.at <= APPS_MS).unwrap_or(false);
    if !fresh {
        let lang = crate::lang::tag();
        let all = (d().apps)();
        let tv = (d().tv_apps)();
        let mut installed: Vec<String> = all.iter().map(|a| source(a).to_string()).collect();
        if all.iter().any(|x| x["id"] == STREMIO_ORIGIN) {
            installed.push("stremio-origin".into());
        }
        *k = Some(Known { installed, tv, at: crate::util::now_ms(), lang });
    }
    let k = k.as_ref().unwrap();
    (k.installed.clone(), k.tv.clone())
}

struct Page {
    json: Value,
    rows: Vec<Row>,
}

fn page(head: Value, rows: Vec<Row>, body: Option<String>) -> Page {
    let mut json = head;
    if let Some(b) = body {
        json["body"] = Value::String(b);
    }
    Page { json, rows }
}

fn pages() -> Res<Vec<Page>> {
    let cfg = crate::config::read();
    let p = cfg.get("prefs").cloned().filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
    let h = (d().home)()?;
    let (installed, tv) = the_apps();
    let (rr, rb) = remote(&h);
    let mut list = vec![
        page(json!({ "id": "remote", "name": tr("Remote"), "about": tr("What the Home, Settings and Input buttons open."), "icon": "remote" }), rr, Some(rb)),
        page(json!({ "id": "display", "name": tr("Display & OLED"), "about": tr("Looking after the screen while Home+ is on it."), "icon": "brightness" }), display(&p), None),
        page(json!({ "id": "tiles", "name": tr("App Tiles"), "about": tr("How every app’s tile looks."), "icon": "tiles" }), tiles(&p), None),
    ];
    if crate::util::truthy(&h["settingsKey"]["available"]) && crate::util::truthy(&h["piccap"]) {
        list.push(page(
            json!({ "id": "controlCenter", "name": tr("Control Center"), "about": tr("The Control Center over other apps."), "icon": "controls" }),
            vec![on_off("blurVideo", tr("Blur Over Video"), crate::util::truthy(&p["ccBlurVideo"]), tr("Pauses PicCap while the Control Center is open."), "ccBlurVideo")],
            Some(tr("Over other apps, the Control Center’s glass blurs what’s behind it.\nThe TV captures video for one app at a time, and PicCap has it:\nBlur Over Video pauses PicCap while the Control Center is open,\nso its glass can blur the video too.")),
        ));
    }
    let lang = language_row();
    let about_text = if lang.is_some() { tr("Language, sounds, the clock and hidden apps.") } else { tr("Sounds, the clock and hidden apps.") };
    let hidden = cfg.get("layout").and_then(|l| l["hidden"].as_array()).map(|a| a.len()).unwrap_or(0);
    list.push(page(json!({ "id": "general", "name": tr("General"), "icon": "settings", "about": about_text }), general(&p, hidden, lang), None));
    list.push(page(
        json!({ "id": "accessibility", "name": tr("Accessibility"), "about": tr("Less motion, and less see-through glass."), "icon": "access" }),
        vec![
            on_off("reduceMotion", tr("Reduce Motion"), crate::util::truthy(&p["reduceMotion"]), tr("Menus appear in place, without growing or sliding."), "reduceMotion"),
            on_off("reduceTransparency", tr("Reduce Transparency"), crate::util::truthy(&p["reduceTransparency"]), tr("Glass is less see-through, so text stands out."), "reduceTransparency"),
        ],
        None,
    ));
    let (ar, ab) = sign_ins(&(d().accounts)(), &installed);
    list.push(page(json!({ "id": "accounts", "name": tr("Accounts"), "about": tr("Continue Watching, and what’s popular on your apps."), "icon": "person" }), ar, Some(ab)));
    if !tv.is_empty() {
        let rows = tv.iter().map(|t| Row {
            json: json!({ "id": format!("tv-{}", t["id"].as_str().unwrap_or("")), "kind": "app", "label": t["label"], "value": "", "desc": "", "app": t["id"] }),
            set: None,
        }).collect();
        list.push(page(json!({ "id": "tv", "name": tr("TV Settings"), "about": tr("LG’s own settings."), "icon": "tv" }), rows, None));
    }
    let (br, bb) = about();
    list.push(page(json!({ "id": "about", "name": tr("About"), "about": tr("Home+ itself, and removing it."), "icon": "info" }), br, Some(bb)));
    Ok(list)
}

fn page_json(p: &Page) -> Value {
    let mut j = p.json.clone();
    let rows: Vec<Value> = p.rows.iter().map(|r| r.json.clone()).collect();
    // (the JS object's keys: the head's, then rows, then body)
    let body = j.as_object_mut().and_then(|o| o.remove("body"));
    j["rows"] = Value::Array(rows);
    if let Some(b) = body {
        j["body"] = b;
    }
    j
}

pub fn state() -> Res<Value> {
    let pages: Vec<Value> = pages()?.iter().map(page_json).collect();
    let prefs = crate::config::read().get("prefs").cloned().unwrap_or_else(|| json!({}));
    Ok(json!({ "returnValue": true, "pages": pages, "prefs": prefs }))
}

/// Changes a row, from how things stand now.
pub fn act(id: &str, dir: &Value) -> Res<()> {
    let pages = pages()?;
    let row = pages.iter().flat_map(|p| p.rows.iter()).find(|r| r.json["id"] == id);
    let Some(set) = row.and_then(|r| r.set.as_ref()) else {
        return Err(Fail::new(format!("not a setting: {id}")));
    };
    set(dir)?;
    crate::log!("settings:", id);
    Ok(())
}

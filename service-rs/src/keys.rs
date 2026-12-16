//! The keys page (`service/keys.js`): TMDB's key, Trakt's Client ID, a Google client for YouTube and a Jellyfin
//! server, entered on a phone. Served on the local network while it's asked for: on a port of its own, at a path no
//! one can guess (128 random bits), until the keys are saved or 10 minutes go by. Opened for Emby, it's a sign-in.

use crate::error::{Fail, Res};
use crate::lang::tr;
use serde_json::{json, Value};
use std::io::Read;
use std::sync::{Arc, Mutex};

fn ttl_ms() -> u64 {
    crate::util::env("HOMEPLUS_KEYS_TTL_MS").and_then(|s| s.parse().ok()).filter(|&n| n > 0).unwrap_or(10 * 60 * 1000)
}

/// The TV's address on the local network, IPv4 (the address a route out would leave from; no packet is sent).
pub fn lan_address() -> String {
    let s = std::net::UdpSocket::bind("0.0.0.0:0");
    if let Ok(s) = s {
        if s.connect("10.255.255.255:9").is_ok() || s.connect("8.8.8.8:80").is_ok() {
            if let Ok(a) = s.local_addr() {
                let ip = a.ip();
                if !ip.is_loopback() && !ip.is_unspecified() {
                    return ip.to_string();
                }
            }
        }
    }
    String::new()
}

pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

/// A sentence with the page's own links where its placeholders are, escaped first.
fn links(text: &str, parts: &[&str]) -> String {
    let e = esc(text);
    let b: Vec<char> = e.chars().collect();
    let mut out = String::new();
    let mut next = 0;
    let mut i = 0;
    while i < b.len() {
        if b[i] == '%' {
            if b.get(i + 1) == Some(&'%') {
                out.push('%');
                i += 2;
                continue;
            }
            let mut k = i + 1;
            while k < b.len() && b[k].is_ascii_digit() {
                k += 1;
            }
            if k > i + 1 && b.get(k) == Some(&'$') && b.get(k + 1) == Some(&'s') {
                let n: usize = b[i + 1..k].iter().collect::<String>().parse().unwrap_or(0);
                out.push_str(parts.get(n.wrapping_sub(1)).copied().unwrap_or("undefined"));
                i = k + 2;
                continue;
            }
            if b.get(i + 1) == Some(&'s') {
                out.push_str(parts.get(next).copied().unwrap_or("undefined"));
                next += 1;
                i += 2;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn keys_form(tmdb: bool, trakt: bool, youtube: bool, jellyfin: bool, jellyfin_url: &str) -> String {
    let set = |on: bool| esc(&if on { tr("set up") } else { tr("not set up") });
    format!(
        r#"
<form method="post">
  <h2>TMDB <span>{}</span></h2>
  <p>{}
  {}</p>
  <label>{}<input name="tmdbKey" autocomplete="off" autocapitalize="off" spellcheck="false"></label>
  <h2>Trakt <span>{}</span></h2>
  <p>{}
  {}</p>
  <label>{}<input name="traktClientId" autocomplete="off" autocapitalize="off" spellcheck="false"></label>
  <label>{}<input name="traktClientSecret" autocomplete="off" autocapitalize="off" spellcheck="false"></label>
  <h2>YouTube <span>{}</span></h2>
  <p>{}
  {}
  {}
  {}</p>
  <label>{}<input name="youtubeClientId" autocomplete="off" autocapitalize="off" spellcheck="false"></label>
  <label>{}<input name="youtubeClientSecret" autocomplete="off" autocapitalize="off" spellcheck="false"></label>
  <h2>Jellyfin <span>{}</span></h2>
  <p>{}
  {}</p>
  <label>{}<input name="jellyfinServer" inputmode="url" placeholder="{}" autocomplete="off" autocapitalize="off" spellcheck="false"></label>
  <p class="small">{}</p>
  <button>{}</button>
</form>"#,
        set(tmdb),
        esc(&tr("What's popular on streaming apps.")),
        links(&tr("Make a free account at themoviedb.org, then under %s copy the API key (or the API Read Access Token)."),
            &[&format!(r#"<a href="https://www.themoviedb.org/settings/api">{}</a>"#, esc(&tr("Settings → API")))]),
        esc(&tr("API key or Read Access Token")),
        set(trakt),
        esc(&tr("Your Trakt progress in Continue Watching.")),
        links(&tr("Create an app at %s with %s as its reply URI, then copy its Client ID."),
            &[r#"<a href="https://developer.trakt.tv/apps">developer.trakt.tv/apps</a>"#, "<code>http://localhost</code>"]),
        esc(&tr("Client ID")),
        esc(&tr("Client Secret (optional, for older apps)")),
        set(youtube),
        esc(&tr("New videos from your subscriptions in YouTube's Top Shelf.")),
        links(&tr("In the %s, make a project, turn on the YouTube Data API v3, and create an OAuth client of the type “TVs and Limited Input devices”."),
            &[&format!(r#"<a href="https://console.cloud.google.com/">{}</a>"#, esc(&tr("Google Cloud console")))]),
        esc(&tr("Copy its Client ID and secret.")),
        esc(&tr("The README's YouTube section has every step.")),
        esc(&tr("Client ID")),
        esc(&tr("Client secret")),
        set(jellyfin),
        esc(&tr("Your Jellyfin server's address, if Home+ couldn't find it on its own.")),
        links(&tr("Include http:// or https:// and the port, such as %s."), &["<code>http://192.168.1.10:8096</code>"]),
        esc(&tr("Server URL")),
        esc(if jellyfin_url.is_empty() { "http://192.168.1.10:8096" } else { jellyfin_url }),
        esc(&tr("Leave a field empty to keep what's there.")),
        esc(&tr("Save")),
    )
}

fn emby_form(server: &str, user: &str) -> String {
    format!(
        r#"
<form method="post">
  <h2>{}</h2>
  <p>{}</p>
  <label>{}<input name="embyServer" inputmode="url" value="{}" required autocomplete="off" autocapitalize="off" spellcheck="false"></label>
  <label>{}<input name="embyUser" value="{}" required autocomplete="username" autocapitalize="off" spellcheck="false"></label>
  <label>{}<input name="embyPassword" type="password" autocomplete="current-password"></label>
  <p class="small">{}</p>
  <button>{}</button>
</form>"#,
        esc(&crate::tr!("Sign In to %s", "Emby")),
        links(&tr("Include http:// or https:// and the port, such as %s."), &["<code>http://192.168.1.10:8096</code>"]),
        esc(&tr("Server URL")),
        esc(server),
        esc(&tr("User name")),
        esc(user),
        esc(&tr("Password")),
        esc(&tr("Your password goes to this server, unencrypted on your own network. Home+ doesn’t keep it.")),
        esc(&tr("Sign In")),
    )
}

fn closing() -> String {
    format!("<p>{}</p>", esc(&tr("You can close this page.")))
}

fn page(title: &str, notes: &[(bool, String)], form: &str) -> String {
    let note: String = notes.iter().map(|(ok, t)| format!(r#"<p class="{}">{}</p>"#, if *ok { "ok" } else { "err" }, esc(t))).collect();
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{}</title><style>
body{{font:16px/1.45 -apple-system,system-ui,sans-serif;background:#111114;color:#eee;margin:0;padding:24px 16px;max-width:560px;margin:auto}}
h1{{font-size:24px;margin:0 0 8px}}h2{{font-size:18px;margin:28px 0 4px}}h2 span{{font-size:13px;font-weight:400;color:#999;margin-left:6px}}
a{{color:#6cb4ff}}p{{color:#bbb;margin:6px 0;overflow-wrap:anywhere}}code{{color:#ddd;word-break:break-all}}.small{{font-size:13px;color:#888}}
label{{display:block;margin:12px 0;font-size:14px;color:#ccc}}
input{{display:block;width:100%;box-sizing:border-box;margin-top:4px;padding:12px;font:15px ui-monospace,monospace;border-radius:10px;border:1px solid #333;background:#1c1c20;color:#fff}}
button{{margin-top:20px;width:100%;padding:14px;font-size:17px;font-weight:600;border:0;border-radius:12px;background:#f5f5f7;color:#1c1c1e}}
.ok{{color:#5ad17a}}.err{{color:#ff6a5f}}
</style></head><body><h1>Home+</h1>{}{}</body></html>"#,
        esc(title),
        note,
        form
    )
}

/// An `application/x-www-form-urlencoded` body's fields.
pub fn form_fields(body: &str) -> Vec<(String, String)> {
    body.split('&')
        .filter(|s| !s.is_empty())
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            let dec = |s: &str| crate::util::decode_component(&s.replace('+', " "));
            (dec(k), dec(v))
        })
        .collect()
}

struct Form {
    f: Vec<(String, String)>,
}
impl Form {
    fn get(&self, k: &str) -> String {
        self.f.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone()).unwrap_or_default()
    }
    fn trimmed(&self, k: &str) -> String {
        self.get(k).trim().to_string()
    }
}

// ---------------------------------------------------------------- the page's server

struct Open {
    server: crate::minihttp::Server,
    secret: String,
    url: String,
    /// opened for Emby: the address to start from, when it's been looked for
    emby: Option<Arc<(Mutex<Option<String>>, std::sync::Condvar)>>,
    gen: u64,
}

static OPEN: Mutex<Option<Open>> = Mutex::new(None);
static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// the timer: its generation; a later timer supersedes it
static TIMER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn jellyfin_url() -> String {
    crate::jellyfin::status()["serverUrl"].as_str().unwrap_or("").to_string()
}

pub fn status() -> Value {
    let o = OPEN.lock().unwrap();
    json!({
        "open": o.is_some(),
        "url": o.as_ref().map(|x| x.url.clone()).unwrap_or_default(),
        "tmdb": crate::tmdb::status()["configured"] == json!(true),
        "trakt": crate::trakt::status()["configured"] == json!(true),
        "youtube": crate::youtube::status()["configured"] == json!(true),
        "jellyfin": !jellyfin_url().is_empty(),
        "emby": crate::emby::status()["connected"] == json!(true),
    })
}

pub fn close() {
    TIMER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if let Some(o) = OPEN.lock().unwrap().take() {
        o.server.close();
        crate::log::log(&["keys page closed"]);
    }
}

fn close_after(ms: u64) {
    let t = TIMER.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    std::thread::spawn(move || {
        crate::util::sleep_ms(ms);
        if TIMER.load(std::sync::atomic::Ordering::SeqCst) == t {
            close();
        }
    });
}

fn send(req: crate::minihttp::Req, code: u16, html: &str) {
    req.respond(code, &[("Content-Type", "text/html; charset=utf-8"), ("Cache-Control", "no-store"), ("Referrer-Policy", "no-referrer")], html.as_bytes());
}

fn read_form(req: &crate::minihttp::Req) -> Form {
    let b = &req.body[..req.body.len().min(8192)];
    Form { f: form_fields(&String::from_utf8_lossy(b)) }
}

fn handle(req: crate::minihttp::Req) {
    let (mine, emby, gen) = {
        let o = OPEN.lock().unwrap();
        match &*o {
            Some(x) => (x.secret.clone(), x.emby.clone(), x.gen),
            None => return send(req, 404, "Not found"),
        }
    };
    let path = req.url.split('?').next().unwrap_or("").to_string();
    if mine.is_empty() || !crate::util::same(path.as_bytes(), format!("/{mine}").as_bytes()) {
        return send(req, 404, "Not found");
    }
    let for_emby = emby.is_some();
    let still_open = move || OPEN.lock().unwrap().as_ref().map(|o| o.gen == gen && o.emby.is_some() == for_emby).unwrap_or(false);
    let post = req.method == "POST";
    if let Some(suggest) = emby {
        let title = crate::tr!("Sign In to %s", "Emby");
        if !post {
            let server = {
                let (m, cv) = &*suggest;
                let mut g = m.lock().unwrap();
                while g.is_none() {
                    g = cv.wait(g).unwrap();
                }
                g.clone().unwrap_or_default()
            };
            return send(req, 200, &page(&title, &[], &emby_form(&server, "")));
        }
        let f = read_form(&req);
        let (url, user) = (f.trimmed("embyServer"), f.trimmed("embyUser"));
        if let Err(e) = crate::emby::sign_in(&url, &user, &f.get("embyPassword"), &still_open) {
            return send(req, 200, &page(&title, &[(false, e.shown())], &emby_form(&url, &user)));
        }
        if !still_open() {
            return send(req, 404, "Not found");
        }
        crate::service::emit("keys");
        send(req, 200, &page(&title, &[(true, crate::tr!("%s connected", "Emby"))], &closing()));
        close_after(500);
        return;
    }
    let title = tr("Home+ Keys");
    let form = || {
        let st = status();
        let b = |k: &str| st[k] == json!(true);
        keys_form(b("tmdb"), b("trakt"), b("youtube"), b("jellyfin"), &jellyfin_url())
    };
    if !post {
        return send(req, 200, &page(&title, &[], &form()));
    }
    let f = read_form(&req);
    let mut notes: Vec<(bool, String)> = vec![];
    let mut failed = false;
    let tmdb_key = f.trimmed("tmdbKey");
    if !tmdb_key.is_empty() {
        match crate::tmdb::set_key(&tmdb_key) {
            Ok(()) => notes.push((true, tr("TMDB key saved."))),
            Err(e) => {
                failed = true;
                notes.push((false, format!("TMDB: {}", e.shown())));
            }
        }
    }
    let (tid, tsec) = (f.trimmed("traktClientId"), f.trimmed("traktClientSecret"));
    if !tid.is_empty() || !tsec.is_empty() {
        if tid.is_empty() {
            failed = true;
            notes.push((false, tr("Trakt needs a Client ID.")));
        } else {
            crate::trakt::setup(&tid, &tsec);
            notes.push((true, tr("Trakt saved. On the TV, sign in from Settings → Accounts → Trakt.")));
        }
    }
    let (yid, ysec) = (f.trimmed("youtubeClientId"), f.trimmed("youtubeClientSecret"));
    if !yid.is_empty() || !ysec.is_empty() {
        match crate::youtube::setup(&yid, &ysec) {
            Ok(()) => notes.push((true, tr("YouTube saved. On the TV, sign in from Settings → Accounts → YouTube."))),
            Err(e) => {
                failed = true;
                notes.push((false, format!("YouTube: {}.", e.shown())));
            }
        }
    }
    let js = f.trimmed("jellyfinServer");
    if !js.is_empty() {
        match crate::jellyfin::set_server(&js) {
            Ok(()) => notes.push((true, tr("Jellyfin server saved. On the TV, sign in from Settings → Accounts → Jellyfin."))),
            Err(e) => {
                failed = true;
                notes.push((false, format!("Jellyfin: {}.", e.shown())));
            }
        }
    }
    if notes.is_empty() {
        notes.push((false, tr("Nothing to save: fill in a field first.")));
    }
    let saved = notes.iter().any(|n| n.0);
    if saved {
        crate::log!("keys page: saved", json!(notes.iter().filter(|n| n.0).count()));
        if still_open() || OPEN.lock().unwrap().is_none() {
            crate::service::emit("keys");
        }
    }
    let done = saved && !failed;
    let body = page(&title, &notes, &if done { closing() } else { form() });
    send(req, 200, &body);
    if done && still_open() {
        close_after(500);
    }
}

/// Opens the page (or keeps the one open), for 10 minutes from now: the keys', or ("emby") Emby's sign-in.
pub fn open(wanted: &str) -> Res<Value> {
    let host = crate::util::env("HOMEPLUS_KEYS_HOST").unwrap_or_else(lan_address);
    if host.is_empty() {
        return Err(Fail::new("The TV isn’t on a network"));
    }
    let emby = if wanted == "emby" {
        let cell: Arc<(Mutex<Option<String>>, std::sync::Condvar)> = Arc::default();
        let c = cell.clone();
        std::thread::spawn(move || {
            let v = crate::emby::suggest().unwrap_or_else(|e| {
                crate::log!("keys page", e.message);
                String::new()
            });
            *c.0.lock().unwrap() = Some(v);
            c.1.notify_all();
        });
        Some(cell)
    } else {
        None
    };
    close_after(ttl_ms());
    {
        let mut o = OPEN.lock().unwrap();
        if let Some(x) = o.as_mut() {
            x.emby = emby; /* (the same link: what was sent before still counts, if it's the same kind of page) */
            drop(o);
            return Ok(status());
        }
    }
    let port: u16 = crate::util::env("HOMEPLUS_KEYS_PORT").and_then(|s| s.parse().ok()).unwrap_or(0);
    let server = crate::minihttp::Server::start("0.0.0.0", port, handle).map_err(|e| {
        crate::log!("keys page", e.to_string());
        Fail::new(e.to_string())
    })?;
    let port = server.port;
    let secret = crate::util::hex(&crate::util::random_bytes(16));
    let url = format!("http://{host}:{port}/{secret}");
    *OPEN.lock().unwrap() = Some(Open { server, secret, url, emby, gen: GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 });
    crate::log!("keys page open on port", json!(port));
    Ok(status())
}

pub fn qr_png() -> Option<Vec<u8>> {
    let url = OPEN.lock().unwrap().as_ref().map(|o| o.url.clone())?;
    crate::qr::png(&url, 10).ok()
}

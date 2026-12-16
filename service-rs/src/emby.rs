//! Emby (`service/emby.js`): Continue Watching from your own server; sign-in with a user name and password typed on
//! a phone (the keys page). The password goes in the one request that gets a token, and nowhere else.

use crate::error::Res;
use crate::media_server::MediaServer;
use serde_json::{json, Value};

fn routes(user: &str) -> Vec<String> {
    vec![format!("/Users/{user}/Items/Resume?")]
}
fn forgotten() {}

pub static SERVER: MediaServer = MediaServer::new("emby", "Emby", "/emby", routes, forgotten);

pub fn status() -> Value {
    SERVER.status()
}

/// A server's address as it may have been copied from the browser Emby is open in: up to where Emby's own paths begin.
fn base(typed: &str) -> Res<String> {
    let a = SERVER.address(typed)?;
    let (scheme, rest) = a.split_once("://").unwrap();
    let (host, path) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let path = path.split(['?', '#']).next().unwrap_or("");
    let mut folders: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if let Some(web) = folders.iter().rposition(|f| f.eq_ignore_ascii_case("web")) {
        folders.truncate(web);
    }
    if folders.last().map(|f| f.eq_ignore_ascii_case("emby")).unwrap_or(false) {
        folders.pop();
    }
    let mut out = format!("{scheme}://{}", host.to_lowercase());
    for f in folders {
        out.push('/');
        out.push_str(f);
    }
    Ok(out)
}

/// Signs in, or fails with what to say went wrong.
pub fn sign_in(url: &str, user: &str, password: &str, still_wanted: &dyn Fn() -> bool) -> Res<Value> {
    let at = base(url)?;
    if user.is_empty() {
        return Err(crate::problem!("Wrong user name or password"));
    }
    let h = SERVER.auth(None);
    let hr: Vec<(&str, &str)> = h.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let r = match crate::net::request_json("POST", &format!("{at}/emby/Users/AuthenticateByName"), &hr, Some(&json!({ "Username": user, "Pw": password })), 10000) {
        Ok(r) => r,
        Err(e) => {
            crate::log!("emby: sign-in failed:", e.message);
            return Err(crate::problem!("Home+ couldn’t reach that server"));
        }
    };
    let j = r.1.unwrap_or(Value::Null);
    let token = j["AccessToken"].clone();
    let who = &j["User"];
    if r.0 == 200 && crate::util::truthy(&token) && crate::util::truthy(&who["Id"]) {
        if still_wanted() {
            let name = if crate::util::truthy(&who["Name"]) { who["Name"].clone() } else { Value::from(user) };
            SERVER.remember(json!({ "url": at, "name": "Emby", "userId": who["Id"], "user": name, "token": token }));
            let _ = SERVER.set_server(&at);
        }
        return Ok(status());
    }
    crate::log!("emby: sign-in failed:", json!(r.0));
    if r.0 == 401 || r.0 == 403 {
        return Err(crate::problem!("Wrong user name or password"));
    }
    if r.0 == 404 || r.0 == 200 {
        return Err(crate::problem!("That doesn’t look like an Emby server"));
    }
    Err(crate::problem!("Home+ couldn’t sign in there (%d)", r.0))
}

/// The address to start from: the last one signed in at, else a server's on the network.
pub fn suggest() -> Res<String> {
    let last = status()["serverUrl"].as_str().unwrap_or("").to_string();
    if !last.is_empty() {
        return Ok(last);
    }
    let found = SERVER.discover(2500);
    crate::log!("emby: found", json!(found.len()), "server(s)");
    Ok(found.first().and_then(|f| f["url"].as_str()).unwrap_or("").to_string())
}

pub fn disconnect() -> Value {
    SERVER.sign_out();
    status()
}

pub fn items(fresh: bool) -> Res<Vec<Value>> {
    SERVER.items(fresh)
}

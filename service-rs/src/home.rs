//! The Home button and what goes with it (`service/service.js`): the takeover of LG's home, No Flash (LG home's
//! page redirected, or Home+'s key filter), LG Input Hook's binds, the Settings and Input keys, Home+ again when an
//! app quits and at power-on, the Control Center over other apps, and Remove Home+.

use crate::error::{Fail, Res};
use crate::luna;
use crate::service::{emit, is_root, uninstalling, APPMGR, LG_HOME, NATIVE_ID, OLD_ID};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

const DEFAULT_HOME_APPS: [&str; 1] = ["com.webos.app.home"];
const SYSUI: &str = "luna://com.webos.service.systemUIManager";
const OVERLAY_ID: &str = "com.github.pbalazaar.homeplus.cc";
const QUICK_SETTINGS: &str = "com.webos.app.quicksettings";
const INPUT_PICKER: &str = "com.webos.app.quickinputpicker";
const SETTINGS_KEY: &str = "139";
const INPUT_KEY: &str = "241";
const HOME_KEY: &str = "773";
const QUIT_GRACE_MS: u64 = 50;
const HOME_TARGETS: [&str; 7] = ["recents", "accessibility", "settings", "general", "accounts", "about", "updates"];
pub const SETTINGS_APPS: [(&str, &str); 5] = [
    ("com.palm.app.settings", "All Settings"),
    ("com.webos.app.quicksettings", "Quick Settings"),
    ("com.webos.app.picturesettings", "Picture"),
    ("com.webos.app.soundsettings", "Sound"),
    ("com.webos.app.inputmgr", "Input Manager"),
];

#[derive(Default)]
struct St {
    last_foreground: String,
    resume_run: Option<(u64, String, bool)>,
    last_takeover: u64,
    takeover_landed: bool,
    redirect_target: Option<String>,
    lg_home_checked: Option<Result<String, String>>,
    coming: HashMap<String, u64>,
    quit: HashMap<String, u64>,
    emptied: (String, u64),
    tv_on: bool,
    power_state: String,
    power_generation: u64,
    wake_until: u64,
    home_before_standby: bool,
    wake_from_home: bool,
    wake_timer: u64,
    wake_pending: bool,
    wake_direct: bool,
    wake_input: String,
    overlay_open: bool,
    overlay_busy: bool,
    overlay_asked: u64,
    overlay_inputs: Vec<String>,
    overlay_list: String,
    binds_bad: String,
}

static S: Mutex<Option<St>> = Mutex::new(None);
static WAKE_GEN: AtomicU64 = AtomicU64::new(0);
static OVERLAY_GEN: AtomicU64 = AtomicU64::new(0);
static RESUME_GEN: AtomicU64 = AtomicU64::new(0);
static LEFT_BUSY: Mutex<()> = Mutex::new(());
static STOPPED: AtomicBool = AtomicBool::new(false);

fn with<T>(f: impl FnOnce(&mut St) -> T) -> T {
    let mut g = S.lock().unwrap();
    f(g.get_or_insert_with(|| St { tv_on: true, takeover_landed: true, ..Default::default() }))
}

pub fn last_foreground() -> String {
    with(|s| s.last_foreground.clone())
}

pub fn power() -> (bool, u64) {
    with(|s| (s.tv_on, s.power_generation))
}

fn cfg() -> crate::config::Config {
    crate::config::read()
}

fn b(c: &crate::config::Config, k: &str) -> bool {
    crate::config::get_bool(c, k)
}

pub fn home_target(c: &crate::config::Config) -> String {
    c.get("homeTarget").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(NATIVE_ID).to_string()
}

/// Until the launcher has asked, the Home button is left alone. While Home Chooser is installed, it's its.
pub fn home_mode(c: &crate::config::Config) -> String {
    if crate::home_chooser::installed() {
        return "chooser".into();
    }
    let mode = c.get("homeMode").and_then(Value::as_str).filter(|s| !s.is_empty());
    if c.get("homeOverride") == Some(&json!(false)) || (!crate::util::truthy(c.get("homeAsked").unwrap_or(&Value::Null)) && mode.is_none()) {
        return "off".into();
    }
    if crate::util::truthy(c.get("defaultHomeEnabled").unwrap_or(&Value::Null)) {
        return "system".into();
    }
    mode.unwrap_or("watch").to_string()
}

pub fn onboarded(c: &crate::config::Config) -> bool {
    match c.get("onboarded") {
        Some(Value::Bool(v)) => *v,
        _ => crate::util::truthy(c.get("homeAsked").unwrap_or(&Value::Null)),
    }
}

fn home_apps(c: &crate::config::Config) -> Vec<String> {
    c.get("homeApps").and_then(Value::as_array).filter(|a| !a.is_empty())
        .map(|a| a.iter().map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).collect())
        .unwrap_or_else(|| DEFAULT_HOME_APPS.iter().map(|s| s.to_string()).collect())
}

fn off_or_chooser(c: &crate::config::Config) -> bool {
    let m = home_mode(c);
    m == "off" || m == "chooser"
}

// ---------------------------------------------------------------- No Flash: LG home's page redirected

fn redirect_page(target: &str) -> String {
    let ids = json!([target]).to_string().replace('<', "\\u003c");
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\">\n<style>html,body{{margin:0;width:100%;height:100%;background:#000}}</style></head><body><script>\n// Home+ no-flash page: LG's home app now just opens Home+ (see the Home+ service).\nvar ids = {ids}, bridges = [];\nfunction open(i) {{\n  if (i >= ids.length) return;\n  var b = new PalmServiceBridge();\n  bridges.push(b);\n  b.onservicecallback = function (m) {{\n    try {{ if (JSON.parse(m).returnValue === false) open(i + 1); }} catch (e) {{ open(i + 1); }}\n  }};\n  b.call('luna://com.webos.applicationManager/launch', JSON.stringify({{ id: ids[i] }}));\n}}\nopen(0);\ndocument.addEventListener('webOSRelaunch', function () {{ open(0); }});\ndocument.addEventListener('visibilitychange', function () {{ if (!document.hidden) open(0); }});\n</script></body></html>"
    )
}

fn assets() -> Option<PathBuf> {
    crate::util::env("HOMEPLUS_PREVIEW_ASSETS").map(Into::into)
}

fn preview_redirect() -> bool {
    crate::net::preview() && std::env::var_os("HOMEPLUS_PREVIEW_REDIRECT").is_some()
}

/// `mount` / `umount`: the preview's stand-ins with HOMEPLUS_PREVIEW_REDIRECT (logged, never run).
fn run(cmd: &str, args: &[&str]) -> Result<(), String> {
    if preview_redirect() && (cmd == "mount" || cmd == "umount") {
        let a = assets().unwrap_or_else(|| ".".into());
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(a.join("mount-calls")) {
            let _ = writeln!(f, "{}", json!({ "cmd": cmd, "args": args }));
        }
        let fail = cmd == "umount" && a.join("fail-umount").exists();
        let mi = a.join("mountinfo");
        if !fail && cmd == "umount" && mi.exists() {
            if let Ok(t) = std::fs::read_to_string(&mi) {
                let lines: Vec<&str> = t.split('\n').collect();
                if let Some(at) = lines.iter().rposition(|l| l.split(' ').nth(4) == Some(args[0])) {
                    let kept: Vec<&str> = lines.iter().enumerate().filter(|(i, _)| *i != at).map(|(_, l)| *l).collect();
                    let _ = std::fs::write(&mi, kept.join("\n"));
                }
            }
        }
        return if fail { Err("simulated unmount failure".into()) } else { Ok(()) };
    }
    match std::process::Command::new(cmd).args(args).output() {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => {
            let out = if o.stdout.is_empty() { o.stderr } else { o.stdout };
            Err(String::from_utf8_lossy(&out).trim().to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

fn read_proc(file: &str) -> String {
    if preview_redirect() {
        if file == "/proc/mounts" {
            return String::new();
        }
        if file == "/proc/self/mountinfo" {
            return assets().map(|a| std::fs::read_to_string(a.join("mountinfo")).unwrap_or_default()).unwrap_or_default();
        }
    }
    std::fs::read_to_string(file).unwrap_or_default()
}

fn lg_home_entry() -> Result<String, String> {
    let r = luna::call(&format!("{APPMGR}/listApps"), json!({}));
    let home = r["apps"].as_array().and_then(|a| a.iter().find(|a| a["id"] == LG_HOME).cloned());
    let folder = home.as_ref().and_then(|h| h["folderPath"].as_str().filter(|s| !s.is_empty()).map(str::to_string)).unwrap_or_else(|| format!("/usr/palm/applications/{LG_HOME}"));
    let info: Value = std::fs::read_to_string(PathBuf::from(&folder).join("appinfo.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).ok_or_else(|| format!("no appinfo in {folder}"))?;
    if let Some(t) = info["type"].as_str().filter(|t| !t.is_empty()) {
        if t != "web" {
            return Err(format!("LG home is a {t} app"));
        }
    }
    let main = PathBuf::from(&folder).join(info["main"].as_str().filter(|s| !s.is_empty()).unwrap_or("index.html"));
    if !main.exists() {
        return Err(format!("missing {}", main.display()));
    }
    Ok(main.to_string_lossy().into_owned())
}

fn redirect_available() -> bool {
    if with(|s| s.lg_home_checked.is_none()) {
        let e = lg_home_entry();
        with(|s| s.lg_home_checked = Some(e));
    }
    with(|s| matches!(s.lg_home_checked, Some(Ok(_))))
}

pub fn no_flash_available() -> bool {
    if crate::home_chooser::installed() {
        return false;
    }
    (redirect_available() || crate::keyfilter::available()) && !hook_home()
}

fn mount_redirect() -> bool {
    if with(|s| s.redirect_target.is_some()) {
        return true;
    }
    let entry = match lg_home_entry() {
        Ok(m) => m,
        Err(e) => {
            crate::log!("no-flash mode unavailable:", e);
            return false;
        }
    };
    let src = crate::config::dir().join("home-redirect.html");
    if std::fs::write(&src, redirect_page(&home_target(&cfg()))).is_err() {
        return false;
    }
    let mounts = read_proc("/proc/mounts");
    if !mounts.contains(&format!(" {entry} ")) {
        if let Err(e) = run("mount", &["--bind", &src.to_string_lossy(), &entry]) {
            crate::log!("no-flash mount failed:", e);
            return false;
        }
    }
    with(|s| s.redirect_target = Some(entry.clone()));
    luna::call(&format!("{APPMGR}/closeByAppId"), json!({ "id": LG_HOME }));
    crate::log!("no-flash mode on:", entry);
    true
}

fn unmount_redirect() -> Res<()> {
    let Some(t) = with(|s| s.redirect_target.clone()) else {
        unmount_left_redirect();
        return Ok(());
    };
    if let Err(e) = run("umount", &[&t]) {
        return Err(crate::problem!("could not unmount LG Home redirect: %s", e));
    }
    crate::log::log(&["no-flash mode off"]);
    with(|s| s.redirect_target = None);
    luna::call(&format!("{APPMGR}/closeByAppId"), json!({ "id": LG_HOME }));
    Ok(())
}

fn unoctal(s: &str) -> String {
    let re = regex_lite::Regex::new(r"\\([0-7]{3})").unwrap();
    re.replace_all(s, |c: &regex_lite::Captures| char::from_u32(u32::from_str_radix(&c[1], 8).unwrap_or(32)).unwrap_or(' ').to_string()).into_owned()
}

fn left_redirect() -> Option<String> {
    if !redirect_available() {
        return None;
    }
    let table = read_proc("/proc/self/mountinfo");
    let main = with(|s| s.lg_home_checked.clone())?.ok()?;
    let top = table.split('\n').map(|l| l.split(' ').collect::<Vec<_>>()).filter(|f| f.len() > 4 && unoctal(f[4]) == main).last()?;
    let root = unoctal(top[3]);
    (std::path::Path::new(&root).file_name().map(|n| n == "home-redirect.html").unwrap_or(false)).then_some(main)
}

fn unmount_left_redirect() {
    let _g = LEFT_BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let Some(target) = left_redirect() else { return };
    if let Err(e) = run("umount", &[&target]) {
        return crate::log!("no-flash: the redirect an earlier run left stays mounted:", e);
    }
    crate::log!("no-flash: unmounted the redirect an earlier run left on", target);
    luna::call(&format!("{APPMGR}/closeByAppId"), json!({ "id": LG_HOME }));
}

pub fn apply_home_mode() -> Res<()> {
    if uninstalling() {
        return Ok(());
    }
    if home_mode(&cfg()) == "redirect" && redirect_available() {
        if !mount_redirect() {
            crate::log::log(&["no-flash unavailable; using watch mode"]);
        }
    } else {
        unmount_redirect()?;
    }
    if let Err(took) = apply_key_filter() {
        return Err(crate::problem!("the TV didn't take Home+'s key filter: %s", took));
    }
    Ok(())
}

// ---------------------------------------------------------------- the boot script

fn initd() -> PathBuf {
    crate::util::env("HOMEPLUS_INITD_DIR").map(PathBuf::from).unwrap_or_else(|| "/var/lib/webosbrew/init.d".into()).join("50-homeplus")
}

pub fn initd_exists() -> bool {
    initd().exists() || std::fs::symlink_metadata(initd()).is_ok()
}

fn boot_log() -> PathBuf {
    initd().parent().unwrap().join("..").join("homeplus-boot.log")
}

fn boot_history() -> &'static crate::boot_history::BootHistory {
    static B: std::sync::OnceLock<crate::boot_history::BootHistory> = std::sync::OnceLock::new();
    B.get_or_init(|| {
        crate::boot_history::BootHistory::new(initd().parent().unwrap().join("..").join("homeplus-boots.log"), Some(crate::service::app_dir().join("init.d").join("50-homeplus")))
    })
}

fn install_boot_script() -> bool {
    if !is_root() || uninstalling() {
        return false;
    }
    let script = crate::service::app_dir().join("init.d").join("50-homeplus");
    let link = initd();
    if std::fs::read_link(&link).map(|t| t == script).unwrap_or(false) {
        return true;
    }
    if !script.exists() {
        crate::log!("boot script: no", script.to_string_lossy().into_owned());
        return false;
    }
    let r = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(link.parent().unwrap())?;
        match std::fs::remove_file(&link) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        symlink(&script, &link)
    })();
    match r {
        Ok(()) => {
            crate::log!("boot script linked:", link.to_string_lossy().into_owned(), "->", script.to_string_lossy().into_owned());
            true
        }
        Err(e) => {
            crate::log!("boot script failed:", e.to_string());
            false
        }
    }
}

#[cfg(unix)]
fn symlink(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}
#[cfg(windows)]
fn symlink(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}

// ---------------------------------------------------------------- LG Input Hook's binds

fn binds_file() -> PathBuf {
    crate::util::env("HOMEPLUS_INPUTHOOK_BINDS").map(Into::into).unwrap_or_else(|| "/home/root/.config/lginputhook/keybinds.json".into())
}
fn binds_dir() -> PathBuf {
    binds_file().parent().map(|p| p.to_path_buf()).unwrap_or_default()
}
fn key_script(name: &str) -> PathBuf {
    binds_dir().join(name)
}
fn settings_key_script() -> PathBuf {
    crate::service::service_dir().join("settings-key.sh")
}
fn input_key_script() -> PathBuf {
    crate::service::service_dir().join("input-key.sh")
}

fn luna_send(uri: &str, params: &Value) -> String {
    format!("luna-send -n 1 {uri} '{params}'")
}

fn key_scripts() -> Vec<(PathBuf, String)> {
    let p = |x: PathBuf| x.to_string_lossy().into_owned();
    vec![
        (key_script("homeplus-home.sh"), format!(
            "#!/bin/sh\n# Home+'s Home button, run by LG Input Hook: Home+, or LG's home screen once Home+ is gone.\n[ -f {} ] && exec {}\nexec {}\n",
            p(crate::service::app_dir().join("appinfo.json")), luna_send(&format!("{APPMGR}/launch"), &json!({ "id": NATIVE_ID })), luna_send(&format!("{APPMGR}/launch"), &json!({ "id": LG_HOME })))),
        (key_script("homeplus-settings.sh"), format!(
            "#!/bin/sh\n# Home+'s Settings button, run by LG Input Hook: Home+'s Control Center, or LG's Quick Settings once Home+ is gone.\n[ -f {0} ] && exec sh {0}\nexec {1}\n",
            p(settings_key_script()), luna_send("luna://com.webos.service.systemUIManager/launch", &json!({ "appId": "com.webos.app.quicksettings" })))),
        (key_script("homeplus-input.sh"), format!(
            "#!/bin/sh\n# Home+'s Input button, run by LG Input Hook: Home+'s inputs, or LG's Input picker once Home+ is gone.\n[ -f {0} ] && exec sh {0}\nexec {1}\n",
            p(input_key_script()), luna_send("luna://com.webos.service.systemUIManager/launch", &json!({ "appId": INPUT_PICKER })))),
    ]
}

fn our_bind_for(key: &str) -> Option<Value> {
    let script = match key {
        HOME_KEY => "homeplus-home.sh",
        SETTINGS_KEY => "homeplus-settings.sh",
        INPUT_KEY => "homeplus-input.sh",
        _ => return None,
    };
    Some(json!({ "action": "exec", "command": format!("sh {}", key_script(script).to_string_lossy()) }))
}

fn old_bind(key: &str, b: &Value) -> bool {
    match key {
        HOME_KEY => b["action"] == "launch" && b["id"].as_str().map(|id| [NATIVE_ID, OLD_ID, "com.atvlauncher.native", "com.atvlauncher.app"].contains(&id)).unwrap_or(false),
        SETTINGS_KEY => b["action"] == "exec" && b["command"].as_str() == Some(&format!("sh {}", settings_key_script().to_string_lossy())),
        _ => false,
    }
}

fn our_bind(b: Option<&Value>, key: &str) -> bool {
    let Some(b) = b.filter(|b| crate::util::truthy(b)) else { return false };
    let Some(ours) = our_bind_for(key) else { return false };
    (b["action"] == ours["action"] && b["command"] == ours["command"]) || old_bind(key, b)
}

/// LG Input Hook's binds ({} while it has none). None when the file can't be read or isn't JSON.
fn read_binds() -> Option<Map<String, Value>> {
    match std::fs::read_to_string(binds_file()) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Map::new()),
        Err(e) => {
            note_bad(&e.to_string());
            None
        }
        Ok(t) => match serde_json::from_str::<Value>(&t) {
            Ok(Value::Object(m)) => {
                with(|s| s.binds_bad.clear());
                Some(m)
            }
            Ok(_) => {
                note_bad("not an object of binds");
                None
            }
            Err(e) => {
                note_bad(&e.to_string());
                None
            }
        },
    }
}

fn note_bad(why: &str) {
    let first = with(|s| {
        let f = s.binds_bad != why;
        s.binds_bad = why.to_string();
        f
    });
    if first {
        crate::log!("keybinds.json isn't valid JSON; leaving it alone:", why);
    }
}

fn write_binds(binds: &Map<String, Value>) -> std::io::Result<()> {
    #[allow(unused_mut)]
    let mut mode = 0o644;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(m) = std::fs::metadata(binds_file()) {
            mode = m.permissions().mode() & 0o777;
        }
    }
    crate::config::write_file_atomic(&binds_file(), crate::config::pretty(&Value::Object(binds.clone())).as_bytes(), mode)
}

fn write_key_scripts() {
    for (file, text) in key_scripts() {
        if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
            let _ = crate::config::write_file_atomic(&file, text.as_bytes(), 0o755);
        }
    }
}

pub fn drop_home_bind() -> Res<()> {
    let Some(mut binds) = read_binds() else { return Err(Fail::new("LG Input Hook's keybinds.json isn't valid JSON")) };
    if our_bind(binds.get(HOME_KEY), HOME_KEY) {
        binds.remove(HOME_KEY);
        write_binds(&binds)?;
    }
    Ok(())
}

fn drop_inputhook_binds() -> Res<usize> {
    let Some(mut binds) = read_binds() else { return Err(Fail::new("keybinds.json isn't valid JSON: its binds were left alone")) };
    let keys: Vec<String> = binds.iter().filter(|(k, b)| our_bind(Some(b), k)).map(|(k, _)| k.clone()).collect();
    for k in &keys {
        binds.remove(k);
    }
    if !keys.is_empty() {
        write_binds(&binds)?;
    }
    Ok(keys.len())
}

fn key_pref(key: &str) -> &'static str {
    if key == SETTINGS_KEY { "settingsKey" } else { "inputKey" }
}

fn key_on(key: &str, c: &crate::config::Config) -> bool {
    read_binds().map(|b| our_bind(b.get(key), key)).unwrap_or(false) || c.get(key_pref(key)) == Some(&json!(true))
}

fn hook_home() -> bool {
    read_binds().map(|b| our_bind(b.get(HOME_KEY), HOME_KEY)).unwrap_or(false)
}

fn key_filter_usable() -> bool {
    crate::keyfilter::available() && !crate::home_chooser::owns_key_filters()
}

/// The keys the key filter takes. Ok, or why the TV didn't take it.
pub fn apply_key_filter() -> Result<(), String> {
    let c = cfg();
    if crate::home_chooser::owns_key_filters() {
        return crate::keyfilter::set(false, false, false);
    }
    crate::keyfilter::set(home_mode(&c) == "redirect" && !redirect_available(), key_on(SETTINGS_KEY, &c), key_on(INPUT_KEY, &c))
}

fn upgrade_binds() {
    let Some(mut binds) = read_binds() else { return };
    if binds.iter().any(|(k, b)| our_bind(Some(b), k)) {
        write_key_scripts();
    }
    let keys: Vec<String> = [HOME_KEY, SETTINGS_KEY, INPUT_KEY]
        .iter()
        .filter(|k| binds.get(**k).map(|b| old_bind(k, b)).unwrap_or(false) && !(**k == HOME_KEY && crate::home_chooser::installed()))
        .map(|k| k.to_string())
        .collect();
    if keys.is_empty() {
        return;
    }
    for k in &keys {
        binds.insert(k.clone(), our_bind_for(k).unwrap());
    }
    let _ = write_binds(&binds);
    crate::log!("LG Input Hook binds now work without Home+:", json!(keys));
}

fn key_state(key: &str) -> Value {
    let hook = binds_dir().exists();
    let filter_key = if key == SETTINGS_KEY { "settings" } else { "input" };
    json!({ "available": hook || key_filter_usable(), "on": key_on(key, &cfg()) && (hook || crate::keyfilter::takes(filter_key)) })
}

fn set_key_bind(key: &str, on: bool) -> Res<()> {
    let hook = binds_dir().exists();
    if !hook && !key_filter_usable() {
        return Err(Fail::new("LG Input Hook isn't installed"));
    }
    if hook {
        let Some(mut binds) = read_binds() else { return Err(Fail::new("LG Input Hook's keybinds.json isn't valid JSON")) };
        if on {
            write_key_scripts();
            binds.insert(key.into(), our_bind_for(key).unwrap());
        } else if our_bind(binds.get(key), key) {
            binds.remove(key);
        }
        write_binds(&binds)?;
    }
    crate::config::update(|c| {
        c.insert(key_pref(key).into(), Value::Bool(on));
    })?;
    crate::log!(if key == INPUT_KEY { "input key:" } else { "settings key:" }, if on { "Home+" } else { "LG" });
    Ok(())
}

// ---------------------------------------------------------------- the Settings and Input keys, and the overlay

fn overlay_qml() -> PathBuf {
    crate::service::app_dir().join("qml").join("ControlCenter.qml")
}

fn overlay_main() -> Res<String> {
    let app = crate::service::app_dir();
    let dir = overlay_qml().parent().unwrap().to_path_buf();
    let t = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".qml"))
        .filter_map(|e| e.metadata().ok()?.modified().ok())
        .filter_map(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .max()
        .unwrap_or(0);
    let name = format!("qml-{}", radix36(t));
    for e in std::fs::read_dir(&app)?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with("qml-") && n != name && std::fs::symlink_metadata(e.path()).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    match symlink(std::path::Path::new("qml"), &app.join(&name)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    Ok(format!("file://{}", app.join(&name).join("ControlCenter.qml").display()))
}

fn radix36(mut n: u64) -> String {
    if n == 0 {
        return "0".into();
    }
    let d = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut v = vec![];
    while n > 0 {
        v.push(d[(n % 36) as usize]);
        n /= 36;
    }
    v.reverse();
    String::from_utf8(v).unwrap()
}

fn overlay_words(main: &str) -> Option<Map<String, Value>> {
    static OF: Mutex<(String, Vec<String>)> = Mutex::new((String::new(), vec![]));
    if crate::lang::tag() == "en" {
        return None;
    }
    let mut o = OF.lock().unwrap();
    if o.0 != main {
        o.1 = crate::lang::qml_texts(overlay_qml().parent().unwrap());
        o.0 = main.to_string();
    }
    crate::lang::words(&o.1)
}

/// The Control Center over other apps. false: cancelled on the way. (webOS 4 has no systemUIManager: it fails.)
fn open_overlay(list: &str) -> Res<bool> {
    if !overlay_qml().exists() {
        return Err(Fail::new("not installed"));
    }
    let gen = OVERLAY_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    with(|s| {
        s.overlay_busy = true;
        s.overlay_asked = crate::util::now_ms();
        s.overlay_list = list.to_string();
    });
    let r = (|| -> Res<bool> {
        let prefs = cfg().get("prefs").cloned().unwrap_or_else(|| json!({}));
        let mut state = crate::control::state()?;
        if OVERLAY_GEN.load(Ordering::SeqCst) != gen {
            return Ok(false);
        }
        with(|s| s.overlay_inputs = state["inputs"].as_array().map(|a| a.iter().filter_map(|i| i["appId"].as_str().map(str::to_string)).collect()).unwrap_or_default());
        state["clock24"] = json!(crate::util::truthy(&prefs["clock24"]));
        state["reduceMotion"] = json!(crate::util::truthy(&prefs["reduceMotion"]));
        state["reduceTransparency"] = json!(crate::util::truthy(&prefs["reduceTransparency"]));
        state["sounds"] = json!(prefs["sounds"] != json!(false));
        if std::path::Path::new("/tmp/homeplus-cc-fps").exists() {
            state["debugFps"] = json!(true);
        }
        let main = overlay_main()?;
        let mut params = json!({ "state": state, "port": crate::service::port(), "token": crate::service::token(), "frame": "", "list": list });
        if let Some(w) = overlay_words(&main) {
            params["words"] = Value::Object(w);
        }
        let r = luna::call(&format!("{SYSUI}/launch"), json!({ "appId": OVERLAY_ID, "main": main, "windowType": "_WEBOS_SYSTEM_UI_TYPE_OVERLAY", "defaultWindowType": "overlay", "params": params }));
        if r.is_null() || r["returnValue"] == json!(false) {
            return Err(Fail::new(r["errorText"].as_str().unwrap_or("the TV didn't open it")));
        }
        if OVERLAY_GEN.load(Ordering::SeqCst) != gen {
            std::thread::spawn(|| luna::call(&format!("{SYSUI}/closeByAppId"), json!({ "appId": OVERLAY_ID })));
            return Ok(false);
        }
        with(|s| s.overlay_open = true);
        Ok(true)
    })();
    with(|s| s.overlay_busy = false);
    r
}

fn close_overlay() {
    OVERLAY_GEN.fetch_add(1, Ordering::SeqCst);
    if !with(|s| std::mem::replace(&mut s.overlay_open, false)) {
        return;
    }
    std::thread::spawn(|| luna::call(&format!("{SYSUI}/closeByAppId"), json!({ "appId": OVERLAY_ID })));
}

fn quick_settings() {
    crate::reload_guard::asked(QUICK_SETTINGS);
    luna::call(&format!("{SYSUI}/launch"), json!({ "appId": QUICK_SETTINGS }));
}
fn input_picker() {
    crate::reload_guard::asked(INPUT_PICKER);
    luna::call(&format!("{SYSUI}/launch"), json!({ "appId": INPUT_PICKER }));
}

/// The Settings key: Home+'s Control Center; the Input key: its inputs.
pub fn remote_key(key: &str) -> Res<Value> {
    if key != "settings" && key != "input" {
        return Err(Fail::new(format!("not a key Home+ handles: {key}")));
    }
    crate::reload_guard::asked(if key == "input" { INPUT_PICKER } else { QUICK_SETTINGS });
    if last_foreground() == NATIVE_ID {
        emit(if key == "input" { "inputs" } else { "controlCenter" });
        return Ok(json!({ "opened": "controlCenter" }));
    }
    if key == "input" && with(|s| s.overlay_open) {
        luna::call(&format!("{SYSUI}/launch"), json!({ "appId": OVERLAY_ID, "main": overlay_main().unwrap_or_default(), "windowType": "_WEBOS_SYSTEM_UI_TYPE_OVERLAY",
            "defaultWindowType": "overlay", "params": { "again": "input", "port": crate::service::port(), "token": crate::service::token() } }));
        return Ok(json!({ "opened": "overlay" }));
    }
    match open_overlay(if key == "input" { "inputs" } else { "" }) {
        Ok(o) => return Ok(json!({ "opened": if o { "overlay" } else { "nothing" } })),
        Err(e) => crate::log!("control center overlay:", e.message),
    }
    if key == "input" {
        input_picker();
        return Ok(json!({ "opened": "inputPicker" }));
    }
    quick_settings();
    Ok(json!({ "opened": "quickSettings" }))
}

fn preload_overlay() {
    if uninstalling() || !overlay_qml().exists() || !(key_state(SETTINGS_KEY)["on"] == json!(true) || key_state(INPUT_KEY)["on"] == json!(true)) || !is_root() {
        return;
    }
    if with(|s| s.overlay_open || s.overlay_busy) {
        return;
    }
    let Ok(main) = overlay_main() else { return };
    let r = luna::call(&format!("{SYSUI}/launch"), json!({ "appId": OVERLAY_ID, "main": main, "windowType": "_WEBOS_SYSTEM_UI_TYPE_OVERLAY", "defaultWindowType": "overlay", "params": { "preload": true } }));
    crate::log!("control center overlay: preloaded", if r["returnValue"] == json!(false) { r["errorText"].as_str().unwrap_or("").to_string() } else { String::new() });
}

fn overlay_offers(id: &str) -> bool {
    with(|s| s.overlay_inputs.iter().any(|x| x == id)) || SETTINGS_APPS.iter().any(|(a, _)| *a == id)
        || crate::api::api_running().map(|r| r["apps"].as_array().map(|a| a.iter().any(|x| x["id"] == id)).unwrap_or(false)).unwrap_or(false)
}

/// What the Control Center over other apps asks for (POST /api/overlay).
pub fn overlay_event(p: &Value) -> Res<Option<Value>> {
    let ev = p["event"].as_str().unwrap_or("");
    match ev {
        "frame" => return Ok(Some(json!({ "returnValue": true, "frame": "", "at": 0 }))),
        "recents" => return Ok(Some(crate::api::overlay_recents()?)),
        "opened" => {
            let asked = with(|s| std::mem::replace(&mut s.overlay_asked, 0));
            if asked > 0 {
                crate::log!("control center overlay: on screen", json!(crate::util::now_ms() - asked), "ms after the key");
            }
        }
        "closed" => with(|s| s.overlay_open = false),
        "failed" => {
            let list = with(|s| {
                s.overlay_open = false;
                s.overlay_list.clone()
            });
            let e: String = p["error"].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect();
            crate::log!("control center overlay failed:", e);
            if list == "inputs" { input_picker() } else { quick_settings() }
        }
        "open" if crate::util::truthy(&p["app"]) => {
            let app = p["app"].as_str().unwrap_or("").to_string();
            if !overlay_offers(&app) {
                return Err(Fail::new(format!("not an app it offered: {app}")));
            }
            clear_wake();
            luna::call(&format!("{APPMGR}/launch"), json!({ "id": app }));
        }
        "open" if p["target"] == "network" => {
            luna::call(&format!("{APPMGR}/launch"), json!({ "id": "com.webos.app.firstuse-overlay", "params": { "target": "network" } }));
        }
        "open" if p["target"].as_str().map(|t| HOME_TARGETS.contains(&t)).unwrap_or(false) => {
            emit(p["target"].as_str().unwrap());
            luna::call(&format!("{APPMGR}/launch"), json!({ "id": NATIVE_ID }));
        }
        _ => return Err(Fail::new("not something the Control Center does")),
    }
    Ok(None)
}

// ---------------------------------------------------------------- Remove Home+

fn elevation_root() -> PathBuf {
    crate::util::env("HOMEPLUS_ELEVATION_DIR").map(Into::into).unwrap_or_else(|| "/var/luna-service2-dev".into())
}

fn drop_elevation(ids: &[&str]) -> usize {
    let mut n = 0;
    if let Ok(rd) = std::fs::read_dir(elevation_root()) {
        for d in rd.flatten() {
            if !d.path().is_dir() {
                continue;
            }
            if let Ok(files) = std::fs::read_dir(d.path()) {
                for f in files.flatten() {
                    let name = f.file_name().to_string_lossy().into_owned();
                    if ids.iter().any(|id| name.starts_with(id)) {
                        let _ = std::fs::remove_file(f.path());
                        n += 1;
                    }
                }
            }
        }
    }
    n
}

fn finish_uninstall() {
    if last_foreground() == NATIVE_ID {
        luna::call(&format!("{APPMGR}/launch"), json!({ "id": LG_HOME }));
    }
    luna::call(&format!("{APPMGR}/closeByAppId"), json!({ "id": NATIVE_ID }));
    let r = luna::call("luna://com.webos.appInstallService/dev/remove", json!({ "id": NATIVE_ID }));
    crate::log!("uninstall: remove package", if r["returnValue"] == json!(false) { r["errorText"].as_str().unwrap_or("").to_string() } else { "requested".into() });
    if r["returnValue"] == json!(false) {
        return;
    }
    let manifest = crate::service::app_dir().join("appinfo.json");
    let wait_ms: u64 = crate::util::env("HOMEPLUS_UNINSTALL_WAIT_MS").and_then(|s| s.parse().ok()).unwrap_or(15000);
    let poll_ms: u64 = crate::util::env("HOMEPLUS_UNINSTALL_POLL_MS").and_then(|s| s.parse().ok()).unwrap_or(250);
    let until = crate::util::now_ms() + wait_ms;
    while manifest.exists() && crate::util::now_ms() < until {
        crate::util::sleep_ms(poll_ms);
    }
    if !manifest.exists() {
        let left = drop_elevation(&[NATIVE_ID, OLD_ID]);
        if left > 0 {
            let _ = run("ls-control", &["scan-services"]);
            crate::log!("uninstall: cleaned up leftover elevation files:", json!(left));
        }
    }
}

pub fn uninstall() -> Res<Value> {
    let mut steps = Map::new();
    crate::default_home::remove()?;
    steps.insert("defaultHome".into(), json!(true));
    crate::service::UNINSTALLING.store(true, Ordering::SeqCst);
    clear_wake();
    STOPPED.store(true, Ordering::SeqCst);
    crate::home_chooser::stop();
    let _ = unmount_redirect();
    steps.insert("keyFilter".into(), match crate::keyfilter::remove() { Ok(()) => json!(true), Err(e) => json!(e) });
    let r = [initd(), boot_log(), PathBuf::from(format!("{}.1", boot_log().display())), boot_history().file.clone()]
        .iter()
        .map(|f| match std::fs::remove_file(f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        })
        .collect::<Result<Vec<_>, _>>();
    steps.insert("bootScript".into(), match r { Ok(_) => json!(true), Err(e) => json!(e) });
    match drop_inputhook_binds() {
        Ok(n) => {
            for (f, _) in key_scripts() {
                let _ = std::fs::remove_file(f);
            }
            steps.insert("inputhookBinds".into(), json!(n));
        }
        Err(e) => {
            steps.insert("inputhookBinds".into(), json!(e.message));
        }
    }
    steps.insert("settings".into(), match std::fs::remove_dir_all(crate::config::dir()) {
        Ok(()) => json!(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!(true),
        Err(e) => json!(e.to_string()),
    });
    steps.insert("elevationFiles".into(), json!(drop_elevation(&[OLD_ID])));
    crate::log!("uninstall:", Value::Object(steps.clone()));
    let delay: u64 = crate::util::env("HOMEPLUS_UNINSTALL_DELAY_MS").and_then(|s| s.parse().ok()).unwrap_or(800);
    std::thread::spawn(move || {
        crate::util::sleep_ms(delay);
        finish_uninstall();
    });
    Ok(Value::Object(steps))
}

// ---------------------------------------------------------------- the app in front, Home+ after an app quits

fn takeover(target: &str, why: &str) {
    if uninstalling() {
        return;
    }
    let go = with(|s| {
        if !s.takeover_landed && crate::util::now_ms() - s.last_takeover < 3000 {
            return false;
        }
        s.last_takeover = crate::util::now_ms();
        s.takeover_landed = false;
        true
    });
    if !go {
        return;
    }
    let r = luna::call(&format!("{APPMGR}/launch"), json!({ "id": target }));
    crate::log!(format!("home takeover{why} ->"), target, if r["returnValue"] == json!(false) { r["errorText"].as_str().unwrap_or("").to_string() } else { "ok".into() });
}

pub fn clear_wake() {
    WAKE_GEN.fetch_add(1, Ordering::SeqCst);
    with(|s| {
        s.wake_until = 0;
        s.wake_from_home = false;
        s.wake_pending = false;
        s.wake_direct = false;
        s.wake_input.clear();
        if s.wake_timer % 2 == 1 {
            s.wake_timer += 1; /* (an odd generation is a timer on its way: now none) */
        }
    });
}

fn is_hdmi(id: &str) -> bool {
    id.strip_prefix("com.webos.app.hdmi").map(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).unwrap_or(false)
}

fn wake_idle(id: &str) -> bool {
    id.is_empty() || id == LG_HOME || id == "com.webos.app.livetv" || is_hdmi(id)
}

/// webOS 4 fork: "Open Home+ at Startup" alone brings Home+ at power-on (upstream: with the default Home app too).
fn startup_on(c: &crate::config::Config) -> bool {
    b(c, "startupEnabled")
}

fn wake_fallback(id: &str, c: &crate::config::Config) -> bool {
    with(|s| {
        (s.wake_from_home && id == "com.webos.app.livetv")
            || (startup_on(c) && (id == LG_HOME || (s.wake_direct && wake_idle(id) && (!is_hdmi(id) || s.wake_input.is_empty() || id == s.wake_input))))
    })
}

fn maybe_home_after_wake(id: &str) {
    let (u, until, on) = with(|s| (uninstalling(), s.wake_until, s.tv_on));
    if u || until == 0 || !on {
        return;
    }
    if crate::util::now_ms() > until {
        return clear_wake();
    }
    let c = cfg();
    if is_hdmi(id) {
        let stop = with(|s| {
            if !s.wake_input.is_empty() && s.wake_input != id {
                return true;
            }
            s.wake_input = id.to_string();
            false
        });
        if stop {
            return clear_wake();
        }
    }
    let target = home_target(&c);
    if with(|s| s.wake_pending) && id != target && wake_idle(id) {
        return;
    }
    if id.is_empty() && !with(|s| s.wake_direct) {
        return;
    }
    if id == target || !wake_fallback(id, &c) || off_or_chooser(&c) {
        return clear_wake();
    }
    let t = with(|s| {
        if s.wake_timer % 2 == 1 && s.last_foreground == id {
            return None;
        }
        // an odd generation: a timer is pending
        s.wake_timer = if s.wake_timer % 2 == 1 { s.wake_timer + 2 } else { s.wake_timer + 1 };
        Some(s.wake_timer)
    });
    let Some(t) = t else { return };
    let id = id.to_string();
    std::thread::spawn(move || {
        crate::util::sleep_ms(650);
        let ok = with(|s| {
            if s.wake_timer != t {
                return false;
            }
            s.wake_timer += 1;
            s.wake_until != 0 && s.tv_on && s.last_foreground == id
        });
        if !ok {
            return;
        }
        let c = cfg();
        if !wake_fallback(&id, &c) || off_or_chooser(&c) {
            return clear_wake();
        }
        clear_wake();
        takeover(&home_target(&c), " (power on)");
    });
}

fn on_foreground(id: &str) {
    if uninstalling() {
        return;
    }
    maybe_home_after_wake(id);
    let changed = with(|s| {
        if id.is_empty() || id == s.last_foreground {
            return None;
        }
        let was = std::mem::replace(&mut s.last_foreground, id.to_string());
        if let Some(r) = s.resume_run.as_mut() {
            if r.1 == id {
                r.2 = true;
            } else if r.2 {
                s.resume_run = None;
            }
        }
        Some(was)
    });
    let Some(was) = changed else { return };
    crate::log!("foreground", if was.is_empty() { "-".to_string() } else { was }, "->", id);
    close_overlay();
    crate::service::last_used(|v| {
        v.retain(|(k, _)| k != id);
        v.push((id.to_string(), crate::util::now_ms() as f64));
    });
    crate::service::save_recents();
    let c = cfg();
    let target = home_target(&c);
    if id == target {
        with(|s| s.takeover_landed = true);
    }
    if b(&c, "defaultHomeEnabled") || off_or_chooser(&c) || !home_apps(&c).iter().any(|a| a == id) || with(|s| s.redirect_target.is_some()) {
        return;
    }
    takeover(&target, "");
}

fn on_no_foreground() {
    let left = with(|s| {
        if s.last_foreground.is_empty() {
            return None;
        }
        let l = std::mem::take(&mut s.last_foreground);
        s.emptied = (l.clone(), crate::util::now_ms());
        Some(l)
    });
    let Some(left) = left else { return };
    crate::log!("foreground", left, "-> (none)");
    maybe_home_after_wake("");
    check_home_after_quit();
}

fn check_home_after_quit() {
    if with(|s| s.emptied.0.clone()) == home_target(&cfg()) {
        home_after_quit();
    } else {
        std::thread::spawn(|| {
            crate::util::sleep_ms(QUIT_GRACE_MS);
            home_after_quit();
        });
    }
}

fn home_after_quit() {
    let c = cfg();
    let target = home_target(&c);
    let now = crate::util::now_ms();
    let go = with(|s| {
        let left = s.emptied.0.clone();
        if left.is_empty() || !s.last_foreground.is_empty() || now - s.emptied.1 > 900 || !(now.saturating_sub(*s.quit.get(&left).unwrap_or(&0)) < 3000) {
            return None;
        }
        if left == target && !s.tv_on {
            return None;
        }
        s.emptied.0.clear();
        if uninstalling() || left == target || home_apps(&c).contains(&left) || off_or_chooser(&c) || s.redirect_target.is_some() || !s.tv_on {
            return None;
        }
        if s.coming.iter().any(|(id, at)| *id != target && now - at < 10000) {
            return None;
        }
        Some(left)
    });
    if let Some(left) = go {
        takeover(&target, &format!(" ({left} quit)"));
    }
}

fn watch_life() {
    crate::stremio_server::check();
    luna::bus().subscribe(&format!("{APPMGR}/getAppLifeEvents"), &json!({ "subscribe": true }), Box::new(|p: Value| {
        let Some(id) = p["appId"].as_str().filter(|s| !s.is_empty()).map(str::to_string) else { return };
        let ev = p["event"].as_str().unwrap_or("").to_string();
        crate::stremio_server::on_life(&id, &ev);
        if ev == "close" || ev == "stop" {
            let check = with(|s| {
                s.quit.insert(id.clone(), crate::util::now_ms());
                s.emptied.0 == id
            });
            if check {
                std::thread::spawn(check_home_after_quit);
            }
        }
        if ev != "launch" && ev != "splash" {
            with(|s| s.coming.remove(&id));
            return;
        }
        with(|s| s.coming.insert(id.clone(), crate::util::now_ms()));
        if id == NATIVE_ID && last_foreground() != NATIVE_ID {
            emit("wake");
        }
    }));
}

const OFF_STATES: [&str; 3] = ["Active Standby", "Suspend", "Power Off"];

fn watch_power() {
    luna::bus().subscribe("luna://com.webos.service.tvpower/power/getPowerState", &json!({ "subscribe": true }), Box::new(|p: Value| {
        let Some(state) = p["state"].as_str().filter(|s| !s.is_empty()).map(str::to_string) else { return };
        let processing = crate::util::truthy(&p["processing"]);
        let target = home_target(&cfg());
        let (previous, now_on) = with(|s| {
            let was_on = s.tv_on;
            s.tv_on = state == "Active" && !processing;
            if was_on && !s.tv_on && !s.power_state.is_empty() {
                s.power_generation += 1;
            }
            let previous = s.power_state.clone();
            if state != "Active" || !processing {
                s.power_state = state.clone();
            }
            if OFF_STATES.contains(&state.as_str()) && !OFF_STATES.contains(&previous.as_str()) {
                s.home_before_standby = s.last_foreground == target || (s.last_foreground.is_empty() && s.emptied.0 == target && crate::util::now_ms() - s.emptied.1 < 2000);
            }
            (previous, s.tv_on)
        });
        if OFF_STATES.contains(&state.as_str()) && !OFF_STATES.contains(&previous.as_str()) {
            clear_wake();
        }
        if uninstalling() || !now_on || !OFF_STATES.contains(&previous.as_str()) {
            return;
        }
        crate::log!("power wake", previous, "-> Active");
        let from_home = with(|s| std::mem::replace(&mut s.home_before_standby, false));
        let c = cfg();
        if home_mode(&c) == "chooser" {
            return;
        }
        if !from_home && !startup_on(&c) {
            return;
        }
        let until = with(|s| {
            s.wake_from_home = from_home;
            s.wake_until = crate::util::now_ms() + 5000;
            s.wake_until
        });
        if startup_on(&c) {
            let generation = WAKE_GEN.load(Ordering::SeqCst);
            with(|s| {
                s.wake_pending = true;
                s.wake_input = if is_hdmi(&s.last_foreground) { s.last_foreground.clone() } else { String::new() };
            });
            std::thread::spawn(move || {
                let direct = crate::default_home::power_on_home();
                let go = with(|s| {
                    if WAKE_GEN.load(Ordering::SeqCst) != generation || s.wake_until == 0 || !s.tv_on {
                        return None;
                    }
                    s.wake_pending = false;
                    s.wake_direct = direct;
                    Some(s.last_foreground.clone())
                });
                if let Some(fg) = go {
                    if wake_fallback(&fg, &cfg()) {
                        maybe_home_after_wake(&fg);
                    }
                }
            });
        }
        std::thread::spawn(move || {
            crate::util::sleep_ms(100);
            let fg = with(|s| (s.wake_until == until).then(|| s.last_foreground.clone()));
            if let Some(fg) = fg {
                if wake_fallback(&fg, &cfg()) {
                    maybe_home_after_wake(&fg);
                }
            }
            crate::util::sleep_ms(4900);
            if with(|s| s.wake_until == until) {
                clear_wake();
            }
        });
    }));
}

fn watch_foreground() {
    luna::bus().subscribe(&format!("{APPMGR}/getForegroundAppInfo"), &json!({ "subscribe": true }), Box::new(|p: Value| {
        let info = p["foregroundAppInfo"].as_array();
        if p["appId"] == json!("") || info.map(|i| i.is_empty()).unwrap_or(false) {
            return on_no_foreground();
        }
        let id = p["appId"].as_str().filter(|s| !s.is_empty()).map(str::to_string).or_else(|| info.and_then(|i| i[0]["appId"].as_str().map(str::to_string))).unwrap_or_default();
        on_foreground(&id);
    }));
}

// ---------------------------------------------------------------- OK on a title: the run it belongs to

/// A new run: the title OK last asked to play, in this app.
pub fn new_resume_run(app: &str) -> u64 {
    let g = RESUME_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    with(|s| s.resume_run = Some((g, app.to_string(), false)));
    g
}

pub fn resume_wanted(run: u64) -> bool {
    with(|s| s.resume_run.as_ref().map(|r| r.0 == run).unwrap_or(false))
}

// ---------------------------------------------------------------- settings of the Home button

pub fn set_home_override(p: &Value) -> Res<Value> {
    if p["enabled"] == json!(false) || p["mode"].as_str().map(|m| m == "redirect" || m == "watch").unwrap_or(false) {
        crate::default_home::set_enabled(false)?;
    }
    if p["enabled"] == json!(false) {
        drop_home_bind()?;
    }
    let c = crate::config::update(|c| {
        if let Some(e) = p["enabled"].as_bool() {
            c.insert("homeOverride".into(), json!(e));
        }
        if let Some(a) = p["homeApps"].as_array() {
            c.insert("homeApps".into(), Value::Array(a.iter().map(|x| Value::from(x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string()))).collect()));
        }
        if let Some(t) = p["target"].as_str() {
            if t.is_empty() {
                c.remove("homeTarget");
            } else {
                c.insert("homeTarget".into(), Value::from(t));
            }
        }
        if let Some(m) = p["mode"].as_str().filter(|m| *m == "redirect" || *m == "watch") {
            c.insert("homeMode".into(), Value::from(m));
        }
        c.clone()
    })?;
    unmount_redirect()?;
    apply_home_mode()?;
    Ok(json!({
        "returnValue": true, "enabled": c.get("homeOverride") != Some(&json!(false)), "mode": home_mode(&c),
        "homeApps": c.get("homeApps").cloned().unwrap_or_else(|| json!(DEFAULT_HOME_APPS)),
        "target": c.get("homeTarget").cloned().unwrap_or_else(|| json!("auto")), "lastForeground": last_foreground()
    }))
}

/// What Settings' Remote page changes.
pub fn set_home(bd: &Value) -> Res<()> {
    let c0 = cfg();
    if bd["defaultHome"] == json!(true) && home_mode(&c0) == "chooser" {
        return Err(Fail::new("Home Chooser sets what the Home button opens"));
    }
    if bd["chooser"] == json!(true) {
        crate::home_chooser::request(NATIVE_ID)?;
    }
    if let Some(d) = bd["defaultHome"].as_bool() {
        crate::default_home::set_enabled(d)?;
        if !d {
            drop_home_bind()?;
            crate::config::update(|c| {
                c.insert("homeOverride".into(), json!(false));
            })?;
            apply_home_mode()?;
        }
    }
    if let Some(s) = bd["startupEnabled"].as_bool() {
        crate::config::update(|c| {
            c.insert("startupEnabled".into(), json!(s));
        })?;
    }
    if bd.get("mode").is_some() {
        crate::default_home::set_enabled(false)?;
    }
    if bd["settingsKey"].is_boolean() || bd["inputKey"].is_boolean() {
        let was = cfg();
        let (ws, wi) = (was.get("settingsKey").cloned(), was.get("inputKey").cloned());
        if let Some(on) = bd["settingsKey"].as_bool() {
            set_key_bind(SETTINGS_KEY, on)?;
        }
        if let Some(on) = bd["inputKey"].as_bool() {
            set_key_bind(INPUT_KEY, on)?;
        }
        if let Err(took) = apply_key_filter() {
            if !binds_dir().exists() {
                crate::config::update(|c| {
                    for (k, v) in [("settingsKey", ws), ("inputKey", wi)] {
                        match v {
                            Some(v) => {
                                c.insert(k.into(), v);
                            }
                            None => {
                                c.remove(k);
                            }
                        }
                    }
                })?;
                let _ = apply_key_filter();
                return Err(crate::problem!("the TV didn't take Home+'s key filter: %s", took));
            }
        }
    }
    let asked = crate::util::truthy(&bd["asked"]);
    if let Some(o) = bd["onboarded"].as_bool() {
        if bd.get("mode").is_none() && !asked {
            crate::config::update(|c| {
                c.insert("onboarded".into(), json!(o));
            })?;
        }
    }
    if bd.get("mode").is_some() || asked {
        let mode = bd["mode"].as_str().unwrap_or("").to_string();
        if mode == "off" {
            drop_home_bind()?;
        }
        crate::config::update(|c| {
            if let Some(o) = bd["onboarded"].as_bool() {
                c.insert("onboarded".into(), json!(o));
            }
            if mode == "redirect" || mode == "watch" {
                c.insert("homeMode".into(), Value::from(mode.clone()));
                c.insert("homeOverride".into(), json!(true));
            }
            if mode == "off" {
                c.insert("homeOverride".into(), json!(false));
            }
            if asked {
                c.insert("homeAsked".into(), json!(true));
            }
        })?;
        unmount_redirect()?;
        apply_home_mode()?;
    }
    Ok(())
}

pub fn home_state() -> Res<Value> {
    let c = cfg();
    let active = with(|s| s.redirect_target.is_some()) || crate::keyfilter::takes("home");
    let mode = if home_mode(&c) == "off" && active { "redirect".to_string() } else { home_mode(&c) };
    let mut st = json!({
        "mode": mode, "noFlashActive": active, "noFlashAvailable": !b(&c, "defaultHomeEnabled") && no_flash_available(),
        "settingsKey": key_state(SETTINGS_KEY), "inputKey": key_state(INPUT_KEY), "piccap": crate::ambient::piccap_dir().exists()
    });
    if let (Some(o), Some(d)) = (st.as_object_mut(), crate::default_home::status().as_object()) {
        for (k, v) in d {
            o.insert(k.clone(), v.clone());
        }
    }
    Ok(st)
}

/// Home Chooser came or went.
pub fn on_home_chooser(installed: bool) {
    if uninstalling() {
        return;
    }
    if installed {
        if let Err(e) = drop_home_bind() {
            crate::log!("Home Chooser: LG Input Hook binds:", e.message);
        }
        if b(&cfg(), "defaultHomeEnabled") {
            if let Err(e) = crate::default_home::set_enabled(false) {
                crate::log!("Home Chooser: default Home:", e.message);
            }
        }
    }
    if let Err(e) = apply_home_mode() {
        crate::log!("Home Chooser:", e.message);
    }
}

fn binds_retry_ms() -> u64 {
    crate::util::env("HOMEPLUS_BINDS_RETRY_MS").and_then(|s| s.parse().ok()).filter(|&n| n > 0).unwrap_or(60000)
}

/// LG Input Hook's binds: upgraded at start and whenever they change (looked at every half second; LG Input Hook
/// installed after the service started is looked for every minute).
fn watch_binds() {
    std::thread::spawn(|| {
        let stamp = || -> Option<(std::time::SystemTime, u64)> {
            let dir = binds_dir();
            let d = std::fs::metadata(&dir).ok()?;
            let f = std::fs::metadata(binds_file()).ok();
            Some((f.as_ref().and_then(|m| m.modified().ok()).unwrap_or(d.modified().ok()?), f.map(|m| m.len()).unwrap_or(0)))
        };
        let upgrade = || {
            if uninstalling() {
                return;
            }
            upgrade_binds();
            if let Err(e) = apply_key_filter() {
                crate::log!("key filter:", e);
            }
        };
        let mut last: Option<(std::time::SystemTime, u64)> = None;
        let mut watching = false;
        loop {
            if STOPPED.load(Ordering::SeqCst) || uninstalling() {
                return;
            }
            if !watching {
                if binds_dir().exists() {
                    watching = true;
                    last = stamp();
                    upgrade();
                } else {
                    crate::util::sleep_ms(binds_retry_ms());
                    continue;
                }
            }
            crate::util::sleep_ms(500);
            let now = stamp();
            if now != last {
                last = now;
                crate::util::sleep_ms(500);
                upgrade();
            }
        }
    });
}

pub fn start() {
    // the Home button's mode, once the service has settled in
    std::thread::spawn(|| {
        crate::util::sleep_ms(1500);
        if !STOPPED.load(Ordering::SeqCst) {
            if let Err(e) = apply_home_mode() {
                crate::log!("home mode error", e.message);
            }
        }
    });
    if is_root() {
        boot_history().start(crate::service::VERSION);
    }
    crate::default_home::recover();
    std::thread::spawn(|| {
        crate::util::sleep_ms(2000);
        if !STOPPED.load(Ordering::SeqCst) {
            install_boot_script();
        }
    });
    if is_root() {
        crate::reload_guard::start();
        crate::keyfilter::start();
        crate::home_chooser::start();
        watch_binds();
    } else {
        // (not root: Home Chooser is looked for when asked, as installed() does)
    }
    if !crate::net::preview() {
        std::thread::spawn(|| {
            crate::util::sleep_ms(20000);
            if !STOPPED.load(Ordering::SeqCst) {
                preload_overlay();
            }
        });
    }
    watch_life();
    watch_power();
    watch_foreground();
}

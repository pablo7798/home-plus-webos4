//! config.json: outside the app folder, so reinstalling Home+ keeps you signed in. `HOMEPLUS_CONFIG_DIR`: tests
//! and the preview keep theirs elsewhere. Written whole or not at all, root's only.

use serde_json::{Map, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub type Config = Map<String, Value>;

static PATH: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
/// One writer at a time: the JS service ran on one thread, so a read-change-write never raced another.
pub static LOCK: Mutex<()> = Mutex::new(());

fn dirs() -> Vec<PathBuf> {
    let mut d = vec![];
    if let Some(c) = crate::util::env("HOMEPLUS_CONFIG_DIR") {
        d.push(PathBuf::from(c));
    }
    d.push("/var/lib/homeplus".into());
    if let Ok(exe) = std::env::current_exe() {
        if let Some(p) = exe.parent() {
            d.push(p.join("data"));
        }
    }
    d
}

fn writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".homeplus-w-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

pub fn path() -> PathBuf {
    let m = PATH.get_or_init(|| Mutex::new(None));
    let mut p = m.lock().unwrap();
    if let Some(x) = &*p {
        return x.clone();
    }
    for d in dirs() {
        if writable(&d) {
            let f = d.join("config.json");
            *p = Some(f.clone());
            return f;
        }
    }
    // no writable folder: reads find nothing, writes fail
    PathBuf::from("/var/lib/homeplus/config.json")
}

pub fn dir() -> PathBuf {
    path().parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/var/lib/homeplus"))
}

pub fn read() -> Config {
    std::fs::read_to_string(path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| if let Value::Object(m) = v { Some(m) } else { None })
        .unwrap_or_default()
}

/// Written whole or not at all: beside it, flushed, then in its place. `mode`: the new file's.
pub fn write_file_atomic(p: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    let beside = PathBuf::from(format!("{}.{}.tmp", p.display(), std::process::id()));
    let r = (|| -> std::io::Result<()> {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(mode);
        }
        #[cfg(not(unix))]
        let _ = mode;
        let mut f = o.open(&beside)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&beside, p)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    r
}

/// As JS `JSON.stringify(v, null, 2)`.
pub fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| "{}".into())
}

pub fn write(cfg: &Config) -> std::io::Result<()> {
    write_file_atomic(&path(), pretty(&Value::Object(cfg.clone())).as_bytes(), 0o600)
}

/// Reads, changes and writes config.json, one change at a time.
pub fn update<T>(f: impl FnOnce(&mut Config) -> T) -> std::io::Result<T> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut c = read();
    let out = f(&mut c);
    write(&c)?;
    Ok(out)
}

// ---------------------------------------------------------------- small readers

pub fn get_bool(c: &Config, k: &str) -> bool {
    c.get(k).and_then(Value::as_bool) == Some(true)
}

pub fn get_str<'a>(c: &'a Config, k: &str) -> Option<&'a str> {
    c.get(k).and_then(Value::as_str)
}

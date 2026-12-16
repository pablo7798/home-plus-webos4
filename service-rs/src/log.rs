//! The service's log: `/tmp/homeplus-service.log` (`HOMEPLUS_LOG`), the start-up before's kept as `.1`, emptied
//! once past 256 KB. Lines are `<ISO time> <parts...>`, strings as they are and anything else as JSON.

use serde_json::Value;
use std::sync::{Mutex, OnceLock};

static PATH: OnceLock<String> = OnceLock::new();
static LOCK: Mutex<()> = Mutex::new(());

pub fn path() -> &'static str {
    PATH.get_or_init(|| std::env::var("HOMEPLUS_LOG").unwrap_or_else(|_| "/tmp/homeplus-service.log".into()))
}

/// At start: the last start-up's log becomes `.1`, and this one starts empty.
pub fn start() {
    let p = path();
    if let Ok(old) = crate::tmp::read(p) {
        let _ = crate::tmp::write(&format!("{p}.1"), old.as_bytes());
    }
    let _ = crate::tmp::write(p, b"");
}

pub fn now_iso() -> String {
    crate::util::iso_time(std::time::SystemTime::now())
}

pub fn line(parts: &[Value]) {
    let text: Vec<String> = parts
        .iter()
        .map(|p| match p {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .collect();
    let l = format!("{} {}\n", now_iso(), text.join(" "));
    let _g = LOCK.lock();
    let _ = crate::tmp::append(path(), l.as_bytes(), 256 * 1024);
}

/// Plain strings.
pub fn log(parts: &[&str]) {
    line(&parts.iter().map(|s| Value::String((*s).to_string())).collect::<Vec<_>>())
}

/// `log!("a", value, ...)`: each part a string or anything serde_json can turn into a value.
#[macro_export]
macro_rules! log {
    ($($p:expr),+ $(,)?) => {
        $crate::log::line(&[$($crate::log::part($p)),+])
    };
}

pub trait Part {
    fn part(self) -> Value;
}
impl Part for &str {
    fn part(self) -> Value { Value::String(self.to_string()) }
}
impl Part for String {
    fn part(self) -> Value { Value::String(self) }
}
impl Part for &String {
    fn part(self) -> Value { Value::String(self.clone()) }
}
impl Part for Value {
    fn part(self) -> Value { self }
}
impl Part for &Value {
    fn part(self) -> Value { self.clone() }
}
pub fn part(p: impl Part) -> Value {
    p.part()
}

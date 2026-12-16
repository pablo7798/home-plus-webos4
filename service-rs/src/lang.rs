//! Home+'s texts in another language (`service/lang.js`). The English text is the key: `tr("Home Button")` gives
//! that text in the language in use, or the English itself. A language is one file, `<tag>.json`:
//! `{"name", "status", "tmdb", "strings": {English: translation}}`, read as somebody else's text: none over
//! 512 KB, and no entry that's empty, over 2,000 bytes, or whose placeholders aren't its English's.

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock, RwLock};
use unicode_normalization::UnicodeNormalization;

pub const MAX_FILE: u64 = 512 * 1024;
pub const MAX_TEXT: usize = 2000;
const MAX_SPECS: usize = 8;

struct Current {
    strings: Option<HashMap<String, String>>,
    tag: String,
    asks: String,
}

fn current() -> &'static RwLock<Current> {
    static C: OnceLock<RwLock<Current>> = OnceLock::new();
    C.get_or_init(|| RwLock::new(Current { strings: None, tag: "en".into(), asks: "en-US".into() }))
}

/// "de", "pt-BR", "zh-Hans": a file's name, and no path.
pub fn is_tag(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 2 || b.len() > 15 || !b[0].is_ascii_alphabetic() || !b[1].is_ascii_alphabetic() {
        return false;
    }
    if b.len() == 2 {
        return true;
    }
    b[2..].iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-') && b[b.len() - 1].is_ascii_alphanumeric()
}

fn is_tmdb(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 5 && b[0].is_ascii_lowercase() && b[1].is_ascii_lowercase() && b[2] == b'-' && b[3].is_ascii_uppercase() && b[4].is_ascii_uppercase()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub numbered: bool,
    pub num: usize,
    pub spec: String,
}

/// A format's conversions, in order; None if it has a "%" that starts none ("%%" is a percent sign), or more than
/// any text of Home+'s.
pub fn specs(text: &str) -> Option<Vec<Spec>> {
    let b: Vec<char> = text.chars().collect();
    let mut list = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] != '%' {
            i += 1;
            continue;
        }
        if b.get(i + 1) == Some(&'%') {
            i += 2;
            continue;
        }
        // %(?:(\d+)\$)?([-+ #0-9.hlzjtL]{0,10})([diouxXeEfgGcs])
        let mut j = i + 1;
        let mut num: Option<String> = None;
        let mut k = j;
        while k < b.len() && b[k].is_ascii_digit() {
            k += 1;
        }
        if k > j && b.get(k) == Some(&'$') {
            num = Some(b[j..k].iter().collect());
            j = k + 1;
        }
        let flags_start = j;
        while j < b.len() && j - flags_start < 10 && "-+ #0123456789.hlzjtL".contains(b[j]) {
            j += 1;
        }
        // the flags are greedy up to 10; a conversion must follow (no backtracking needed: none of the
        // conversion letters is a flag)
        let Some(&conv) = b.get(j) else { return None };
        if !"diouxXeEfgGcs".contains(conv) || list.len() == MAX_SPECS {
            return None;
        }
        let flags: String = b[flags_start..j].iter().collect();
        list.push(Spec {
            numbered: num.is_some(),
            num: num.map(|n| n.parse::<usize>().unwrap_or(usize::MAX).min(MAX_SPECS + 1)).unwrap_or(0),
            spec: format!("{flags}{conv}"),
        });
        i = j + 1;
    }
    Some(list)
}

/// True if a translation may stand in for its English as a printf format.
pub fn same_format(english: &str, translation: &str) -> bool {
    let (Some(a), Some(b)) = (specs(english), specs(translation)) else { return false };
    if a.iter().any(|s| s.numbered) {
        return false;
    }
    let numbered = b.iter().filter(|s| s.numbered).count();
    if numbered == 0 {
        return a.len() == b.len() && a.iter().zip(&b).all(|(x, y)| x.spec == y.spec);
    }
    if numbered != b.len() {
        return false;
    }
    let mut used = vec![false; a.len()];
    for s in &b {
        if s.num < 1 || s.num > a.len() || s.spec != a[s.num - 1].spec {
            return false;
        }
        used[s.num - 1] = true;
    }
    used.iter().all(|&u| u)
}

#[derive(Debug, Clone)]
pub struct Language {
    pub tag: String,
    pub name: String,
    pub status: String,
    pub tmdb: String,
    pub strings: HashMap<String, String>,
    pub dropped: Vec<(String, String)>,
}

impl Language {
    pub fn summary(&self) -> Value {
        json!({ "tag": self.tag, "name": self.name, "status": self.status, "tmdb": self.tmdb })
    }
}

/// Reads a language's file. Errors for a file that can't be used at all.
pub fn read(file: &Path) -> Result<Language, String> {
    let name = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if !is_tag(&name) {
        return Err(format!("{name} isn't a language's tag"));
    }
    let meta = std::fs::metadata(file).map_err(|e| e.to_string())?;
    if meta.len() > MAX_FILE {
        return Err(format!("{name}.json is over {MAX_FILE} bytes"));
    }
    let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
    let data: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let Some(strings) = data.get("strings").and_then(Value::as_object) else {
        return Err(format!("{name}.json has no \"strings\""));
    };
    if !data.is_object() {
        return Err(format!("{name}.json has no \"strings\""));
    }
    let mut taken = HashMap::new();
    let mut dropped = vec![];
    for (english, text) in strings {
        let why = if english.is_empty() {
            "no English text".to_string()
        } else if !text.is_string() {
            "not a text".to_string()
        } else {
            let t = text.as_str().unwrap();
            if t.is_empty() {
                "empty".into()
            } else if t.len() > MAX_TEXT {
                format!("over {MAX_TEXT} bytes")
            } else if !same_format(english, t) {
                "its placeholders aren't the English text's".into()
            } else {
                String::new()
            }
        };
        if why.is_empty() {
            taken.insert(english.clone(), text.as_str().unwrap().to_string());
        } else {
            dropped.push((english.clone(), why));
        }
    }
    Ok(Language {
        tag: name.clone(),
        name: data.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(&name).to_string(),
        status: if data.get("status").and_then(Value::as_str) == Some("checked") { "checked" } else { "draft" }.into(),
        tmdb: data.get("tmdb").and_then(Value::as_str).filter(|s| is_tmdb(s)).unwrap_or("en-US").to_string(),
        strings: taken,
        dropped,
    })
}

/// Uses a language: its tag, with the folder its file is in; "" or "en" for English. False if its file can't be
/// used, and then it's English.
pub fn use_language(wanted: &str, dir: &Path) -> bool {
    let mut c = current().write().unwrap();
    c.strings = None;
    c.tag = "en".into();
    c.asks = "en-US".into();
    if wanted.is_empty() || wanted == "en" {
        return true;
    }
    if !is_tag(wanted) {
        return false;
    }
    match read(&dir.join(format!("{wanted}.json"))) {
        Ok(l) => {
            c.strings = Some(l.strings);
            c.tag = l.tag;
            c.asks = l.tmdb;
            true
        }
        Err(_) => false,
    }
}

pub fn english() -> Value {
    json!({ "tag": "en", "name": "English", "status": "checked", "tmdb": "en-US" })
}

/// The languages Home+ has: English, and each file in a folder that can be used, by their own names. A file is
/// read again only when it has changed.
pub fn languages(dir: &Path) -> Vec<Value> {
    static LISTED: OnceLock<Mutex<HashMap<String, (String, Value)>>> = OnceLock::new();
    let listed = LISTED.get_or_init(Default::default);
    let mut files: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|f| f.ends_with(".json") && f != "en.json")
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let mut list = vec![english()];
    let mut l = listed.lock().unwrap();
    for name in files {
        let file = dir.join(&name);
        let key = file.to_string_lossy().into_owned();
        let Ok(meta) = std::fs::metadata(&file) else {
            l.remove(&key);
            continue;
        };
        let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
        let stamp = format!("{mtime}:{}", meta.len());
        if l.get(&key).map(|(s, _)| s != &stamp).unwrap_or(true) {
            match read(&file) {
                Ok(lang) => {
                    l.insert(key.clone(), (stamp, lang.summary()));
                }
                Err(_) => {
                    l.remove(&key);
                    continue;
                }
            }
        }
        list.push(l[&key].1.clone());
    }
    let plain = |v: &Value| -> String {
        v["name"].as_str().unwrap_or("").nfd().filter(|c| !('\u{300}'..='\u{36f}').contains(c)).collect::<String>().to_lowercase()
    };
    list.sort_by(|a, b| {
        let (pa, pb) = (plain(a), plain(b));
        pa.cmp(&pb).then_with(|| a["tag"].as_str().unwrap_or("").cmp(b["tag"].as_str().unwrap_or("")))
    });
    list
}

fn tag_of(l: &Value) -> String {
    l["tag"].as_str().unwrap_or("").to_lowercase()
}

/// The language the TV's menu language goes with, of those listed. None if Home+ doesn't have it.
pub fn for_tv(tv: Option<&str>, list: &[Value]) -> Option<Value> {
    let tv = tv?;
    let lower = tv.to_lowercase();
    let parts: Vec<&str> = lower.split(['-', '_']).filter(|p| !p.is_empty()).collect();
    let language = *parts.first()?;
    let rest = &parts[1..];
    if let Some(w) = list.iter().find(|l| tag_of(l) == parts.join("-")) {
        return Some(w.clone());
    }
    if language == "zh" {
        let traditional = rest.contains(&"hant") || (!rest.contains(&"hans") && rest.iter().any(|p| *p == "tw" || *p == "hk" || *p == "mo"));
        let want = if traditional { "zh-hant" } else { "zh-hans" };
        return list.iter().find(|l| tag_of(l) == want).cloned();
    }
    let same: Vec<&Value> = list.iter().filter(|l| tag_of(l).split('-').next() == Some(language)).collect();
    same.iter()
        .find(|l| tag_of(l) == language)
        .or_else(|| same.iter().find(|l| tag_of(l).split('-').nth(1).map(|r| rest.contains(&r)).unwrap_or(false)))
        .or_else(|| same.first())
        .map(|v| (*v).clone())
}

/// The language to use, "en" for English.
pub fn choose(picked: Option<&str>, tv: Option<&str>, list: &[Value]) -> String {
    if let Some(p) = picked {
        if p == "en" || list.iter().any(|l| l["tag"].as_str() == Some(p)) {
            return p.to_string();
        }
    }
    match for_tv(tv, list) {
        Some(f) if f["status"] == "checked" => f["tag"].as_str().unwrap_or("en").to_string(),
        _ => "en".into(),
    }
}

/// The draft language the TV's menu language goes with, offered once while Automatic is on.
pub fn offer(picked: Option<&str>, tv: Option<&str>, list: &[Value], offered: bool) -> Option<Value> {
    if offered || picked.map(|p| !p.is_empty() && p != "auto").unwrap_or(false) {
        return None;
    }
    for_tv(tv, list).filter(|f| f["status"] == "draft")
}

/// The text in the language in use, else the one given.
pub fn tr(english: &str) -> String {
    let c = current().read().unwrap();
    c.strings.as_ref().and_then(|s| s.get(english)).cloned().unwrap_or_else(|| english.to_string())
}

/// With arguments that fill its placeholders ("%s", "%d", or numbered, "%2$s").
pub fn tr_args(english: &str, args: &[String]) -> String {
    let text = tr(english);
    if args.is_empty() { text } else { fill(&text, args) }
}

/// `%%` is a percent sign; `%s`/`%d` the next argument; `%2$s` the second.
pub fn fill(text: &str, args: &[String]) -> String {
    let b: Vec<char> = text.chars().collect();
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
            if k > i + 1 && b.get(k) == Some(&'$') && matches!(b.get(k + 1), Some('s') | Some('d')) {
                let n: usize = b[i + 1..k].iter().collect::<String>().parse().unwrap_or(0);
                out.push_str(args.get(n.wrapping_sub(1)).map(String::as_str).unwrap_or("undefined"));
                i = k + 2;
                continue;
            }
            if matches!(b.get(i + 1), Some('s') | Some('d')) {
                out.push_str(args.get(next).map(String::as_str).unwrap_or("undefined"));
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

/// `tr!("...", a, b)`.
#[macro_export]
macro_rules! tr {
    ($english:expr) => { $crate::lang::tr($english) };
    ($english:expr, $($a:expr),+ $(,)?) => { $crate::lang::tr_args($english, &[$(($a).to_string()),+]) };
}

pub fn tag() -> String {
    current().read().unwrap().tag.clone()
}

pub fn tmdb() -> String {
    current().read().unwrap().asks.clone()
}

/// Those of the texts given that the language in use has; None when it's English.
pub fn words(texts: &[String]) -> Option<Map<String, Value>> {
    let c = current().read().unwrap();
    let s = c.strings.as_ref()?;
    let mut out = Map::new();
    for e in texts {
        if let Some(t) = s.get(e) {
            out.insert(e.clone(), Value::String(t.clone()));
        }
    }
    Some(out)
}

// ---------------------------------------------------------------- the texts a source asks for

/// The source text of a call's first argument, without what's inside brackets of its own.
fn first_argument(src: &[char], from: usize) -> String {
    let mut depth: i32 = 0;
    let mut out = String::new();
    let mut i = from;
    while i < src.len() {
        let c = src[i];
        if c == '"' || c == '\'' || c == '`' {
            let start = i;
            i += 1;
            while i < src.len() && src[i] != c {
                if src[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            if depth == 0 {
                out.extend(&src[start..(i + 1).min(src.len())]);
            }
        } else if c == '(' || c == '[' || c == '{' {
            depth += 1;
        } else if c == ')' || c == ']' || c == '}' {
            if depth == 0 {
                break;
            }
            depth -= 1;
        } else if c == ',' && depth == 0 {
            break;
        } else if depth == 0 {
            out.push(c);
        }
        i += 1;
    }
    out
}

fn unescape(lit: &str) -> String {
    let b: Vec<char> = lit.chars().collect();
    let inner = &b[1..b.len().saturating_sub(1)];
    let mut out = String::new();
    let mut i = 0;
    while i < inner.len() {
        if inner[i] == '\\' && i + 1 < inner.len() {
            let c = inner[i + 1];
            if c == 'u' && i + 5 < inner.len() + 0 && inner[i + 2..i + 6].iter().all(|h| h.is_ascii_hexdigit()) {
                let h: String = inner[i + 2..i + 6].iter().collect();
                if let Some(ch) = char::from_u32(u32::from_str_radix(&h, 16).unwrap_or(0)) {
                    out.push(ch);
                }
                i += 6;
                continue;
            }
            if c == 'x' && i + 3 < inner.len() + 0 && inner[i + 2..i + 4].iter().all(|h| h.is_ascii_hexdigit()) {
                let h: String = inner[i + 2..i + 4].iter().collect();
                out.push(char::from_u32(u32::from_str_radix(&h, 16).unwrap_or(0)).unwrap_or('?'));
                i += 4;
                continue;
            }
            out.push(match c { 'n' => '\n', 't' => '\t', other => other });
            i += 2;
            continue;
        }
        out.push(inner[i]);
        i += 1;
    }
    out
}

/// The string literals in a piece of JavaScript or QML; literals joined by nothing but "+" are one text.
fn literals(source: &str) -> Vec<String> {
    let lit = r#""(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'"#;
    let re = regex_lite::Regex::new(lit).unwrap();
    let found: Vec<String> = re.find_iter(source).map(|m| unescape(m.as_str())).collect();
    let joined = regex_lite::Regex::new(&format!(r"^\s*(?:{lit})(?:\s*\+\s*(?:{lit}))*\s*$")).unwrap().is_match(source);
    if joined { vec![found.concat()] } else { found }
}

fn closing(src: &[char], from: usize) -> Option<usize> {
    let open = src[from];
    let mut set = false;
    let mut i = from + 1;
    while i < src.len() {
        let c = src[i];
        if c == '\\' {
            i += 1;
        } else if c == '\n' && open != '`' {
            return None;
        } else if open == '/' && (c == '[' || c == ']') {
            set = c == '[';
        } else if c == open && !set {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn regex_starts(before: &str) -> bool {
    let tail: String = before.chars().rev().take(24).collect::<Vec<_>>().into_iter().rev().collect();
    let tail = tail.trim_end();
    if tail.is_empty() {
        return true;
    }
    if "(,=:[!&|?{};+-*%<>~^".contains(tail.chars().last().unwrap()) {
        return true;
    }
    for w in ["return", "typeof", "case", "in", "of", "void", "delete", "throw"] {
        if let Some(head) = tail.strip_suffix(w) {
            let prev = head.chars().last();
            if prev.map(|c| !(c.is_alphanumeric() || c == '_' || c == '$' || c == '.')).unwrap_or(true) {
                return true;
            }
        }
    }
    false
}

fn uncommented(source: &str) -> Vec<char> {
    let s: Vec<char> = source.chars().collect();
    let mut out: Vec<char> = vec![];
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        let next = s.get(i + 1).copied();
        if c == '/' && next == Some('/') {
            let end = s[i..].iter().position(|&x| x == '\n').map(|p| p + i).unwrap_or(s.len());
            i = end;
            continue;
        } else if c == '/' && next == Some('*') {
            let mut end = None;
            let mut k = i + 2;
            while k + 1 < s.len() {
                if s[k] == '*' && s[k + 1] == '/' {
                    end = Some(k);
                    break;
                }
                k += 1;
            }
            i = end.map(|e| e + 2).unwrap_or(s.len());
            out.push(' ');
            continue;
        } else if c == '"' || c == '\'' || c == '`' || (c == '/' && regex_starts(&out.iter().collect::<String>())) {
            match closing(&s, i) {
                Some(end) => {
                    out.extend(&s[i..=end]);
                    i = end + 1;
                }
                None => {
                    out.push(c);
                    i += 1;
                }
            }
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// The texts a JavaScript or QML source asks for by name: every literal in the first argument of a call to one
/// of these functions.
pub fn texts_in(source: &str, functions: &[&str]) -> Vec<String> {
    let src = uncommented(source);
    let text: String = src.iter().collect();
    let re = regex_lite::Regex::new(&format!(r"(?:^|[^\w$])(?:{})\(", functions.join("|"))).unwrap();
    let mut found: Vec<String> = vec![];
    // char positions: map the byte offset of each match's end to a char index
    for m in re.find_iter(&text) {
        let ci = text[..m.end()].chars().count();
        for t in literals(&first_argument(&src, ci)) {
            if !found.contains(&t) {
                found.push(t);
            }
        }
    }
    found
}

/// The overlay's own texts: what its QML looks up with tr().
pub fn qml_texts(dir: &Path) -> Vec<String> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().map(|x| x == "qml").unwrap_or(false)).collect())
        .unwrap_or_default();
    files.sort();
    let mut found: Vec<String> = vec![];
    for f in files {
        if let Ok(src) = std::fs::read_to_string(&f) {
            for t in texts_in(&src, &["tr"]) {
                if !found.contains(&t) {
                    found.push(t);
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formats() {
        assert!(same_format("%s of %s", "%2$s de %1$s"));
        assert!(!same_format("%s", "%d"));
        assert_eq!(fill("%2$s, %1$s %%", &["a".into(), "b".into()]), "b, a %");
        assert!(is_tag("pt-BR") && is_tag("zh-Hans") && !is_tag("../x"));
    }
}

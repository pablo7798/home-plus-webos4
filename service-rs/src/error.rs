//! Errors. `Fail` is the service's one error type: an English message for the log, and, for one made with
//! `problem!`, the English format and its arguments, so `shown()` can say it in the language in use (`lang.js`'s
//! `problem()` / `shown()`).

use std::fmt;

#[derive(Debug, Clone)]
pub struct Fail {
    pub message: String,
    pub english: Option<String>,
    pub args: Vec<String>,
    /// an error code where one matters to a caller (ENOENT, ...)
    pub code: Option<String>,
}

impl Fail {
    pub fn new(message: impl Into<String>) -> Fail {
        Fail { message: message.into(), english: None, args: vec![], code: None }
    }
    pub fn problem(english: &str, args: Vec<String>) -> Fail {
        let message = if args.is_empty() { english.to_string() } else { crate::lang::fill(english, &args) };
        Fail { message, english: Some(english.to_string()), args, code: None }
    }
    pub fn with_code(mut self, code: &str) -> Fail {
        self.code = Some(code.to_string());
        self
    }
    /// What the screen says of it: a problem's text in the language in use; any other message looked up as it is.
    pub fn shown(&self) -> String {
        match &self.english {
            Some(e) => crate::lang::tr_args(e, &self.args),
            None => crate::lang::tr(&self.message),
        }
    }
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Fail {}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Fail {
        let code = match e.kind() {
            std::io::ErrorKind::NotFound => Some("ENOENT"),
            std::io::ErrorKind::PermissionDenied => Some("EACCES"),
            std::io::ErrorKind::AlreadyExists => Some("EEXIST"),
            _ => None,
        };
        let mut f = Fail::new(e.to_string());
        f.code = code.map(str::to_string);
        f
    }
}

impl From<String> for Fail {
    fn from(s: String) -> Fail {
        Fail::new(s)
    }
}

impl From<&str> for Fail {
    fn from(s: &str) -> Fail {
        Fail::new(s)
    }
}

impl From<serde_json::Error> for Fail {
    fn from(e: serde_json::Error) -> Fail {
        Fail::new(e.to_string())
    }
}

pub type Res<T> = Result<T, Fail>;

/// `problem!("%s can’t be deleted", title)`: an error the screen will say, translated.
#[macro_export]
macro_rules! problem {
    ($english:expr) => { $crate::error::Fail::problem($english, vec![]) };
    ($english:expr, $($a:expr),+ $(,)?) => { $crate::error::Fail::problem($english, vec![$(($a).to_string()),+]) };
}

/// `fail!("...")`: a plain error (`new Error(...)`), its message looked up as it is when shown.
#[macro_export]
macro_rules! fail {
    ($($t:tt)*) => { $crate::error::Fail::new(format!($($t)*)) };
}

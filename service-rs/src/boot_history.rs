//! Home+'s start-ups, kept across restarts of the TV (`service/boot-history.js`): one line when the boot script
//! starts and one when it's done (init.d/50-homeplus writes those), and one when the service starts, in
//! homeplus-boots.log: "<UTC time> boot <boot id> up <seconds>s: <what>", the last few hundred.

use std::io::Write;
use std::path::PathBuf;

pub struct BootHistory {
    pub file: PathBuf,
    pub script_file: Option<PathBuf>,
    pub boot_id_file: PathBuf,
    pub uptime_file: PathBuf,
    pub keep: usize,
    pub grace_s: u64,
}

fn read(f: &PathBuf) -> Option<String> {
    std::fs::read_to_string(f).ok()
}

impl BootHistory {
    pub fn new(file: PathBuf, script_file: Option<PathBuf>) -> BootHistory {
        BootHistory {
            file,
            script_file,
            boot_id_file: crate::util::env("HOMEPLUS_BOOT_ID_FILE").map(PathBuf::from).unwrap_or_else(|| "/proc/sys/kernel/random/boot_id".into()),
            uptime_file: crate::util::env("HOMEPLUS_UPTIME_FILE").map(PathBuf::from).unwrap_or_else(|| "/proc/uptime".into()),
            keep: 400,
            grace_s: 180,
        }
    }

    fn boot_id(&self) -> String {
        let s: String = read(&self.boot_id_file).unwrap_or_default().trim().chars().take(8).collect();
        if s.is_empty() { "?".into() } else { s }
    }

    fn uptime(&self) -> Option<u64> {
        let s = read(&self.uptime_file)?;
        let f: f64 = s.split_whitespace().next()?.parse().ok()?;
        f.is_finite().then(|| f.floor() as u64)
    }

    fn lines(&self) -> Vec<String> {
        read(&self.file).unwrap_or_default().split('\n').filter(|l| !l.is_empty()).map(str::to_string).collect()
    }

    pub fn note(&self, what: &str) {
        let up = self.uptime();
        let iso = crate::util::iso_time(std::time::SystemTime::now());
        let at = format!("{}Z", &iso[..iso.len() - 5]);
        let line = format!("{at} boot {} up {}s: {what}\n", self.boot_id(), up.map(|u| u.to_string()).unwrap_or_else(|| "?".into()));
        let r = (|| -> std::io::Result<()> {
            std::fs::OpenOptions::new().create(true).append(true).open(&self.file)?.write_all(line.as_bytes())?;
            let all = self.lines();
            if all.len() > self.keep + self.keep / 4 {
                let text = all[all.len() - self.keep..].join("\n") + "\n";
                crate::config::write_file_atomic(&self.file, text.as_bytes(), 0o644)?;
            }
            Ok(())
        })();
        if let Err(e) = r {
            crate::log!("start-up history:", e.to_string());
        }
    }

    /// Whether the boot script started in this start-up of the TV: Some(true/false), or None when that can't be told.
    pub fn boot_script_ran(&self) -> Option<bool> {
        let id = format!(" boot {} ", self.boot_id());
        let started: Vec<String> = self.lines().into_iter().filter(|l| l.ends_with(" boot script started")).collect();
        if started.iter().any(|l| l.find(&id).map(|i| i > 0).unwrap_or(false)) {
            return Some(true);
        }
        if started.is_empty() {
            return None;
        }
        let up = self.uptime();
        let written = self.script_file.as_ref().and_then(|f| std::fs::metadata(f).ok()).and_then(|m| ctime_ms(&m));
        if let (Some(w), Some(up)) = (written, up) {
            if w > crate::util::now_ms() as f64 - up as f64 * 1000.0 {
                return None;
            }
        }
        Some(false)
    }

    pub fn start(&'static self, version: &str) {
        let up = self.uptime();
        let known = up.is_some() && self.boot_id() != "?";
        let ran = !known || self.boot_script_ran() != Some(false);
        self.note(&format!("service {version} started{}", if ran { "" } else { " with no boot script in this start-up yet" }));
        if ran {
            return;
        }
        let check = move || {
            if self.boot_script_ran() != Some(false) {
                return;
            }
            let why = "Home+'s boot script didn't run in this start-up: Homebrew Channel skips its init.d after a start-up that didn't finish (its failsafe mode)";
            crate::log::log(&[why]);
            self.note(why);
        };
        let up = up.unwrap_or(0);
        if up >= self.grace_s {
            return check();
        }
        let wait = (self.grace_s - up) * 1000;
        std::thread::spawn(move || {
            crate::util::sleep_ms(wait);
            check();
        });
    }
}

#[cfg(unix)]
fn ctime_ms(m: &std::fs::Metadata) -> Option<f64> {
    use std::os::unix::fs::MetadataExt;
    Some(m.ctime() as f64 * 1000.0 + m.ctime_nsec() as f64 / 1e6)
}
#[cfg(not(unix))]
fn ctime_ms(m: &std::fs::Metadata) -> Option<f64> {
    m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64() * 1000.0)
}

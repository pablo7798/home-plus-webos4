//! The service's own files in /tmp (its log, Recents, PicCap's pause mark), where any program on the TV can make
//! files (`service/tmp.js`): opened without following a link or waiting on a FIFO, and used only if they're
//! regular files of the user the service runs as; one that's to be written but isn't is removed and made anew.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, Write};

#[cfg(unix)]
fn open(file: &str, write: bool, append: bool, create: bool) -> io::Result<File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    let attempt = |excl: bool| -> io::Result<File> {
        let mut o = OpenOptions::new();
        o.read(!write).write(write).append(append);
        if create {
            if excl { o.create_new(true); } else { o.create(true); }
        }
        o.mode(0o600).custom_flags(libc_flags::O_NOFOLLOW | libc_flags::O_NONBLOCK);
        o.open(file)
    };
    let fd = match attempt(false) {
        Ok(f) => Some(f),
        Err(e) => {
            let code = e.raw_os_error();
            // ELOOP: a link; ENXIO: a FIFO nobody reads, or a socket
            if !(create && (code == Some(libc_flags::ELOOP) || code == Some(libc_flags::ENXIO))) {
                return Err(e);
            }
            None
        }
    };
    let me = unsafe { geteuid() };
    if let Some(f) = fd {
        let m = f.metadata()?;
        if m.is_file() && m.uid() == me {
            if create {
                let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
            }
            return Ok(f);
        }
        drop(f);
    }
    if !create {
        return Err(io::Error::new(io::ErrorKind::Other, format!("{file} isn't the service's own file")));
    }
    match std::fs::remove_file(file) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    attempt(true)
}

#[cfg(unix)]
extern "C" {
    fn geteuid() -> u32;
}

#[cfg(unix)]
mod libc_flags {
    // Linux: O_NOFOLLOW is 0100000 on ARM, 0400000 on x86 (and most others)
    #[cfg(target_arch = "arm")]
    pub const O_NOFOLLOW: i32 = 0o100000;
    #[cfg(not(target_arch = "arm"))]
    pub const O_NOFOLLOW: i32 = 0o400000;
    pub const O_NONBLOCK: i32 = 0o4000;
    pub const ELOOP: i32 = 40;
    pub const ENXIO: i32 = 6;
}

#[cfg(not(unix))]
fn open(file: &str, write: bool, append: bool, create: bool) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(!write).write(write).append(append).create(create);
    o.open(file)
}

pub fn read(file: &str) -> io::Result<String> {
    let mut f = open(file, false, false, false)?;
    let mut s = String::new();
    f.read_to_string(&mut s)?;
    Ok(s)
}

pub fn write(file: &str, data: &[u8]) -> io::Result<()> {
    let mut f = open(file, true, false, true)?;
    f.set_len(0)?;
    f.seek(io::SeekFrom::Start(0))?;
    f.write_all(data)
}

/// Added at the end; first emptied when it's grown past `max` bytes.
pub fn append(file: &str, data: &[u8], max: u64) -> io::Result<()> {
    let mut f = open(file, true, true, true)?;
    if f.metadata()?.len() > max {
        f.set_len(0)?;
    }
    f.write_all(data)
}

/// There, and the service's own.
pub fn has(file: &str) -> bool {
    open(file, false, false, false).is_ok()
}

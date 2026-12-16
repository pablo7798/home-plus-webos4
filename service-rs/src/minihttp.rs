//! A small HTTP/1.1 server for the keys page: one request a connection (Connection: close), its body up to 64 KB,
//! and a listener that's let go of when it's closed (tiny_http's can stay listening on Windows after it's dropped).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub struct Req {
    pub method: String,
    pub url: String,
    pub body: Vec<u8>,
    stream: TcpStream,
}

impl Req {
    pub fn respond(mut self, code: u16, headers: &[(&str, &str)], body: &[u8]) {
        let reason = match code {
            200 => "OK",
            404 => "Not Found",
            _ => "OK",
        };
        let mut head = format!("HTTP/1.1 {code} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
        for (k, v) in headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("\r\n");
        let _ = self.stream.write_all(head.as_bytes());
        let _ = self.stream.write_all(body);
        let _ = self.stream.flush();
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

fn read_req(stream: TcpStream) -> Option<Req> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let mut r = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let url = parts.next()?.to_string();
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        if r.read_line(&mut h).ok()? == 0 {
            break;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; len.min(65536)];
    r.read_exact(&mut body).ok()?;
    Some(Req { method, url, body, stream })
}

pub struct Server {
    pub port: u16,
    stop: Arc<AtomicBool>,
}

impl Server {
    /// Listens on addr:port (0: any free one); each request goes to `handle` on a thread of its own.
    pub fn start(addr: &str, port: u16, handle: fn(Req)) -> std::io::Result<Server> {
        let l = TcpListener::bind((addr, port))?;
        let port = l.local_addr()?.port();
        l.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        std::thread::spawn(move || {
            while !s.load(Ordering::SeqCst) {
                match l.accept() {
                    Ok((c, _)) => {
                        let _ = c.set_nonblocking(false);
                        std::thread::spawn(move || {
                            if let Some(r) = read_req(c) {
                                handle(r);
                            }
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(25)),
                    Err(_) => std::thread::sleep(Duration::from_millis(25)),
                }
            }
            // (the listener goes with this thread)
        });
        Ok(Server { port, stop })
    }

    pub fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

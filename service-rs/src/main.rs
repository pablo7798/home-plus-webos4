//! Home+'s service, in Rust: a port of `service/` (Node.js) for webOS 4, whose Node 0.12 runs it slowly. Same HTTP
//! API and luna methods, so the launcher and upstream's tests work with it. See PORTING.md.

mod error;
mod log;
mod lang;
mod luna;
mod tmp;
mod util;
mod config;
mod net;
mod qr;
mod png;
mod boot_history;
mod home_chooser;
mod reload_guard;
mod keyfilter;
mod default_home;
mod ambient;
mod control;
mod settings;
mod keys;
mod minihttp;
mod updates;
mod recommendations;
mod media_server;
mod jellyfin;
mod emby;
mod plex;
mod trakt;
mod tmdb;
mod youtube;
mod stremio_server;
mod stremio_origin;
mod service;
mod home;
mod api;

fn main() {
    service::start();
}

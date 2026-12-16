# Porting Home+'s service to Rust

Goal: `service-rs/` replaces `service/` (Node) on webOS 4, same behaviour, same HTTP API and luna methods, so the
upstream launcher (native C, unchanged) and the upstream tests work against it.

## How it's checked
- Upstream's tests run against the Rust binary: build it for the host (`cargo build`), then
  `HOMEPLUS_RUST_SERVICE=<abs path to target/debug/homeplus-service(.exe)> node --test test/<file>.test.js`.
  `test/helpers.js` then starts `tools/native-preview/harness.js` with `webos4/test-bridge/` as the service:
  `test-bridge/service.js` runs the binary, handing it the harness's stand-in luna over TCP
  (`HOMEPLUS_LUNA_BRIDGE`, `src/luna/bridge.rs`) and its https stand-ins over HTTP (`HOMEPLUS_PREVIEW_HTTPS_BRIDGE`).
- Baseline (JS service, Windows, Node 20): 572 tests, 460 pass, 54 fail (symlink EPERM on Windows), rest skipped.
- Unit tests that `require('../service/x.js')` test the JS modules: they're the spec, not a check of the port.

## Preview-mode hooks the Rust service must do itself (the harness patched them in-process for JS)
Active when `HOMEPLUS_PREVIEW` is set:
- root unless `HOMEPLUS_PREVIEW_UNROOTED` (`process.getuid`).
- `https.request` / `https.get`: through `HOMEPLUS_PREVIEW_HTTPS_BRIDGE` (`/request`, `/get`).
- `HOMEPLUS_PREVIEW_REDIRECT`: `/proc/mounts` reads empty, `/proc/self/mountinfo` is `<assets>/mountinfo`;
  `mount`/`umount` aren't run: logged to `<assets>/mount-calls`, `<assets>/fail-umount` fails umount, umount drops
  the top bind of its target from `<assets>/mountinfo`. `<assets>` = `HOMEPLUS_PREVIEW_ASSETS`.
- `HOMEPLUS_SERVICE_ID`: the service's name (`HOMEPLUS_PREVIEW_OLD` renames it).
- Updates: `HOMEPLUS_PREVIEW_UPDATES` ('' offline error, 'checking' 10 s, 'error', else 99.0.0),
  startup delay `HOMEPLUS_PREVIEW_UPDATE_STARTUP` (600000) when a mode is set, else 86400000;
  `HOMEPLUS_PREVIEW_UPDATE_LOG`: each `act` body appended.

## On the TV
- Built with `cargo zigbuild --release --target armv7-unknown-linux-gnueabi.2.17` (zig from pip `ziglang`).
- Native service: services.json `"engine": "native", "executable": "homeplus-service"`. CONFIRMED on the
  50UK6950 (2026-12-16): appinstalld writes `Exec=/usr/bin/jailer -t native_devmode -i <app> -p <dir> <dir>/<exe>`,
  Homebrew Channel's elevate-service strips jailer (Exec=<dir>/<exe>), the hub starts it on a ping, it runs as
  uid 0. Start + register + listApps (91 apps): 41 ms (Node 0.12 service: ~8 s). RSS 2.4 MB.
- libluna-service2 / glib loaded at run time (`src/luna/ls2.rs`), as the launcher's `native/src/luna.c`.
- Test package `com.github.pbalazaar.homeplus.rstest` (`webos4/dist/rstest.ipk`): port 47899, log
  `/tmp/homeplus-rstest.log`, beside the real Home+.

## Status (2026-12-16)
Every module is ported. Upstream's suite on Windows (Node 20): JS service 460 pass / 54 fail; Rust service 459 pass /
55 fail. The failures but one are the same tests (symlinks need privileges on Windows); the one only Rust fails is
"recommendation artwork: larger images load on demand", left out on purpose (below).

On the TV (50UK6950, webOS 4.4.3): installed with `webos4/repack-rust.py`; starts in ~0.1 s (Node 0.12: ~8 s),
2.7-5.5 MB resident (Node: 50 MB); the launcher, the Home button, Home+ after an app quits, all work.

## Left out, on purpose (webOS 4 can't use them)
- default-home.js's recovery guard and enabling the Default Home App: webOS 4 has no systemprofile, so it's never
  available; its status says why, as upstream's does. Startup (Open Home+ at Startup) is ported, and in this fork it
  needs no Default Home App (`home.rs`: `startup_on`).
- The Control Center over other apps' video frames (capture service): webOS 4 has no systemUIManager nor capture
  service. Opening it is tried, as upstream does, and falls back to LG's.
- recommendations.js's larger backdrops per CDN and artwork-fallback.js: webOS 4 has no getAllContents.

## Differences from the JS that a test showed
- The keys page has its own small HTTP server (`minihttp.rs`): tiny_http keeps listening on Windows once dropped.
- Pictures are streamed chunked, written by hand (`api.rs`: `Tee`); one cut short ends with a chunk that can't be
  read, so the launcher drops it at once (tiny_http holds the connection open for a next request).

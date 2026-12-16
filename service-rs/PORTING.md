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

## Modules (JS -> Rust), status
| JS | Rust | Status |
|---|---|---|
| log, tmp | log.rs, tmp.rs | done |
| luna (webos-service) | luna/ | done, works on the TV |
| lang | lang.rs (+ error.rs) | done |
| net | net.rs | done |
| qr, png | qr.rs, png.rs | done |
| boot-history, home-chooser | boot_history.rs, home_chooser.rs | done |
| keyfilter, reload-guard | keyfilter.rs, reload_guard.rs | done |
| default-home (+guard) | default_home.rs | status/preflight/startup ported; enabling refused (no systemprofile on webOS 4), no guard |
(rest: see below as they land)

# Home+ for webOS 4 (Node 0.12)

**Two builds.** The Rust one is the one to use: the service rewritten in Rust (`service-rs/`), a native webOS
service. On an LG 50UK6950 it starts in ~0.1 s and holds ~3-5 MB, where Node 0.12 takes ~8 s and 50 MB. The
Node one (below) is the service as upstream wrote it, translated for Node 0.12.

```sh
# Rust (needs Rust, cargo-zigbuild and zig: pip install ziglang)
rustup target add armv7-unknown-linux-gnueabi
cd service-rs && cargo zigbuild --release --target armv7-unknown-linux-gnueabi.2.17 && cd ..
python webos4/repack-rust.py webos4/upstream/homeplus_0.29.0.ipk \
  service-rs/target/armv7-unknown-linux-gnueabi/release/homeplus-service webos4/dist/homeplus_rust.ipk
# upstream's tests against it (Windows or Linux):
cd service-rs && cargo build && cd ..
HOMEPLUS_RUST_SERVICE=$PWD/service-rs/target/debug/homeplus-service node --test test/*.test.js
```

See `service-rs/PORTING.md` for what's ported and what webOS 4 can't use.

## The Node build

Upstream Home+ needs webOS 5 or later: its service is modern JavaScript, and webOS 4 ships Node.js 0.12.2.
This folder rebuilds the service for Node 0.12 and repacks the upstream release around it. The launcher
(native, SDL2), the QML and the boot script are kept byte for byte.

Tried on an LG 50UK6950PLB (webOS 4.4.3, firmware 05.50.70).

## Build

```sh
cd webos4
npm install
curl -L -o upstream/homeplus_0.29.0.ipk \
  https://github.com/pbalazaar/home-plus/releases/download/v0.29.0/com.github.pbalazaar.homeplus_0.29.0_all.ipk
node build.mjs                      # ../service -> build/service, for Node 0.12
python repack.py upstream/homeplus_0.29.0.ipk dist/com.github.pbalazaar.homeplus_0.29.0_all.ipk
```

Install it as upstream says (`appInstallService/dev/install`), then
`elevate-service com.github.pbalazaar.homeplus.service`, or open Home+ and it asks Homebrew Channel itself.

## What the build does

- **Babel** (`@babel/preset-env`, target `node 0.12`) over every service file: async/await, `const`/`let`,
  arrows, spread, `for…of`, template literals.
- **`polyfills.js`**, required first by every file: core-js (`Object.assign`, `includes`, Map/Set, `URL`,
  `URLSearchParams`...), regenerator-runtime, and the Node APIs 0.12 lacks:
  `Buffer.from/alloc`, `url.URL`/`url.URLSearchParams`, `fs.constants`, `fs.mkdtempSync`,
  `fs.readFileSync`/`writeFileSync`/`appendFileSync` on a file descriptor ("path must be a string"),
  `crypto.timingSafeEqual`, `process.geteuid`, iterable Buffers (blank QR codes),
  `dgram` `socket.send(msg, port, address)` (Jellyfin discovery).
- `'latin1'` is written as `'binary'` (the same encoding; 0.12 knows only that name).
- **service.js**: webos-service's idle exit is turned off. On 0.12 the service's first start (~8 s on the
  50UK6950) outlasts the library's 5 s idle timer before the keepAlive activity is granted, so it exited
  before answering anything ("Setting Up Home+" forever).

- **Open Home+ at Startup** works by itself: upstream opens Home+ at power-on and on wake only with the
  Default Home App on too, which webOS 4 can't have. Patched in `default-home.js` and `service.js` at build
  time (`PATCHES` in `build.mjs`; the build stops if upstream's code moved).

## What webOS 4 doesn't have

- `com.webos.service.systemprofile`: no **Default Home App** (Home+ says the TV doesn't support it).
  The Home button takeover through the compositor's key filters is a different route and may work.
- `com.webos.service.systemUIManager`: no Control Center over other apps.
- `com.webos.service.capture`: no glass blur from the video, no screenshots that way.
- `com.webos.service.tvReservationAgent`: no sleep timer in the Control Center.
- `applicationmanager/getAllContents`: no app recommendations rows ("Recommended on YouTube").

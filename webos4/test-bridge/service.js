// Tests and the desktop preview, for the Rust service: loaded by tools/native-preview/harness.js in place of
// service/service.js (its serviceDir is this folder), after the harness has set up its stand-in TV.
//
// It hands the Rust service (HOMEPLUS_RUST_SERVICE: the binary) what the JS service would have had in this
// process: the stand-in webos-service (luna calls, subscriptions, the service's own methods) over TCP, one JSON
// object a line (src/luna/bridge.rs), and the harness's https stand-ins (Stremio's and Trakt's APIs, pictures)
// over HTTP (HOMEPLUS_PREVIEW_HTTPS_BRIDGE: POST /request and /get, see below). It runs the binary with this
// process's environment, which the harness has filled, and goes when it does.
'use strict';
const net = require('net');
const http = require('http');
const https = require('https');
const path = require('path');
const { spawn } = require('child_process');
const Service = require('webos-service');

// As the JS service does (service.js): a failure in this process (one of the harness's stand-ins can't take its port,
// another test's has it) never takes the service down.
process.on('uncaughtException', (e) => console.error('bridge: uncaught:', (e && e.stack) || e));
process.on('unhandledRejection', (e) => console.error('bridge: unhandled rejection:', (e && e.stack) || e));

const pkg = require('./package.json'); /* (the harness renames it for HOMEPLUS_PREVIEW_OLD) */
const svc = new Service(pkg.name);
const bin = process.env.HOMEPLUS_RUST_SERVICE;
if (!bin) throw new Error('HOMEPLUS_RUST_SERVICE: the Rust service binary to run');

const subs = new Map();
let conn = null;
const send = (o) => { if (conn) conn.write(JSON.stringify(o) + '\n'); };
let rid = 0;
const waiting = new Map(); /* rid -> respond */

const lunaServer = net.createServer((c) => {
  conn = c;
  c.setNoDelay(true);
  let buf = '';
  c.on('data', (d) => {
    buf += d;
    let i;
    while ((i = buf.indexOf('\n')) >= 0) {
      const line = buf.slice(0, i);
      buf = buf.slice(i + 1);
      if (line) handle(JSON.parse(line));
    }
  });
  c.on('close', () => { conn = null; });
});

function handle(m) {
  if (m.op === 'call') return svc.call(m.uri, m.params || {}, (r) => send({ op: 'answer', id: m.id, payload: r.payload }));
  if (m.op === 'subscribe') {
    const sub = svc.subscribe(m.uri, m.params || {});
    subs.set(m.id, sub);
    return sub.on('response', (r) => { if (subs.has(m.id)) send({ op: 'answer', id: m.id, payload: r.payload }); });
  }
  if (m.op === 'cancel') {
    const sub = subs.get(m.id);
    subs.delete(m.id);
    if (sub && sub.cancel) sub.cancel();
    return;
  }
  if (m.op === 'register') {
    return svc.register(m.method, (msg) => {
      const id = ++rid;
      waiting.set(id, msg.respond);
      send({ op: 'request', rid: id, method: m.method, sender: msg.sender || '', payload: msg.payload || {} });
    });
  }
  if (m.op === 'respond') {
    const respond = waiting.get(m.rid);
    waiting.delete(m.rid);
    if (respond) respond(m.payload);
  }
}

// The harness's https stand-ins: {url, method, headers, body} -> the reply's status, headers and body (base64).
// /request is the service's https.request (its APIs), /get its https.get (pictures).
const httpsBridge = http.createServer((req, res) => {
  let body = '';
  req.on('data', (d) => { body += d; });
  req.on('end', () => {
    const o = JSON.parse(body || '{}'), u = new URL(o.url);
    const opts = { protocol: u.protocol, hostname: u.hostname, port: u.port, path: u.pathname + u.search, method: o.method || 'GET', headers: o.headers || {} };
    const done = (r) => {
      const chunks = [];
      r.on('data', (c) => chunks.push(Buffer.isBuffer(c) ? c : Buffer.from(c)));
      r.on('end', () => {
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify({ status: r.statusCode || 200, headers: r.headers || {}, body: Buffer.concat(chunks).toString('base64') }));
      });
      r.on('error', (e) => { res.writeHead(502); res.end(String(e.message)); });
    };
    try {
      const r = req.url === '/get' ? https.get(opts, done) : https.request(opts, done);
      if (r && r.on) r.on('error', (e) => { res.writeHead(502); res.end(String(e.message)); });
      if (req.url !== '/get' && r && r.end) r.end(o.body || undefined);
    } catch (e) {
      res.writeHead(502); res.end(String(e.message));
    }
  });
});

let started = 0;
function start() {
  if (++started < 2) return;
  const env = Object.assign({}, process.env, {
    HOMEPLUS_LUNA_BRIDGE: '127.0.0.1:' + lunaServer.address().port,
    HOMEPLUS_PREVIEW_HTTPS_BRIDGE: 'http://127.0.0.1:' + httpsBridge.address().port,
    HOMEPLUS_PREVIEW_ASSETS: path.resolve(process.argv[2] || '.'),
    HOMEPLUS_SERVICE_DIR: process.env.HOMEPLUS_SERVICE_DIR || path.join(__dirname, '..', '..', 'service'), /* (its key scripts: the binds name them there) */
    HOMEPLUS_SERVICE_ID: pkg.name
  });
  const child = spawn(bin, [], { env, stdio: ['ignore', 'inherit', 'inherit'] });
  child.on('exit', (code, signal) => process.exit(code === null ? 1 : code));
  const stop = () => { try { child.kill(); } catch (e) { /* gone */ } };
  process.on('exit', stop);
  process.on('SIGTERM', () => { stop(); process.exit(0); });
  process.on('SIGINT', () => { stop(); process.exit(0); });
}
lunaServer.listen(0, '127.0.0.1', start);
httpsBridge.listen(0, '127.0.0.1', start);

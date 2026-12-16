// Home+ for webOS 4: what Node 0.12.2 lacks, loaded before any of the service's code.
'use strict';
if (!global.__homeplusPolyfilled) {
  global.__homeplusPolyfilled = true;
  require('core-js/stable');
  require('regenerator-runtime/runtime');

  // Buffer.from / alloc / allocUnsafe (Node 4.5+)
  var B = Buffer;
  if (typeof B.alloc !== 'function') {
    B.alloc = function (n, fill, enc) { var b = new B(n); b.fill(fill === undefined ? 0 : fill, enc); return b; };
    B.allocUnsafe = function (n) { return new B(n); };
    B.allocUnsafeSlow = B.allocUnsafe;
  }
  if (typeof B.from !== 'function' || B.from === Uint8Array.from) {
    var from = function (v, enc, len) {
      if (typeof v === 'number') throw new TypeError('"value" argument must not be a number');
      if (v instanceof ArrayBuffer) { var u = new Uint8Array(v, enc || 0, len); var out = new B(u.length); for (var i = 0; i < u.length; i++) out[i] = u[i]; return out; }
      if (ArrayBuffer.isView && ArrayBuffer.isView(v) && !B.isBuffer(v)) { var o = new B(v.length); for (var j = 0; j < v.length; j++) o[j] = v[j]; return o; }
      return new B(v, enc);
    };
    try { Object.defineProperty(B, 'from', { value: from, configurable: true, writable: true }); } catch (e) { B.from = from; }
    B.__hpFrom = true;
  }

  // url.URL / url.URLSearchParams (Node 7+/10+), from core-js's WHATWG URL
  var url = require('url');
  if (!url.URL) url.URL = global.URL;
  if (!url.URLSearchParams) url.URLSearchParams = global.URLSearchParams;

  // fs.constants (Node 6.3+): Node 0.12 has them in 'constants', the access modes on fs itself
  var fs = require('fs');
  if (!fs.constants) {
    var c = {}, k, oc = require('constants');
    for (k in oc) c[k] = oc[k];
    ['F_OK', 'R_OK', 'W_OK', 'X_OK'].forEach(function (n) { if (fs[n] !== undefined) c[n] = fs[n]; });
    fs.constants = c;
  }
  // fs.mkdtempSync (Node 5.10+): a new 0700 folder named prefix + 6 random characters
  if (typeof fs.mkdtempSync !== 'function') {
    fs.mkdtempSync = function (prefix) {
      var chars = 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789';
      for (var tries = 0; ; tries++) {
        var bytes = require('crypto').randomBytes(6), name = prefix;
        for (var i = 0; i < 6; i++) name += chars[bytes[i] % chars.length];
        try { fs.mkdirSync(name, 448); return name; } catch (e) { if (e.code !== 'EEXIST' || tries > 50) throw e; }
      }
    };
  }
  // fs.readFileSync / writeFileSync / appendFileSync on a file descriptor (Node 6+; 0.12 takes only a path:
  // "path must be a string")
  var isFd = function (f) { return typeof f === 'number' && f >= 0 && f % 1 === 0; };
  var encOf = function (o, d) { return typeof o === 'string' ? o : o && o.encoding ? o.encoding : d; };
  var origRead = fs.readFileSync, origWrite = fs.writeFileSync, origAppend = fs.appendFileSync;
  fs.readFileSync = function (f, o) {
    if (!isFd(f)) return origRead.apply(fs, arguments);
    var chunks = [], total = 0, buf = new Buffer(64 * 1024), n;
    while ((n = fs.readSync(f, buf, 0, buf.length, null)) > 0) { chunks.push(new Buffer(buf.slice(0, n))); total += n; }
    var all = Buffer.concat(chunks, total), enc = encOf(o, null);
    return enc ? all.toString(enc) : all;
  };
  var writeFd = function (f, data, o) {
    var b = Buffer.isBuffer(data) ? data : new Buffer(String(data), encOf(o, 'utf8')), off = 0;
    while (off < b.length) off += fs.writeSync(f, b, off, b.length - off, null);
  };
  fs.writeFileSync = function (f, data, o) { return isFd(f) ? writeFd(f, data, o) : origWrite.apply(fs, arguments); };
  fs.appendFileSync = function (f, data, o) { return isFd(f) ? writeFd(f, data, o) : origAppend.apply(fs, arguments); };

  // A Buffer is iterable (Node 4+: it's a Uint8Array there); 0.12's isn't, so for...of and spread over one
  // threw "Invalid attempt to iterate non-iterable instance" (the QR codes)
  if (typeof Symbol === 'function' && Symbol.iterator && !B.prototype[Symbol.iterator]) {
    var values = Array.prototype.values || Array.prototype[Symbol.iterator];
    B.prototype[Symbol.iterator] = values;
    if (!B.prototype.values) B.prototype.values = values;
    if (!B.prototype.keys) B.prototype.keys = Array.prototype.keys;
    if (!B.prototype.entries) B.prototype.entries = Array.prototype.entries;
  }

  // dgram's socket.send(msg, port, address[, cb]) (Node 5.7+): 0.12 wants (buf, offset, length, port, address)
  var dgram = require('dgram');
  var origSend = dgram.Socket.prototype.send;
  dgram.Socket.prototype.send = function (msg, a, b, c, d, e) {
    if (typeof a === 'number' && typeof b === 'string' && (c === undefined || typeof c === 'function')) {
      var buf = B.isBuffer(msg) ? msg : new B(String(msg));
      return origSend.call(this, buf, 0, buf.length, a, b, c);
    }
    return origSend.apply(this, arguments);
  };

  // process.geteuid (Node 2+)
  if (typeof process.geteuid !== 'function' && typeof process.getuid === 'function') process.geteuid = process.getuid;

  // crypto.timingSafeEqual (Node 6.6+)
  var crypto = require('crypto');
  if (typeof crypto.timingSafeEqual !== 'function') {
    crypto.timingSafeEqual = function (a, b) {
      if (a.length !== b.length) throw new RangeError('Input buffers must have the same length');
      var d = 0; for (var i = 0; i < a.length; i++) d |= a[i] ^ b[i]; return d === 0;
    };
  }
}

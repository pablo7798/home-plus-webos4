// Builds ../service for Node 0.12.2 (webOS 4) into ./build/service
import fs from 'node:fs'; import path from 'node:path'; import { fileURLToPath } from 'node:url';
import babel from '@babel/core'; import * as esbuild from 'esbuild';
const here = path.dirname(fileURLToPath(import.meta.url));
const src = path.join(here, '..', 'service'), out = path.join(here, 'build', 'service');
fs.rmSync(out, { recursive: true, force: true }); fs.mkdirSync(out, { recursive: true });
await esbuild.build({ entryPoints: [path.join(here, 'polyfills-src.js')], bundle: true, platform: 'node',
  format: 'cjs', target: 'es5', outfile: path.join(out, 'polyfills.js'), external: ['url', 'crypto', 'fs', 'constants', 'dgram'], logLevel: 'warning' });
// esbuild may leave let/const/arrows from its helpers: run Babel over the bundle too
const opts = { babelrc: false, configFile: false, sourceType: 'script', compact: false, comments: true,
  presets: [['@babel/preset-env', { targets: { node: '0.12' }, modules: false, useBuiltIns: false }]] };
const poly = path.join(out, 'polyfills.js');
fs.writeFileSync(poly, babel.transformSync(fs.readFileSync(poly, 'utf8'), opts).code);
// webOS 4 has no default Home app (no com.webos.service.systemprofile), and upstream ties opening Home+ at
// power-on and on wake to it. Here "Open Home+ at Startup" is enough by itself. Each patch must apply as
// many times as given, or the build stops: upstream's code moved, look again.
const PATCHES = {
  'default-home.js': [
    ['if (cfg.defaultHomeEnabled !== true || cfg.startupEnabled !== true) return false;', 'if (cfg.startupEnabled !== true) return false;', 1],
    ['fresh.defaultHomeEnabled === true && fresh.startupEnabled === true;', 'fresh.startupEnabled === true;', 1],
    ['if (!id && readConfig().defaultHomeEnabled === true && await powerOnHome()) {', 'if (!id && await powerOnHome()) {', 1],
    ['readyBlank = !id && cfg.defaultHomeEnabled === true && cfg.startupEnabled === true;', 'readyBlank = !id && cfg.startupEnabled === true;', 1],
  ],
  'service.js': [
    ['cfg.defaultHomeEnabled === true && cfg.startupEnabled === true', 'cfg.startupEnabled === true', 3],
  ],
};
for (const f of fs.readdirSync(src)) {
  const s = path.join(src, f), d = path.join(out, f);
  if (f.endsWith('.js')) {
    let source = fs.readFileSync(s, 'utf8');
    for (const [from, to, times] of PATCHES[f] || []) {
      const n = source.split(from).length - 1;
      if (n !== times) throw new Error(`${f}: patch found ${n} times, wanted ${times}: ${from}`);
      source = source.split(from).join(to);
    }
    let code = babel.transformSync(source, { ...opts, filename: f }).code;
    // polyfills first, after a shebang / 'use strict' if there is one
    const pre = "require('./polyfills.js');\n";
    const m = code.match(/^(#!.*\n)?((?:\s*\/\*[\s\S]*?\*\/|\s*\/\/.*\n)*\s*(['"])use strict\3;\n)?/);
    code = m[0] + pre + code.slice(m[0].length);
    // 'latin1' is Node 6.4+; 'binary' is the same encoding, and 0.12 knows it
    code = code.replace(/(['"])latin1\1/g, "'binary'");
    if (f === 'service.js') {
      // webos-service 0.12's idle timer starts with the Service, 5 s; the first start here (polyfills, old V8)
      // can outlast it before the keepAlive activity's reply arrives, and the service exits. It's meant to stay up.
      const before = code;
      code = code.replace(/(var service = new Service\(pkg\.name\);)/, '$1\nif (service.activityManager) service.activityManager.exitOnTimeout = false;');
      if (code === before) throw new Error('service.js: no "new Service(pkg.name)" to patch');
    }
    fs.writeFileSync(d, code);
  } else fs.copyFileSync(s, d);
}
console.log('built', fs.readdirSync(out).length, 'files into', out);

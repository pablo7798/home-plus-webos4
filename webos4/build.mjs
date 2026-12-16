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
for (const f of fs.readdirSync(src)) {
  const s = path.join(src, f), d = path.join(out, f);
  if (f.endsWith('.js')) {
    let code = babel.transformSync(fs.readFileSync(s, 'utf8'), { ...opts, filename: f }).code;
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

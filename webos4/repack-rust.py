"""Repacks an upstream Home+ .ipk with the Rust service (service-rs) in place of the Node one.

usage: python repack-rust.py <upstream.ipk> <homeplus-service binary (ARM)> <out.ipk>

The launcher (native, SDL2), its QML and assets are kept byte for byte. The service's folder gets:
  homeplus-service   the binary (0755)
  services.json      a native service: webOS's installer runs it under jailer, Homebrew Channel's
                     elevate-service strips that (as it does for any native service)
  settings-key.sh, input-key.sh   upstream's, unchanged (LG Input Hook's binds run them)
  package.json       upstream's, for its version
and the boot script (init.d/50-homeplus) looks for the binary instead of service.js."""
import io, json, os, sys, tarfile, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from repack import read_ar, write_ar

SVC = 'usr/palm/services/com.github.pbalazaar.homeplus.service/'
BOOT = 'usr/palm/applications/com.github.pbalazaar.homeplus/init.d/50-homeplus'
KEEP = ('settings-key.sh', 'input-key.sh', 'package.json')

def main(src, binary, dst):
    members = dict(read_ar(src))
    old = tarfile.open(fileobj=io.BytesIO(members['data.tar.gz']))
    buf = io.BytesIO(); new = tarfile.open(fileobj=buf, mode='w:gz', format=tarfile.GNU_FORMAT)
    total, now = 0, int(time.time())
    def add(name, data, mode):
        nonlocal total
        ti = tarfile.TarInfo(name); ti.size = len(data); ti.mode = mode; ti.mtime = now
        new.addfile(ti, io.BytesIO(data)); total += len(data)
    for m in old.getmembers():
        if m.name.startswith(SVC) and m.name != SVC.rstrip('/'):
            if os.path.basename(m.name) in KEEP:
                new.addfile(m, old.extractfile(m)); total += m.size
            continue
        if m.name == BOOT:
            text = old.extractfile(m).read().decode()
            assert '$SVC_DIR/service.js' in text, 'the boot script no longer checks service.js: look again'
            text = text.replace('$SVC_DIR/service.js', '$SVC_DIR/homeplus-service')
            add(m.name, text.encode(), m.mode)
            continue
        new.addfile(m, old.extractfile(m) if m.isfile() else None); total += m.size
    add(SVC + 'homeplus-service', open(binary, 'rb').read(), 0o755)
    services = {
        'id': 'com.github.pbalazaar.homeplus.service',
        'description': 'Home+ helper service (Rust, for webOS 4)',
        'services': [{'name': 'com.github.pbalazaar.homeplus.service', 'description': 'Home+ helper service'}],
        'engine': 'native',
        'executable': 'homeplus-service',
    }
    add(SVC + 'services.json', (json.dumps(services, indent=2) + '\n').encode(), 0o644)
    new.close()
    ctl = tarfile.open(fileobj=io.BytesIO(members['control.tar.gz']))
    cbuf = io.BytesIO(); cnew = tarfile.open(fileobj=cbuf, mode='w:gz', format=tarfile.GNU_FORMAT)
    for m in ctl.getmembers():
        data = ctl.extractfile(m).read() if m.isfile() else None
        if m.name.lstrip('./') == 'control':
            lines = [('Installed-Size: %d' % (total // 1024) if l.startswith('Installed-Size:') else
                      'Description: Home+ (webOS 4 build: its service in Rust)' if l.startswith('Description:') else l)
                     for l in data.decode().splitlines()]
            data = ('\n'.join(lines) + '\n').encode(); m.size = len(data)
        cnew.addfile(m, io.BytesIO(data) if data is not None else None)
    cnew.close()
    write_ar(dst, [('debian-binary', members['debian-binary']), ('control.tar.gz', cbuf.getvalue()), ('data.tar.gz', buf.getvalue())])
    print('wrote', dst, os.path.getsize(dst), 'bytes')

if __name__ == '__main__':
    main(*sys.argv[1:4])

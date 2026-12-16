"""Repacks an upstream Home+ .ipk with the webOS 4 service from ./build/service.

usage: python repack.py <upstream.ipk> <out.ipk>
Everything but the service's folder is kept byte for byte (the launcher, QML, boot script)."""
import io, os, sys, tarfile, time

SVC = 'usr/palm/services/com.github.pbalazaar.homeplus.service/'

def read_ar(path):
    d = open(path, 'rb').read(); assert d[:8] == b'!<arch>\n', 'not an ipk'
    p, out = 8, []
    while p < len(d):
        h = d[p:p + 60]; size = int(h[48:58])
        out.append((h[:16].decode().strip().rstrip('/'), d[p + 60:p + 60 + size])); p += 60 + size + (size & 1)
    return out

def write_ar(path, members):
    with open(path, 'wb') as f:
        f.write(b'!<arch>\n')
        for name, data in members:
            f.write(('%-16s%-12d%-6d%-6d%-8s%-10d`\n' % (name, int(time.time()), 0, 0, '100644', len(data))).encode())
            f.write(data + (b'\n' if len(data) & 1 else b''))

def main(src, dst):
    here = os.path.dirname(os.path.abspath(__file__)); build = os.path.join(here, 'build', 'service')
    members = dict(read_ar(src))
    old = tarfile.open(fileobj=io.BytesIO(members['data.tar.gz']))
    buf = io.BytesIO(); new = tarfile.open(fileobj=buf, mode='w:gz', format=tarfile.GNU_FORMAT)
    total = 0
    for m in old.getmembers():
        if m.name.startswith(SVC) and m.name != SVC.rstrip('/'): continue
        new.addfile(m, old.extractfile(m) if m.isfile() else None); total += m.size
    for f in sorted(os.listdir(build)):
        data = open(os.path.join(build, f), 'rb').read()
        ti = tarfile.TarInfo(SVC + f); ti.size = len(data); ti.mode = 0o644; ti.mtime = int(time.time())
        new.addfile(ti, io.BytesIO(data)); total += len(data)
    new.close()
    ctl = tarfile.open(fileobj=io.BytesIO(members['control.tar.gz']))
    cbuf = io.BytesIO(); cnew = tarfile.open(fileobj=cbuf, mode='w:gz', format=tarfile.GNU_FORMAT)
    for m in ctl.getmembers():
        data = ctl.extractfile(m).read() if m.isfile() else None
        if m.name.lstrip('./') == 'control':
            lines = [('Installed-Size: %d' % (total // 1024) if l.startswith('Installed-Size:') else
                      'Description: Home+ (webOS 4 build: service for Node 0.12)' if l.startswith('Description:') else l)
                     for l in data.decode().splitlines()]
            data = ('\n'.join(lines) + '\n').encode(); m.size = len(data)
        cnew.addfile(m, io.BytesIO(data) if data is not None else None)
    cnew.close()
    write_ar(dst, [('debian-binary', members['debian-binary']), ('control.tar.gz', cbuf.getvalue()), ('data.tar.gz', buf.getvalue())])
    print('wrote', dst, os.path.getsize(dst), 'bytes')

if __name__ == '__main__':
    main(*sys.argv[1:3])

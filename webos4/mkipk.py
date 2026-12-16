"""Makes an .ipk from a folder laid out as the TV's /media/developer/apps (usr/palm/...).

usage: python mkipk.py <root> <package id> <version> <out.ipk>
Files named in EXEC (relative paths) are 0755, the rest 0644."""
import io, os, sys, tarfile, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from repack import write_ar

def tar_gz(entries):
    buf = io.BytesIO(); t = tarfile.open(fileobj=buf, mode='w:gz', format=tarfile.GNU_FORMAT)
    for name, data, mode in entries:
        ti = tarfile.TarInfo(name); ti.mtime = int(time.time())
        if data is None: ti.type = tarfile.DIRTYPE; ti.mode = 0o755; t.addfile(ti)
        else: ti.size = len(data); ti.mode = mode; t.addfile(ti, io.BytesIO(data))
    t.close(); return buf.getvalue()

def make(root, pkg, version, out, executables=()):
    entries, total, dirs = [], 0, set()
    for d, subdirs, files in os.walk(root):
        rel = os.path.relpath(d, root).replace(os.sep, '/')
        if rel != '.' and rel not in dirs: entries.append((rel, None, 0)); dirs.add(rel)
        for f in sorted(files):
            p = (f if rel == '.' else rel + '/' + f); data = open(os.path.join(d, f), 'rb').read(); total += len(data)
            entries.append((p, data, 0o755 if (p in executables or os.path.basename(p) in executables) else 0o644))
    control = ('Package: %s\nVersion: %s\nSection: misc\nPriority: optional\nArchitecture: all\nInstalled-Size: %d\n'
               'Maintainer: N/A <nobody@example.com>\nDescription: %s\nwebOS-Package-Format-Version: 2\nwebOS-Packager-Version: x.y.x\n'
               % (pkg, version, total // 1024, pkg)).encode()
    write_ar(out, [('debian-binary', b'2.0\n'), ('control.tar.gz', tar_gz([('control', control, 0o644)])), ('data.tar.gz', tar_gz(entries))])
    print('wrote', out, os.path.getsize(out), 'bytes')

if __name__ == '__main__':
    make(*sys.argv[1:5], executables=tuple(sys.argv[5:]))

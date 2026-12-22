"""Synthetic, trusted public records on the runner-owned real cgroup mount."""
import os
from pathlib import Path
import struct

MOUNT = Path('/sys/fs/cgroup')
UID = 1000
SID = '0123456789abcdef0123456789abcdef'
SSH = 'e123456789abcdef0123456789abcdef'
SCOPE = MOUNT / 'sessiond/1000/session' / SID


def require_fixture():
    assert os.geteuid() == 0
    roots = [line.split()[3] for line in Path('/proc/self/mountinfo').read_text().splitlines()
             if line.split()[4] == str(MOUNT) and ' - cgroup2 ' in line]
    if any(root.startswith('/sglogin-tests/') for root in roots):
        return
    # The PAM fixture enters a fresh cgroup namespace rooted at its own
    # disposable scope so local close can exercise hierarchy-root movement.
    assert roots == ['/']
    assert os.readlink('/proc/self/ns/cgroup') == os.environ['SGLOGIN_FIXTURE_CGROUP_NS']
    assert MOUNT.stat().st_ino == int(os.environ['SGLOGIN_FIXTURE_CGROUP_INODE'])


def attributes(scope, fields):
    raw = bytearray(b'scoped-attributes-v1\0')
    for key, value in fields.items():
        key, value = key.encode(), value.encode()
        raw += struct.pack('<II', len(key), len(value)) + key + value
    os.setxattr(scope, 'user.scoped.attributes', raw)


def record(pid, sid=SID, uid=UID, **fields):
    require_fixture()
    scope = MOUNT / f'sessiond/{uid}/session/{sid}'
    scope.mkdir(parents=True, exist_ok=True)
    start = int(Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[19])
    os.setxattr(scope, 'user.scoped.target.master', f'v2:{pid}:{start}'.encode())
    attributes(scope, fields)
    return scope


def move(pid, scope=SCOPE):
    require_fixture()
    (scope / 'cgroup.procs').write_text(str(pid))


def member_command(argv, scope=SCOPE):
    require_fixture()
    return ('/usr/bin/bash', '-c', 'echo $$ > "$1/cgroup.procs" || exit; shift; exec "$@"', 'fixture', str(scope), *argv)

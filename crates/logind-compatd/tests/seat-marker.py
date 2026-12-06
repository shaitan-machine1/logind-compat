#!/usr/bin/env python3
"""Run as root in a private mount namespace with a fresh tmpfs at /run."""
import os
from pathlib import Path
import select
import subprocess
import sys
import time


def check(binary):
    assert os.geteuid() == 0 and os.path.ismount('/run')
    systemd = Path('/run/systemd')
    assert not systemd.exists() and not systemd.is_symlink()
    marker = systemd / 'seats'
    bus = subprocess.Popen(['dbus-daemon', '--session', '--nofork', '--print-address=1',
                            '--address=unix:path=/run/seat-marker-fixture-bus'],
                           stdout=subprocess.PIPE, text=True)
    try:
        assert select.select([bus.stdout], [], [], 3)[0]
        address = bus.stdout.readline().strip()
        env = dict(os.environ, DBUS_SYSTEM_BUS_ADDRESS=address)

        def owner():
            reply = subprocess.check_output(
                ['dbus-send', '--bus=' + address, '--print-reply', '--dest=org.freedesktop.DBus',
                 '/org/freedesktop/DBus', 'org.freedesktop.DBus.NameHasOwner',
                 'string:org.freedesktop.login1'], text=True, timeout=3)
            return 'boolean true' in reply

        def start(ready, success=True):
            args = [binary]
            read = write = None
            if ready:
                read, write = os.pipe()
                args += ['--ready-fd', str(write)]
            child = subprocess.Popen(args, pass_fds=() if write is None else (write,),
                                     stderr=subprocess.PIPE, env=env)
            if write is not None:
                os.close(write)
            try:
                if success:
                    until = time.monotonic() + 3
                    while not owner():
                        assert child.poll() is None
                        assert time.monotonic() < until
                        time.sleep(.015)
                    assert marker.is_dir() and not list(marker.iterdir())
                    assert not (systemd / 'system').exists()
                else:
                    _, stderr = child.communicate(timeout=3)
                    assert child.returncode != 0 and str(marker).encode() in stderr
                    assert not owner()
                if read is not None:
                    assert select.select([read], [], [], 3)[0]
                    assert os.read(read, 2) == (b'\n' if success else b'')
            finally:
                if read is not None:
                    os.close(read)
                if child.poll() is None:
                    child.terminate()
                    try:
                        child.communicate(timeout=3)
                    except subprocess.TimeoutExpired:
                        child.kill()
                        child.communicate()
                        raise
            assert not owner()

        start(False)  # standalone, no native daemons, no ready FD
        inode = marker.stat().st_ino
        start(True)
        assert marker.stat().st_ino == inode
        marker.rmdir()
        start(True)  # creation, not just reuse, precedes readiness
        marker.rmdir()
        marker.write_text('not a directory')
        start(True, success=False)
        marker.unlink()
        target = Path('/run/seat-marker-target')
        target.mkdir()
        marker.symlink_to(target, target_is_directory=True)
        start(True)
        assert marker.is_symlink() and target.is_dir()
    finally:
        bus.terminate()
        bus.communicate(timeout=3)


if __name__ == '__main__':
    check(sys.argv[1])

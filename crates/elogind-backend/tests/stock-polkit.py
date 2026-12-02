#!/usr/bin/env python3
"""Exact stock-polkit integration, in a private root mount/PID/net fixture only.

Place the tested daemon on /polkitd, the tested libelogind and its matching
libpolkit-gobject on the explicit loader path, and stage the SGLogin policy and
stock Artix rules. Ordinary suspend is explicitly granted by Artix's rule;
use the multiple-sessions variant to exercise the activity-sensitive policy.
"""
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time

import dbus
from fixture_scopes import MOUNT, SSH, SCOPE, move, record


def main(polkit, facts):
    assert os.geteuid() == 0 and os.path.ismount('/run')
    with tempfile.TemporaryDirectory(prefix='polkit-gate-', dir='/run') as tmp:
        children = []
        root = Path(tmp)
        root.chmod(0o755)
        config = root / 'bus.conf'
        config.write_text(f'''<busconfig><type>system</type><listen>unix:path={tmp}/bus</listen>
          <auth>EXTERNAL</auth><policy context="default"><allow user="*"/>
          <allow own="*"/><allow send_destination="*"/><allow receive_sender="*"/>
          </policy></busconfig>''')

        def spawn(*args, **kwargs):
            child = subprocess.Popen(args, **kwargs)
            children.append(child)
            return child

        try:
            broker = spawn('dbus-daemon', '--config-file=' + str(config), '--nofork', '--print-address=1', stdout=subprocess.PIPE, text=True)
            assert select.select([broker.stdout], [], [], 5)[0]
            address = broker.stdout.readline().strip()
            assert address.startswith('unix:path=' + tmp + '/bus')
            (root / 'bus').chmod(0o777)
            os.environ['DBUS_SYSTEM_BUS_ADDRESS'] = address
            os.environ['FIXTURE_BUS'] = address
            bus = dbus.bus.BusConnection(address)
            spawn(polkit, '--no-debug')
            subject = spawn('setpriv', '--reuid=1000', '--regid=1000', '--clear-groups', 'sleep', '60')
            session = spawn(facts, 'session', str(subject.pid))
            start = None
            for _ in range(100):
                if (bus.name_has_owner('org.freedesktop.PolicyKit1')
                        and bus.name_has_owner('org.SGLogin.Sessiond1')
                        and Path(f'/proc/{subject.pid}').stat().st_uid == 1000):
                    start = int(Path(f'/proc/{subject.pid}/stat').read_text().rsplit(')', 1)[1].split()[19])
                    break
                time.sleep(.03)
            assert start, 'polkit, native facts, or nonroot subject did not start'
            move(subject.pid)
            authority = dbus.Interface(bus.get_object('org.freedesktop.PolicyKit1', '/org/freedesktop/PolicyKit1/Authority', introspect=False), 'org.freedesktop.PolicyKit1.Authority')
            identity = ('unix-process', dbus.Dictionary({'pid': dbus.UInt32(subject.pid, variant_level=1),
                                                        'uid': dbus.Int32(1000, variant_level=1),
                                                        'start-time': dbus.UInt64(start, variant_level=1)}, signature='sv'))

            def allowed(action='suspend-multiple-sessions'):
                authorized, _, _ = authority.CheckAuthorization(identity, 'org.freedesktop.login1.' + action,
                                                                dbus.Dictionary({}, signature='ss'), dbus.UInt32(0), '')
                return bool(authorized)

            for mode, expected in [('effective', True), ('ineffective', False), ('missing', False), ('failure', False)]:
                seat = spawn(facts, mode, stdout=subprocess.PIPE, text=True)
                assert select.select([seat.stdout], [], [], 5)[0] and seat.stdout.readline().strip() == 'ready'
                assert allowed() == expected, mode
                seat.terminate()
                seat.wait(timeout=4)
                assert not allowed(), 'provider absent'
            ssh = spawn('sleep', '60')
            scope = record(ssh.pid, sid=SSH, ready='1', REMOTE_HOST='192.0.2.1')
            move(ssh.pid, scope)
            assert allowed(), 'separate classless seatless session did not make local subject UID active'
            move(subject.pid, scope)
            assert not allowed(), 'seatless subject incorrectly counted as local'
            move(subject.pid)
            ssh.terminate()
            ssh.wait(timeout=4)
            scope.rmdir()
            session.terminate()
            session.wait(timeout=4)
            move(subject.pid, MOUNT)
            SCOPE.rmdir()
            assert allowed('suspend'), 'the stock Artix ordinary-suspend rule was not staged'
            print('stock polkit activity and locality gate passed; Artix ordinary suspend still allowed')
        finally:
            for child in reversed(children):
                if child.poll() is None:
                    child.terminate()
                child.communicate(timeout=4)


if __name__ == '__main__':
    main(*sys.argv[1:])

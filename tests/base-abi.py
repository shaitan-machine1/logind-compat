#!/usr/bin/env python3
"""Run only in the cgroup and bus namespace assembled by the fixture runner."""
import errno
import os
from pathlib import Path
import select
import socket
import subprocess as sp
import ctypes as c
import sys
import tempfile

from fixture_scopes import MOUNT, SID, SCOPE, SSH, attributes, member_command, move, record, require_fixture

PROBE = '/probe'
SETUID = ['setpriv', '--reuid=1000', '--regid=1000', '--clear-groups']


def run(mode):
    require_fixture()
    assert os.path.ismount('/run') and os.path.ismount('/sys') and not Path('/run/dbus/system_bus_socket').exists()
    children = []

    def start(args, **kwargs):
        child = sp.Popen(args, text=True, stdout=sp.PIPE, **kwargs)
        children.append(child)
        return child

    def line(child):
        assert select.select([child.stdout], [], [], 5)[0], child.args
        result = child.stdout.readline().strip()
        assert result, (child.args, child.poll())
        return result

    def command(child):
        child.stdin.write('\n')
        child.stdin.flush()
        return line(child)

    with tempfile.TemporaryDirectory(dir='/run', prefix='base-abi-') as name:
        work = Path(name)
        work.chmod(0o755)

        def broker(which):
            conf = work / (which + '.conf')
            address = 'unix:path=' + str(work / which)
            conf.write_text(f'''<busconfig><type>system</type><listen>{address}</listen>
<auth>EXTERNAL</auth><policy context="default"><allow user="*"/><allow own="*"/>
<allow send_destination="*"/><allow receive_sender="*"/>
<deny own="org.SGLogin.Fixture.Console"/></policy>
<policy at_console="true"><allow own="org.SGLogin.Fixture.Console"/></policy>
</busconfig>''')
            process = start(['dbus-daemon', '--nofork', '--config-file=' + str(conf), '--print-address=1'])
            assert line(process).startswith(address)
            (work / which).chmod(0o777)
            return address

        try:
            system, user = broker('system'), broker('user')
            os.environ['DBUS_SYSTEM_BUS_ADDRESS'] = system
            os.environ['DBUS_SESSION_BUS_ADDRESS'] = user
            child = start([PROBE, 'hold'], stdin=sp.PIPE)
            unique = line(child)
            record(child.pid, ready='1', XDG_SEAT='seat0', XDG_SESSION_CLASS='user')
            move(child.pid)
            snap = start([PROBE, 'snapshot', str(child.pid), unique, str(int(mode == 'artix'))], stdin=sp.PIPE)
            assert line(snap) == 'captured'
            service = MOUNT / 'sessiond/user/1000/service'
            service.mkdir()
            move(child.pid, service)
            sp.run([PROBE, 'unavailable', str(child.pid), str(errno.ENXIO), '1'], check=True, timeout=6)
            # Both sleep/exit and membership removal occur before the first getter.
            child.stdin.close()
            assert child.wait(timeout=6) == 0
            SCOPE.rmdir()
            replacement = None
            if mode == 'artix':
                replacement = start([PROBE, 'reuse', str(child.pid)], stdin=sp.PIPE,
                                    env=dict(os.environ, SGLOGIN_REUSE_FIXTURE='1'))
                assert int(line(replacement)) == child.pid
                other = record(child.pid, sid=SSH, uid=1001, ready='1')
                move(child.pid, other)
            snap.stdin.write('\n')
            snap.stdin.close()
            assert snap.wait(timeout=6) == 0
            if replacement:
                replacement.stdin.write('\n')
                replacement.stdin.close()
                assert replacement.wait(timeout=6) == 0
                other.rmdir()

            subject = start([PROBE, 'hold'], stdin=sp.PIPE)
            line(subject)
            record(subject.pid, ready='1', XDG_SEAT='seat0', XDG_SESSION_CLASS='user')
            move(subject.pid)
            os.setxattr(SCOPE, 'user.scoped.attributes', b'intentionally broken fixture')
            sp.run([PROBE, 'unavailable', str(subject.pid), str(errno.EIO), '1'], check=True, timeout=6)
            attrs = {'ready': '1', 'XDG_SEAT': 'seat0', 'XDG_SESSION_CLASS': 'user'}
            attributes(SCOPE, attrs)
            sp.run([PROBE, 'unavailable', str(os.getpid()), str(errno.ENXIO), '0'], check=True, timeout=6)

            def chosen(scope=None, env=None, explicit=False):
                cmd = [PROBE, 'bus'] + (['explicit'] if explicit else [])
                if scope:
                    cmd = member_command(cmd, scope)
                return sp.check_output(cmd, env=env, text=True, timeout=6).strip().split(',')[0]

            assert chosen() == system
            assert chosen(SCOPE) == user
            assert chosen(service) == user
            assert chosen(SCOPE, explicit=True) == system
            assert chosen(SCOPE, dict(os.environ, DBUS_STARTER_BUS_TYPE='system', DBUS_STARTER_ADDRESS=user)) == system
            assert chosen(None, dict(os.environ, DBUS_STARTER_ADDRESS=user)) == user
            assert chosen(service, dict(os.environ, DBUS_SESSION_BUS_ADDRESS='unix:path=/run/absent')).startswith('errno ')
            sdk = c.CDLL('/compat-lib/libelogind.so.0')
            libc = c.CDLL(None)
            libc.free.argtypes = (c.c_void_p,)
            a, b = socket.socketpair()
            with a, b:
                move(os.getpid())
                try:
                    for lookup in (sdk.sd_peer_get_session, sdk.sd_peer_get_slice, sdk.sd_peer_get_user_slice):
                        value = c.c_void_p()
                        assert lookup(a.fileno(), c.byref(value)) == 0
                        assert c.string_at(value) == SID.encode()
                        libc.free(value)
                    uid = c.c_uint()
                    assert sdk.sd_peer_get_owner_uid(a.fileno(), c.byref(uid)) == 0 and uid.value == 1000
                    move(os.getpid(), service)
                    assert sdk.sd_peer_get_session(a.fileno(), c.byref(value)) == -errno.ENXIO
                    assert sdk.sd_peer_get_owner_uid(a.fileno(), c.byref(uid)) == 0 and uid.value == 1000
                finally:
                    move(os.getpid(), MOUNT)
                assert sdk.sd_peer_get_owner_uid(a.fileno(), c.byref(uid)) == -errno.ENXIO
                assert sdk.sd_peer_get_session(-1, c.byref(value)) == -errno.EBADF
            routing = start([PROBE, 'default'], stdin=sp.PIPE)
            for scope, address in [(MOUNT, system), (SCOPE, user), (service, user), (MOUNT, system)]:
                move(routing.pid, scope)
                assert command(routing).split(',')[0] == address
            print('Credential masks, stable snapshots, broker PID fallback, saved errors and bus routing passed')
            if mode != 'artix':
                return

            early = start([*SETUID, PROBE, 'policy'], stdin=sp.PIPE)
            assert line(early) == 'ready' and command(early) == 'denied'
            assert not Path('/run/systemd/seats').exists()
            compat = start(['/compat'])
            name = ['dbus-send', '--bus=' + system, '--print-reply', '--dest=org.freedesktop.DBus',
                    '/org/freedesktop/DBus', 'org.freedesktop.DBus.NameHasOwner',
                    'string:org.freedesktop.login1']
            for _ in range(100):
                assert compat.poll() is None, 'logind-compatd exited before claiming login1'
                if 'boolean true' in sp.check_output(name, text=True, timeout=5):
                    break
                select.select([], [], [], .02)
            else:
                raise AssertionError('logind-compatd did not acquire login1')
            assert Path('/run/systemd/seats').is_dir()
            fresh = start([*SETUID, PROBE, 'policy'], stdin=sp.PIPE)
            assert line(fresh) == 'ready' and command(fresh) == 'allowed'
            assert command(early) == 'denied'
            reload = ['dbus-send', '--bus=' + system, '--print-reply', '--dest=org.freedesktop.DBus',
                      '/org/freedesktop/DBus', 'org.freedesktop.DBus.ReloadConfig']
            sp.run(reload, check=True, timeout=5, stdout=sp.DEVNULL)
            assert command(early) == 'allowed'
            os.setxattr(SCOPE, 'user.scoped.attributes', b'intentionally broken fixture')
            count = sp.check_output([*SETUID, PROBE, 'count'], text=True, timeout=5).strip()
            assert int(count) == -errno.EIO, count
            failed = start([*SETUID, PROBE, 'policy'], stdin=sp.PIPE)
            assert failed.wait(timeout=5) != 0, 'stock Artix D-Bus accepted Hello after a read error'
            sp.run(reload, check=True, timeout=5, stdout=sp.DEVNULL)
            assert command(early) == 'allowed', 'failed policy refresh lost the previous policy'
            attributes(SCOPE, {'ready': '1'})
            seatless = start([*SETUID, PROBE, 'policy'], stdin=sp.PIPE)
            assert line(seatless) == 'ready' and command(seatless) == 'denied'
            attributes(SCOPE, attrs)
            sp.run(reload, check=True, timeout=5, stdout=sp.DEVNULL)
            assert command(fresh) == 'allowed'
            print('Stock D-Bus marker, new/existing policy, reload and read-error paths passed')

            # Only the custom PAM service and limits file are given to pam_start_confdir.
            pam = work / 'pam'
            pam.mkdir()
            limit = work / 'limits.conf'
            limit.write_text('tester hard maxlogins 2\n')
            (pam / 'fixture').write_text(f'session required /usr/lib/security/pam_limits.so conf={limit}\n')
            second = record(subject.pid, sid='f' + SID[1:], ready='1', XDG_SESSION_CLASS='user')
            def status():
                return int(sp.check_output([PROBE, 'pam', str(pam), 'tester'], text=True, timeout=6).strip())
            assert status() != 0, 'stock pam_limits failed to reject excess login'
            subject.stdin.close()
            assert subject.wait(timeout=6) == 0
            assert status() != 0, 'stock PAM stopped counting a public scope after master exit'
            attributes(second, {'ready': '1', 'REMOTE_HOST': '192.0.2.1'})
            assert status() == 0, 'stock PAM counted a missing class or failed to load'
            attributes(second, {'XDG_SESSION_CLASS': 'user'})
            assert status() == 0, 'stock PAM counted an unpublished scope'
            limit.write_text('* hard maxsyslogins 2\n')
            attributes(second, {'ready': '1'})
            third = record(os.getpid(), sid='a' + SID[1:], ready='1')
            assert status() != 0, 'stock PAM did not count classless scopes for maxsyslogins'
            third.rmdir()
            assert status() == 0, 'stock PAM counted a scope after deletion'
            print('Stock pam_limits per-user/raw counts, class absence, and public scope lifetime passed')
        finally:
            for child in reversed(children):
                if child.poll() is None:
                    child.terminate()
                child.wait(timeout=6)


if __name__ == '__main__':
    run(sys.argv[1])

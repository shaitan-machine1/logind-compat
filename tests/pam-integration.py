#!/usr/bin/env python3
"""Private sessiond including its non-recursive manager applied to stock PAM."""
import ctypes as c
import errno
import os
from pathlib import Path
import select
import subprocess as sp
import time

from fixture_scopes import MOUNT, member_command, require_fixture

NATIVE = Path('/sessiond-fixture')
WORK = Path('/run/sessiond-stage')
PAM = Path('/etc/pam.d')


def wait(test, detail):
    until = time.monotonic() + 10
    while time.monotonic() < until:
        if test():
            return
        time.sleep(.025)
    raise AssertionError(detail)


def main():
    require_fixture()
    assert os.path.ismount(PAM) and os.path.ismount('/run')
    assert not Path('/run/dbus/system_bus_socket').exists()
    WORK.mkdir(mode=0o755)
    (WORK / 'empty').mkdir()
    (WORK / 'limits').write_text('tester hard maxlogins 4\n')
    (WORK / 'banner').write_text('Disposable SGLogin session banner\n')
    conf = WORK / 'sessiond.conf'
    conf.write_text(f'''cgroup_root = "{MOUNT}"
runtime_parent = "{WORK}/runtime"
state_dir = "{WORK}/state"
[session]
close_grace = "100ms"
[session.shutdown]
mode = "scope"
master_timeout = "100ms"
scope_timeout = "200ms"
[user_service_manager]
min_uid = 1000
launcher = "{NATIVE}/sessiond-user-launcher"
ready_timeout = "5s"
[user_service_manager.shutdown]
mode = "master"
master_timeout = "200ms"
scope_timeout = "200ms"
''')
    bus_file = WORK / 'bus.conf'
    address = f'unix:path={WORK}/bus'
    bus_file.write_text(f'''<busconfig><type>system</type><listen>{address}</listen>
<auth>EXTERNAL</auth><policy context="default"><allow user="*"/><allow own="*"/>
<allow send_destination="*"/><allow receive_sender="*"/></policy>
<include>{NATIVE}/sessiond-policy.conf</include></busconfig>''')
    os.environ['DBUS_SYSTEM_BUS_ADDRESS'] = address
    sdk = c.CDLL('/compat-lib/libelogind.so.0')
    libc = c.CDLL(None)
    libc.free.argtypes = (c.c_void_p,)
    sdk.sd_login_monitor_new.argtypes = (c.c_char_p, c.POINTER(c.c_void_p))
    sdk.sd_login_monitor_get_fd.argtypes = (c.c_void_p,)
    sdk.sd_login_monitor_flush.argtypes = (c.c_void_p,)
    sdk.sd_login_monitor_unref.argtypes = (c.c_void_p,)
    sdk.sd_login_monitor_unref.restype = c.c_void_p
    children = []
    monitor = c.c_void_p()

    def reply(argv, **kwargs):
        proc = sp.Popen(argv, stdout=sp.PIPE, text=True, **kwargs)
        children.append(proc)
        return proc

    def line(proc):
        assert select.select([proc.stdout], [], [], 12)[0], proc.args
        value = proc.stdout.readline().strip()
        assert value, (proc.args, proc.poll())
        return value

    def getter(method, sid, expected):
        result = c.c_void_p()
        r = getattr(sdk, method)(sid.encode(), c.byref(result))
        if isinstance(expected, int):
            assert r == expected and not result.value, (method, r)
        else:
            assert r == 0 and c.string_at(result).decode() == expected, (method, r)
            libc.free(result)

    def open_session(kind):
        child = reply(['/probe', 'pam', str(PAM), 'tester', kind], stdin=sp.PIPE, stderr=sp.PIPE)
        assert line(child) == '0', child.stderr.read()
        sid, runtime = child.stdout.readline().split()
        assert len(sid) == 32 and runtime == str(WORK / 'runtime/1000'), (sid, runtime)
        assert select.select([child.stderr], [], [], 5)[0]
        assert child.stderr.readline() == 'Disposable SGLogin session banner\n'
        return child, sid, Path(runtime)

    def close_session(child):
        child.stdin.write('\n')
        child.stdin.close()
        assert child.wait(timeout=10) == 0, child.stderr.read()
        assert child.stderr.read() == '', 'unexpected extra banner or PAM diagnostics'

    try:
        bus = reply(['dbus-daemon', '--nofork', '--config-file=' + str(bus_file), '--print-address=1'])
        assert line(bus).startswith(address)
        (WORK / 'bus').chmod(0o777)
        control = MOUNT / 'fixture-daemon'
        control.mkdir()
        read_fd, write_fd = os.pipe()
        try:
            daemon = sp.Popen(member_command([str(NATIVE / 'sessiond'), '--config', str(conf),
                                              '--ready-fd', str(write_fd)], control), pass_fds=(write_fd,))
            children.append(daemon)
        finally:
            os.close(write_fd)
        try:
            assert select.select([read_fd], [], [], 10)[0], 'sessiond did not notify readiness'
            assert os.read(read_fd, 1) == b'\n' and daemon.poll() is None
        finally:
            os.close(read_fd)
        assert sdk.sd_get_sessions(None) == 0
        assert sdk.sd_login_monitor_new(b'session', c.byref(monitor)) == 0
        fd = sdk.sd_login_monitor_get_fd(monitor)
        assert select.select([fd], [], [], 5)[0], 'monitor did not enroll'
        assert sdk.sd_login_monitor_flush(monitor) == 0
        greetd, graphical, runtime = open_session('greetd')
        assert select.select([fd], [], [], 5)[0], 'native SessionNew did not invalidate the monitor'
        assert sdk.sd_login_monitor_flush(monitor) == 0
        manager = runtime / 'manager-instance'
        original = manager.read_text()
        assert sdk.sd_get_sessions(None) == 1, 'manager added a synthetic session'
        getter('sd_session_get_class', graphical, 'user')
        ssh, ssh_id, _ = open_session('ssh')
        vt, vt_id, _ = open_session('vt')
        assert sdk.sd_get_sessions(None) == 3 and manager.read_text() == original
        for sid in (ssh_id, vt_id):
            getter('sd_session_get_class', sid, -errno.ENODATA)
        getter('sd_session_get_remote_host', ssh_id, '192.0.2.1')
        getter('sd_session_get_tty', vt_id, 'tty12')
        for child in (vt, ssh, greetd):
            close_session(child)
        wait(lambda: sdk.sd_get_sessions(None) == 0 and not manager.exists(), 'scope/manager cleanup')
        print('Native PAM publication, stock limits and MOTD, and private manager startup/reuse/drain passed')
    finally:
        if monitor.value:
            sdk.sd_login_monitor_unref(monitor)
        for child in reversed(children):
            if child.poll() is None:
                child.terminate()
            try:
                child.wait(timeout=10)
            except sp.TimeoutExpired:
                child.kill()
                child.wait(timeout=10)


if __name__ == '__main__':
    main()

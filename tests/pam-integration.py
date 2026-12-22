#!/usr/bin/env python3
"""Private sessiond including its non-recursive manager applied to stock PAM."""
from collections import deque
import ctypes as c
import errno
import os
from pathlib import Path
import pty
import select
import socket
import subprocess as sp
import sys
import threading
import time

from fixture_scopes import MOUNT, member_command, require_fixture

NATIVE = Path('/sessiond-fixture')
WORK = Path('/run/sessiond-stage')
PAM = Path('/etc/pam.d')
SHARED = Path('/run/user/1000')


def wait(test, detail, timeout=10):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        if test():
            return
        time.sleep(.025)
    raise AssertionError(detail)


def main():
    require_fixture()
    assert os.path.ismount(PAM) and os.path.ismount('/run')
    assert not Path('/run/dbus/system_bus_socket').exists()
    if (NATIVE / 'packaged-launcher').exists():
        assert Path('/usr/libexec/user-service-manager').read_bytes() == (NATIVE / 'manager').read_bytes()
    WORK.mkdir(mode=0o755)
    (WORK / 'empty').mkdir()
    (WORK / 'limits').write_text('tester hard maxlogins 4\n')
    (WORK / 'banner').write_text('Disposable SGLogin session banner\n')
    conf = WORK / 'sessiond.conf'
    conf.write_text(f'''cgroup_root = "{MOUNT}"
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
    bus_path = Path('/run/dbus/system_bus_socket')
    bus_path.parent.mkdir()
    address = f'unix:path={bus_path}'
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
    syslog = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
    syslog.bind('/dev/log')
    Path('/dev/log').chmod(0o666)
    syslog.settimeout(.1)
    logged = deque(maxlen=80)
    logging_done = threading.Event()

    def collect_syslog():
        while not logging_done.is_set():
            try:
                logged.append(syslog.recv(4096).decode(errors='replace'))
            except TimeoutError:
                pass

    logger = threading.Thread(target=collect_syslog, daemon=True)
    logger.start()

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
        assert len(sid) == 32 and runtime == str(SHARED), (sid, runtime)
        assert Path(runtime).is_mount() and (Path('/run/session') / sid).is_mount()
        assert select.select([child.stderr], [], [], 5)[0]
        assert child.stderr.readline() == 'Disposable SGLogin session banner\n'
        return child, sid, Path(runtime)

    def inspect_frontends():
        def observe(read, descriptor):
            end = time.monotonic() + 10
            output = b''
            while time.monotonic() < end and select.select([descriptor], [], [], max(0, end - time.monotonic()))[0]:
                try:
                    chunk = read()
                except OSError as error:
                    if error.errno != errno.EIO:
                        raise
                    break  # Linux PTY master after last close of the slave.
                if not chunk:
                    break
                output += chunk
                if b'sglogin-observer ' in output and b'\n' in output.split(b'sglogin-observer ', 1)[1]:
                    sid, klass = output.split(b'sglogin-observer ', 1)[1].splitlines()[0].split()
                    assert klass == b'absent' and len(sid) == 32, output
                    assert output.count(b'Disposable SGLogin session banner') == 1, output
                    return sid.decode()
            raise AssertionError(output)

        home = Path('/home/test')
        home.mkdir(mode=0o700)
        os.chown(home, 1000, 1000)
        master, slave = pty.openpty()
        try:
            vt = sp.Popen(['/usr/bin/login', '-p', '-f', 'tester'], start_new_session=True,
                          stdin=slave, stdout=slave, stderr=slave)
            children.append(vt)
            sid = observe(lambda: os.read(master, 4096), master)
            getter('sd_session_get_class', sid, -errno.ENODATA)
            tty = c.c_void_p()
            assert sdk.sd_session_get_tty(sid.encode(), c.byref(tty)) == 0
            assert b'pts/' in c.string_at(tty), c.string_at(tty)
            libc.free(tty)
            os.write(master, b'close\n')
            assert vt.wait(timeout=10) == 0
        finally:
            os.close(slave)
            os.close(master)
        wait(lambda: sdk.sd_get_sessions(None) == 0 and not (Path('/run/session') / sid).exists(),
             'stock login scope and local runtime cleanup')
        # A quick login can close before a snapshot sees it. Shared teardown
        # must not depend on the ten-second maintenance sweep.
        wait(lambda: not SHARED.exists(), 'stock login shared runtime and manager cleanup', timeout=5)

        # All sockets and keys below are private to the disposable test. No
        # host sshd configuration, agent, credentials or network are visible.
        sp.run(['ip', 'link', 'set', 'lo', 'up'], check=True, timeout=5)
        for name in ('host', 'client'):
            sp.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', str(WORK / name)], check=True, timeout=5)
        port = 48522
        known_hosts = WORK / 'known_hosts'
        known_hosts.write_text(f'[127.0.0.1]:{port} ' + (WORK / 'host.pub').read_text())
        ssh_conf = WORK / 'sshd.conf'
        ssh_conf.write_text(f'''Port {port}
ListenAddress 127.0.0.1
HostKey {WORK}/host
PidFile {WORK}/sshd.pid
AuthorizedKeysFile {WORK}/client.pub
StrictModes no
UsePAM yes
UseDNS no
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
AllowUsers tester
PrintMotd no
''')
        (Path('/var/empty')).mkdir(exist_ok=True)
        server = sp.Popen(['/usr/bin/sshd', '-D', '-e', '-f', str(ssh_conf)])
        children.append(server)

        def listening():
            assert server.poll() is None, 'fixture sshd failed'
            try:
                with socket.create_connection(('127.0.0.1', port), timeout=.2):
                    return True
            except OSError:
                return False

        wait(listening, 'private SSH listener')
        client = sp.Popen(['ssh', '-F', '/dev/null', '-tt', '-o', 'IdentitiesOnly=yes',
                           '-o', 'BatchMode=yes', '-o', 'StrictHostKeyChecking=yes',
                           '-o', f'UserKnownHostsFile={known_hosts}', '-i', str(WORK / 'client'),
                           '-p', str(port), 'tester@127.0.0.1'], stdin=sp.PIPE,
                          stdout=sp.PIPE, stderr=sp.STDOUT)
        children.append(client)
        sid = observe(lambda: os.read(client.stdout.fileno(), 4096), client.stdout.fileno())
        getter('sd_session_get_class', sid, -errno.ENODATA)
        getter('sd_session_get_remote_host', sid, '127.0.0.1')
        client.stdin.write(b'close\n')
        client.stdin.close()
        assert client.wait(timeout=10) == 0
        wait(lambda: sdk.sd_get_sessions(None) == 0 and not (Path('/run/session') / sid).exists(),
             'stock SSH scope and local runtime cleanup')
        wait(lambda: not SHARED.exists(), 'stock SSH shared runtime and manager cleanup', timeout=5)
        print('Stock login on a private PTY and stock loopback SSH publish no class')

    def close_session(child):
        child.stdin.write('\n')
        child.stdin.close()
        assert child.wait(timeout=10) == 0, child.stderr.read()
        assert child.stderr.read() == '', 'unexpected extra banner or PAM diagnostics'

    control = MOUNT / 'fixture-daemon'

    def start_daemon():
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
        return daemon

    def sampled(fd, count):
        assert sdk.sd_get_sessions(None) == count
        assert sdk.sd_login_monitor_flush(monitor) == 0
        return not select.select([fd], [], [], 0)[0]

    try:
        bus = reply(['dbus-daemon', '--nofork', '--config-file=' + str(bus_file), '--print-address=1'])
        assert line(bus).startswith(address)
        bus_path.chmod(0o777)
        control.mkdir()
        daemon = start_daemon()
        assert sdk.sd_get_sessions(None) == 0
        assert sdk.sd_login_monitor_new(b'session', c.byref(monitor)) == 0
        fd = sdk.sd_login_monitor_get_fd(monitor)
        assert select.select([fd], [], [], 5)[0], 'monitor did not enroll'
        wait(lambda: sampled(fd, 0), 'consume initial monitor invalidation')
        greetd, graphical, runtime = open_session('greetd')
        assert select.select([fd], [], [], 5)[0], 'native SessionNew did not invalidate the monitor'
        assert sdk.sd_login_monitor_flush(monitor) == 0
        manager = runtime / 'manager-instance'
        wait(manager.exists, 'asynchronous manager readiness')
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
        wait(lambda: sdk.sd_get_sessions(None) == 0 and not SHARED.exists(), 'scope/manager cleanup')
        print('Native PAM publication, stock limits and MOTD, and private manager startup/reuse/drain passed')

        # Querying is containment-derived, not a cache of lifecycle signals.
        # Leave while the sender is down, then refresh on owner replacement.
        wait(lambda: sampled(fd, 0), 'consume outstanding lifecycle invalidations')
        offline, _, _ = open_session('greetd')
        assert select.select([fd], [], [], 5)[0], 'missing invalidation for the offline-close login'
        wait(lambda: sampled(fd, 1), 'consume the login invalidation')
        daemon.terminate()
        assert daemon.wait(timeout=5) == 0
        assert select.select([fd], [], [], 5)[0], 'missing invalidation on owner loss'
        wait(lambda: sampled(fd, 1), 'read live login without the daemon')
        close_session(offline)
        assert sdk.sd_get_sessions(None) == 0 and SHARED.is_mount()
        daemon = start_daemon()
        assert select.select([fd], [], [], 5)[0], 'missing invalidation after owner replacement'
        wait(lambda: sampled(fd, 0), 'refresh inventory after unannounced close')
        wait(lambda: not SHARED.exists(), 'reconcile shared mount after daemon restart')
        print('Monitor owner loss/replacement and inventory recovery after offline close passed')
        inspect_frontends()
    finally:
        if sys.exc_info()[0]:
            print(*tuple(logged), sep='\n', file=sys.stderr, flush=True)
            for path in sorted((MOUNT / 'sessiond').glob('1000/**/*')):
                try:
                    print(path, os.listxattr(path), (path / 'cgroup.events').read_text(), file=sys.stderr)
                except (FileNotFoundError, NotADirectoryError):
                    pass
            for path in (Path('/run/session'), Path('/run/user')):
                if path.is_dir():
                    print(path, [(p.name, p.is_mount()) for p in path.iterdir()], file=sys.stderr)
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
        logging_done.set()
        logger.join(timeout=1)
        syslog.close()


if __name__ == '__main__':
    main()

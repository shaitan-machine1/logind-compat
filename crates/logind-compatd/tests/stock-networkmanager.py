#!/usr/bin/env python3
"""Run the stock NetworkManager binary against a private login1 bus/backend.

Use a disposable root mount/PID/network namespace, an empty /sys and /run,
no host /var or /etc, and a fixture passwd entry for uid 1000 named tester.
Supply the tested NetworkManager, compatd, seat-powerd and facts-fixture
binaries. Set the fixture loader path for stock libnm and the tested SDK.
"""
import os
from pathlib import Path
import select
import shlex
import subprocess
import sys
import tempfile
import time

import dbus

LOGIN = 'org.freedesktop.login1'
NM = 'org.freedesktop.NetworkManager'


def wait(test, message, timeout=8):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if test():
            return
        time.sleep(.02)
    raise AssertionError(message)


def inhibit_check(root, bus, label, started, release, transition):
    wait(started.exists, f'{label} did not start the power daemon service')
    until = time.monotonic() + .35
    while time.monotonic() < until:
        assert not bus.name_has_owner(LOGIN) and not bus.name_has_owner(NM)
        assert not (root / 'nm.log').exists(), 'NetworkManager started before power readiness'
        assert transition.poll() is None
        time.sleep(.02)
    release.touch()
    assert transition.wait(timeout=7) == 0
    assert bus.name_has_owner(LOGIN)
    wait(lambda: bus.name_has_owner(NM), 'NetworkManager did not start after power readiness')
    system_name = 'org.SGLogin.SeatPowerd.System'
    assert bus.get_name_owner('org.SGLogin.SeatPowerd') == bus.get_name_owner(system_name)
    power = bus.get_object(system_name, '/org/SGLogin/SeatPowerd/System', introspect=False)
    system = dbus.Interface(power, system_name)
    wait(lambda: any(tuple(row) == ('sleep', 'NetworkManager',
                                    'NetworkManager needs to turn off networks', 'delay')
                     for row in system.ListInhibitors()), 'first NetworkManager inhibitor missing')
    text = (root / 'nm.log').read_text()
    assert text.count('inhibit: taking sleep inhibitor') == 1 and 'inhibit: failed' not in text
    assert not (root / 'effects').exists(), 'unexpected power effect'
    print(f'{label} held login1 and stock NetworkManager until native power was ready; first inhibitor succeeded')


def delayed_power_command(root, native, started, release):
    args = [native, '--bus-address', os.environ['DBUS_SYSTEM_BUS_ADDRESS'],
            '--control-socket', str(root / 'power.sock'), '--fixture', str(root), '--ready-fd', '3']
    return (f'touch {shlex.quote(str(started))}\n'
            f'while [ ! -f {shlex.quote(str(release))} ]; do sleep .02; done\n'
            'exec ' + shlex.join(args) + '\n')


def nm_command(root, networkmanager):
    return [networkmanager, '--debug', '--log-level=TRACE', '--log-domains=ALL',
            '--config=' + str(root / 'nm.conf'), '--pid-file=' + str(root / 'nm.pid')]


def check_dinit_startup(root, spawn, bus, networkmanager, compat, native):
    src = root / 'sv'
    src.mkdir()
    started, release = root / 'starting-powerd', root / 'release-powerd'
    power = root / 'run-powerd'
    power.write_text('#!/bin/sh\nset -eu\n' + delayed_power_command(root, native, started, release))
    power.chmod(0o755)
    (src / 'seat-powerd').write_text(f'type = process\ncommand = {power}\n'
                                   'ready-notification = pipefd:3\nstart-timeout = 5\n')
    (src / 'logind-compat').write_text(f'type = process\ncommand = {compat} --ready-fd 3\n'
                                      'depends-on = seat-powerd\nready-notification = pipefd:3\n')
    (src / 'logind').write_text('type = internal\ndepends-on = logind-compat\n')
    (src / 'NetworkManager').write_text('type = process\ncommand = ' + ' '.join(nm_command(root, networkmanager))
                                       + f'\ndepends-on = logind\nlogfile = {root / "nm.log"}\n')
    (src / 'boot').write_text('type = internal\n')
    socket = root / 'control'
    dinit = spawn('/dinit-tools/dinit', '--user', '-p', socket, '-d', src)
    wait(socket.exists, 'private dinit supervisor did not start')
    ctl = ['/dinit-tools/dinitctl', '--user', '-p', socket]
    try:
        transition = spawn(*ctl, 'start', 'NetworkManager')
        inhibit_check(root, bus, 'dinit', started, release, transition)
    finally:
        subprocess.run([*ctl, 'shutdown'], check=True, timeout=5)
        dinit.wait(timeout=5)


def check_startup(root, spawn, bus, networkmanager, compat, native):
    """Exercise real s6 notifications with a deliberately late power daemon."""
    scan = root / 'scan'
    scan.mkdir()
    src = root / 'sv'
    live = root / 'live'
    compiled = root / 'compiled'
    started, release = root / 'starting-powerd', root / 'release-powerd'

    def service(name, command, after=None, ready=False):
        path = src / name
        path.mkdir(parents=True)
        (path / 'type').write_text('longrun\n')
        (path / 'timeout-up').write_text('5000\n')
        if ready:
            (path / 'notification-fd').write_text('3\n')
        if after:
            (path / 'dependencies.d').mkdir()
            (path / 'dependencies.d' / after).touch()
        run = path / 'run'
        run.write_text('#!/bin/sh\nset -eu\n' + command)
        run.chmod(0o755)

    service('seat-powerd', delayed_power_command(root, native, started, release), ready=True)
    service('logind-compat', 'exec ' + shlex.join([compat, '--ready-fd', '3']) + '\n',
            after='seat-powerd', ready=True)
    service('NetworkManager', f'exec >{shlex.quote(str(root / "nm.log"))} 2>&1\n'
            'exec ' + shlex.join(nm_command(root, networkmanager)) + '\n', after='logind-compat')
    subprocess.run(['s6-rc-compile', compiled, src], check=True, timeout=5)
    spawn('s6-svscan', scan)
    wait(lambda: (scan / '.s6-svscan/control').exists(), 'private s6 supervisor did not start')
    subprocess.run(['s6-rc-init', '-c', compiled, '-l', live, scan], check=True, timeout=5)
    try:
        transition = spawn('s6-rc', '-l', live, '-t', '6000', '-u', 'change', 'NetworkManager')
        inhibit_check(root, bus, 's6', started, release, transition)
    finally:
        subprocess.run(['s6-rc', '-l', live, '-t', '3000', '-da', 'change'], check=True, timeout=5)
        subprocess.run(['s6-svscanctl', '-t', scan], check=True, timeout=5)


def main(networkmanager, compat, native, facts, mode='default'):
    assert os.geteuid() == 0 and os.path.ismount('/run') and os.path.ismount('/sys')
    assert {node.name for node in Path('/sys').iterdir()} == {'fs'}, 'host sysfs must not be visible'
    assert all(row.split(':', 1)[0].strip() == 'lo'
               for row in Path('/proc/net/dev').read_text().splitlines()[2:]), 'host network must not be visible'
    with tempfile.TemporaryDirectory(dir='/run', prefix='nm-gate-') as tmp:
        root = Path(tmp)
        (root / 'power').mkdir()
        for name, value in [('state', 'mem'), ('mem_sleep', '[s2idle]'), ('wakeup_count', '42')]:
            (root / 'power' / name).write_text(value)
        (root / 'nm.conf').write_text('[main]\nplugins=keyfile\ndns=none\nrc-manager=unmanaged\n'
                                     '[connectivity]\nenabled=false\n[logging]\nlevel=TRACE\n')
        # NetworkManager checks for the directory at startup before opening the monitor.
        Path('/run/systemd/seats').mkdir(parents=True)
        log = root / 'nm.log'
        children = []

        def spawn(*args, **kwargs):
            child = subprocess.Popen(args, **kwargs)
            children.append(child)
            return child

        try:
            broker = spawn('dbus-daemon', '--session', '--nofork', '--print-address=1',
                           '--address=unix:path=' + tmp + '/bus', stdout=subprocess.PIPE, text=True)
            assert select.select([broker.stdout], [], [], 5)[0]
            address = broker.stdout.readline().strip()
            assert address.startswith('unix:path=' + tmp + '/bus')
            os.environ['DBUS_SYSTEM_BUS_ADDRESS'] = address
            os.environ['FIXTURE_BUS'] = address
            bus = dbus.bus.BusConnection(address)
            empty = spawn(facts, 'empty')
            spawn(facts, 'effective')
            if mode == 's6-startup':
                check_startup(root, spawn, bus, networkmanager, compat, native)
                return
            if mode == 'dinit-startup':
                check_dinit_startup(root, spawn, bus, networkmanager, compat, native)
                return
            assert mode == 'default'
            spawn(native, '--bus-address', address, '--control-socket', str(root / 'power.sock'),
                  '--fixture', tmp, '--inhibit-delay-ms', '3000')
            compatd = spawn(compat)
            names = [LOGIN, 'org.SGLogin.SeatPowerd.System', 'org.SGLogin.Sessiond1', 'org.SGLogin.SeatContextd']
            wait(lambda: all(bus.name_has_owner(name) for name in names), 'private providers not ready')
            with log.open('w') as output:
                nm = spawn(networkmanager, '--debug', '--log-level=TRACE', '--log-domains=ALL',
                           '--config=' + str(root / 'nm.conf'), '--pid-file=' + str(root / 'nm.pid'),
                           stdout=output, stderr=subprocess.STDOUT)
            wait(lambda: bus.name_has_owner(NM), 'stock NetworkManager did not start')
            login = bus.get_object(LOGIN, '/org/freedesktop/login1', introspect=False)
            manager = dbus.Interface(login, LOGIN + '.Manager')
            props = dbus.Interface(login, 'org.freedesktop.DBus.Properties')
            delay = lambda: props.Get(LOGIN + '.Manager', 'DelayInhibited') == 'sleep'
            wait(delay, 'NetworkManager did not take a sleep-delay FD')
            settings = dbus.Interface(bus.get_object(NM, '/org/freedesktop/NetworkManager/Settings'), NM + '.Settings')
            uuid = '7581aa2f-3b83-4292-85c9-6d1d824590d8'
            settings.AddConnectionUnsaved({
                'connection': {'id': 'session-monitor-fixture', 'type': 'dummy', 'interface-name': 'sgtest',
                               'autoconnect': dbus.Boolean(False), 'uuid': uuid,
                               'permissions': dbus.Array(['user:tester:'], signature='s')},
                'dummy': {},
            })
            def visibility(enabled):
                for line in log.read_text().splitlines():
                    if uuid in line and 'flags to' in line and '(was ' in line:
                        new, old = line.split('flags to ', 1)[1].split(' (was ', 1)
                        if ('visible' in new) == enabled and ('visible' in old) != enabled:
                            return True
                return False

            empty.terminate()
            empty.wait(timeout=4)
            online = spawn(facts, 'session')
            wait(lambda: visibility(True), 'login did not make the restricted profile visible')
            online.terminate()
            online.wait(timeout=4)
            spawn(facts, 'empty')
            wait(lambda: visibility(False), 'logout did not invalidate restricted profile visibility')

            manager.Suspend(False)
            effects = root / 'effects'
            wait(lambda: effects.exists() and effects.read_text() == 'Suspend\n', 'recorded suspend never ran')
            wait(lambda: delay() and log.read_text().count('inhibit: inhibitor fd is') >= 2,
                 'NetworkManager did not rearm its sleep FD on resume')
            text = log.read_text()
            assert 'received SLEEP signal' in text and 'received RESUME signal' in text
            assert 'inhibit: dropping sleep inhibitor' in text, 'NetworkManager did not release its FD before sleep'

            compatd.terminate()
            compatd.wait(timeout=4)
            spawn(compat)
            wait(lambda: bus.name_has_owner(LOGIN), 'replacement login1 did not start')
            login = bus.get_object(LOGIN, '/org/freedesktop/login1', introspect=False)
            manager = dbus.Interface(login, LOGIN + '.Manager')
            props = dbus.Interface(login, 'org.freedesktop.DBus.Properties')
            wait(lambda: delay() and log.read_text().count('inhibit: inhibitor fd is') >= 3,
                 'NetworkManager did not rearm on login1 owner replacement')
            manager.PowerOff(False)
            wait(lambda: 'received SHUTDOWN signal' in log.read_text(), 'NetworkManager missed shutdown preparation')
            wait(lambda: effects.read_text() == 'Suspend\nPowerOff\n', 'recorded poweroff never ran')
            assert nm.poll() is None
            print('stock NetworkManager session invalidation, sleep-delay, rearm and shutdown passed')
        except BaseException:
            if log.exists():
                print('\n'.join(log.read_text().splitlines()[-100:]), file=sys.stderr)
            raise
        finally:
            for child in reversed(children):
                if child.poll() is None:
                    child.terminate()
                child.communicate(timeout=5)


if __name__ == '__main__':
    main(*sys.argv[1:])

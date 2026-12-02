#!/usr/bin/env python3
"""Test vanilla Niri and Noctalia on nested Wayland with recording effects.

Run in a disposable root mount/PID/network namespace: empty /sys and /run,
no host devices, root and uid/gid 1000 fixture accounts, writable /home, and
stock polkit with the scoped policy. Stage Noctalia assets and Mesa software
rendering. Pass absolute paths to weston, Niri, its default config, Noctalia,
polkitd, facts-fixture, seat-powerd and compatd. A nested output is not a test
of logins, VT or libseat device access, physical display locking, or suspend.
"""
import os
from pathlib import Path
import select
import subprocess
import sys
import time

import dbus
from fixture_scopes import member_command

LOGIN = 'org.freedesktop.login1'
MANAGER = LOGIN + '.Manager'
SESSION = LOGIN + '.Session'
SID = '0123456789abcdef0123456789abcdef'


def wait(test, reason, seconds=12):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        if result := test():
            return result
        time.sleep(.04)
    raise AssertionError(reason)


def main(weston, niri, config, noctalia, polkit, facts, native, compat):
    assert os.geteuid() == 0 and os.path.ismount('/run') and os.path.ismount('/sys')
    assert {node.name for node in Path('/sys').iterdir()} == {'fs'}, 'host sysfs must not be visible'
    root = Path('/run/desktop-fixture')
    root.mkdir(mode=0o755)
    runtime = Path('/run/user/1000')
    home = Path('/home/test')
    for directory in (runtime, home):
        directory.mkdir(parents=True, mode=0o700)
        os.chown(directory, 1000, 1000)
    (root / 'power').mkdir()
    for name, value in [('state', 'mem'), ('mem_sleep', '[s2idle]'), ('wakeup_count', '42')]:
        (root / 'power' / name).write_text(value)
    busconf = root / 'bus.conf'
    busconf.write_text(f'''<busconfig><type>system</type><listen>unix:path={root}/bus</listen>
      <auth>EXTERNAL</auth><policy context="default"><allow user="*"/><allow own="*"/>
      <allow send_destination="*"/><allow receive_sender="*"/></policy></busconfig>''')
    children = []
    user = ['setpriv', '--reuid=1000', '--regid=1000', '--clear-groups']

    def spawn(*argv, **kwargs):
        child = subprocess.Popen(argv, **kwargs)
        children.append(child)
        return child

    def logged(label, *argv, **kwargs):
        with (root / label).open('w') as log:
            return spawn(*member_command([*user, *argv]), stdout=log, stderr=subprocess.STDOUT, **kwargs)

    try:
        broker = spawn('dbus-daemon', '--nofork', '--config-file=' + str(busconf),
                       '--print-address=1', stdout=subprocess.PIPE, text=True)
        assert select.select([broker.stdout], [], [], 5)[0]
        address = broker.stdout.readline().strip()
        assert address.startswith('unix:path=' + str(root / 'bus'))
        (root / 'bus').chmod(0o777)
        env = dict(os.environ, DBUS_SYSTEM_BUS_ADDRESS=address, DBUS_SESSION_BUS_ADDRESS=address,
                   HOME=str(home), XDG_RUNTIME_DIR=str(runtime), XDG_CURRENT_DESKTOP='niri',
                   XDG_SESSION_TYPE='wayland', XDG_SESSION_ID=SID, LIBGL_ALWAYS_SOFTWARE='1')
        bus = dbus.bus.BusConnection(address)
        spawn(polkit, '--no-debug', env=env)
        spawn(facts, 'session', env=dict(env, FIXTURE_BUS=address))
        spawn(facts, 'effective', env=dict(env, FIXTURE_BUS=address))
        spawn(native, '--bus-address', address, '--control-socket', str(root / 'power.sock'),
              '--fixture', str(root), '--inhibit-delay-ms', '6000', env=env)
        names = ['org.freedesktop.PolicyKit1', 'org.SGLogin.Sessiond1', 'org.SGLogin.SeatContextd',
                 'org.SGLogin.SeatPowerd.System']
        wait(lambda: all(bus.name_has_owner(name) for name in names), 'private providers not ready')
        logged('weston', weston, '--backend=headless', '--renderer=pixman', '--shell=kiosk',
               '--no-config', '--idle-time=0', '--socket=parent', env=env)
        wait(lambda: (runtime / 'parent').is_socket(), 'no Weston socket')
        logged('niri', niri, '-c', config, env=dict(env, WAYLAND_DISPLAY='parent'))
        ipc = wait(lambda: next(iter(runtime.glob('niri.wayland-*.sock')), None), 'no Niri IPC socket')
        env.update(WAYLAND_DISPLAY=ipc.name.split('.')[1], NIRI_SOCKET=str(ipc))
        linked = subprocess.check_output([noctalia], env=dict(env, LD_TRACE_LOADED_OBJECTS='1'), text=True)
        assert 'libsdbus-c++.so.2 => /desktop-libs/libsdbus-c++.so.2' in linked, linked
        assert 'libelogind.so.0 => /compat-lib/libelogind.so.0' in linked, linked
        shell_env = dict(env, WAYLAND_DEBUG='1')

        def command(*words):
            result = subprocess.run(member_command([*user, noctalia, 'msg', *words]), env=env, capture_output=True,
                                    text=True, timeout=4)
            assert result.returncode == 0 and result.stdout.strip() == 'ok', result.stdout + result.stderr

        cold = logged('cold', noctalia, env=shell_env)
        cold_log = root / 'cold'
        wait(lambda: 'logind not available on system bus' in cold_log.read_text(), 'no cold-start check')
        spawn(compat, env=env)
        wait(lambda: bus.name_has_owner(LOGIN), 'login1 did not start')
        obj = bus.get_object(LOGIN, '/org/freedesktop/login1', introspect=False)
        manager = dbus.Interface(obj, MANAGER)
        props = dbus.Interface(obj, 'org.freedesktop.DBus.Properties')
        wait(lambda: 'IPC socket at ' in cold_log.read_text(), 'cold Noctalia IPC did not start')
        command('caffeine-enable')
        wait(lambda: 'create_inhibitor(' in cold_log.read_text(), 'no Wayland Caffeine inhibitor')
        command('caffeine-disable')
        wait(lambda: 'zwp_idle_inhibitor_v1#' in cold_log.read_text()
             and any('zwp_idle_inhibitor_v1#' in line and '.destroy(' in line
                     for line in cold_log.read_text().splitlines()), 'Wayland Caffeine inhibitor did not close')
        assert props.Get(MANAGER, 'DelayInhibited') == '', 'cold Noctalia unexpectedly acquired a delay FD'
        cold.terminate()
        cold.wait(timeout=5)

        logged('noctalia', noctalia, env=shell_env)
        shell_log = root / 'noctalia'
        delay = lambda: props.Get(MANAGER, 'DelayInhibited') == 'sleep'
        wait(delay, 'Noctalia did not obtain its sleep delay FD')
        wait(lambda: all(marker in shell_log.read_text() for marker in
                         ('IPC socket at ', 'wl_surface', 'wl_buffer')), 'Noctalia did not draw its initial UI')
        command('log-level-set', 'debug')
        started = time.monotonic()
        manager.Suspend(False)
        effects = root / 'effects'
        wait(effects.exists, 'no recorded suspend')
        duration = time.monotonic() - started
        assert effects.read_text() == 'Suspend\n' and duration < 5.8, 'effect waited for the full delay'
        wait(lambda: delay() and shell_log.read_text().count('sleep delay inhibit acquired') == 2,
             'Noctalia did not rearm its sleep delay FD')
        text = shell_log.read_text()
        wayland_ready = next(line for line in text.splitlines() if 'ext_session_lock_v1#' in line and '.locked()' in line)
        assert text.index(wayland_ready) < text.index('lock screen ready for sleep') < text.index('sleep delay inhibit released')
        obj = bus.get_object(LOGIN, manager.GetSession(SID), introspect=False)
        assert dbus.Interface(obj, 'org.freedesktop.DBus.Properties').Get(SESSION, 'LockedHint')
        print(f'nested Niri/Noctalia: cold owner limitation, Caffeine, lock before release, '
              f'LockedHint and rearm passed ({duration:.2f} s to recorded suspend)')
    except BaseException:
        for label in ['weston', 'niri', 'cold', 'noctalia']:
            if (root / label).exists():
                print(f'{label}:', '\n'.join((root / label).read_text().splitlines()[-35:]), file=sys.stderr)
        raise
    finally:
        for child in reversed(children):
            if child.poll() is None:
                child.terminate()
            child.communicate(timeout=5)


if __name__ == '__main__':
    main(*sys.argv[1:])

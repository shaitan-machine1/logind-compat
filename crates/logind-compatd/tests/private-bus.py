#!/usr/bin/env python3
"""Recording power and authorization fixtures; run with namespace root and disposable /run."""
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time

import dbus
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib
from fixture_scopes import move

LOGIN = 'org.freedesktop.login1'
PATH = '/org/freedesktop/login1'
MG = LOGIN + '.Manager'
PROPS = 'org.freedesktop.DBus.Properties'


def wait(test):
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        if test():
            return
        time.sleep(.015)
    raise AssertionError('fixture timed out')


def must_fail(call):
    try:
        call()
    except dbus.DBusException:
        return
    raise AssertionError('request unexpectedly succeeded')


def tests(compatd, native, facts_fixture, cli):
    assert os.geteuid() == 0 and os.path.ismount('/run')
    DBusGMainLoop(set_as_default=True)
    with tempfile.TemporaryDirectory(dir='/run', prefix='login1-') as tmp:
        root = Path(tmp)
        (root / 'power').mkdir()
        for name, value in [('state', 'mem'), ('mem_sleep', '[s2idle]'), ('wakeup_count', '42')]:
            (root / 'power' / name).write_text(value)
        backlight = root / 'backlights' / 'panel'
        backlight.mkdir(parents=True)
        (backlight / 'brightness').write_text('2')
        (backlight / 'max_brightness').write_text('10')
        bus = subprocess.Popen(['dbus-daemon', '--session', '--nofork', '--print-address=1',
                                '--address=unix:path=' + tmp + '/bus'],
                               stdout=subprocess.PIPE, text=True)
        children = [bus]
        try:
            assert select.select([bus.stdout], [], [], 5)[0]
            address = bus.stdout.readline().strip()
            assert address.startswith('unix:path=' + tmp + '/bus')
            os.environ['DBUS_SYSTEM_BUS_ADDRESS'] = address
            os.environ['FIXTURE_BUS'] = address
            connection = dbus.bus.BusConnection(address)

            def spawn(*argv):
                child = subprocess.Popen(argv)
                children.append(child)
                return child

            def stop(child):
                child.terminate()
                child.wait(timeout=5)
                children.remove(child)

            def start_native():
                child = spawn(native, '--bus-address', address, '--control-socket', str(root / 'power.sock'),
                              '--fixture', tmp, '--inhibit-delay-ms', '2000')
                wait(lambda: connection.name_has_owner('org.SGLogin.SeatPowerd'))
                assert not connection.name_has_owner('org.SGLogin.SeatPowerd.System')
                return child

            def start_compat():
                child = spawn(compatd)
                wait(lambda: connection.name_has_owner(LOGIN))
                return child

            def proxy():
                return dbus.Interface(connection.get_object(LOGIN, PATH, introspect=False), MG)

            auth = spawn(sys.executable, __file__, 'policy', address)
            wait(lambda: connection.name_has_owner('org.freedesktop.PolicyKit1'))
            spawn(facts_fixture, 'session', str(os.getpid()))
            spawn(facts_fixture, 'effective')
            wait(lambda: connection.name_has_owner('org.SGLogin.Sessiond1') and connection.name_has_owner('org.SGLogin.SeatContextd'))
            powerd = start_native()
            login = start_compat()
            move(os.getpid())
            manager = proxy()
            props = dbus.Interface(manager.proxy_object, PROPS)
            assert manager.CanHibernate() == 'na'
            assert manager.CanHybridSleep() == 'na'
            assert 'LidClosed' not in props.GetAll(MG)
            must_fail(lambda: props.Get(MG, 'LidClosed'))
            must_fail(lambda: manager.Inhibit('handle-power-key', 'fixture', 'unsupported', 'delay'))
            held = manager.Inhibit('handle-lid-switch:handle-power-key', 'fixture', 'events', 'block').take()
            duplicate = os.dup(held)
            os.close(held)
            assert props.Get(MG, 'BlockInhibited') == 'handle-lid-switch:handle-power-key'
            assert ('handle-lid-switch:handle-power-key', 'fixture', 'events', 'block', 0, os.getpid()) in manager.ListInhibitors()
            os.close(duplicate)
            wait(lambda: props.Get(MG, 'BlockInhibited') == '')
            must_fail(lambda: manager.PowerOffWithFlags(dbus.UInt64(2)))
            assert manager.GetSession('auto') == manager.GetSessionByPID(dbus.UInt32(0))
            session_path = manager.GetSession('auto')
            session = dbus.Interface(connection.get_object(LOGIN, session_path, introspect=False), LOGIN + '.Session')
            session_props = dbus.Interface(session.proxy_object, PROPS)
            assert session_props.Get(LOGIN + '.Session', 'Active')
            seat_name, seat_path = session_props.Get(LOGIN + '.Session', 'Seat')
            assert seat_name == 'seat0'
            seat_props = dbus.Interface(connection.get_object(LOGIN, seat_path, introspect=False), PROPS)
            sid, active_path = seat_props.Get(LOGIN + '.Seat', 'ActiveSession')
            assert active_path == session_path
            locked = []
            connection.add_signal_receiver(lambda: locked.append(True), signal_name='Lock',
                                           dbus_interface=LOGIN + '.Session', path=session_path)
            manager.LockSession(sid)
            context = GLib.MainContext.default()

            def lock_received():
                while context.pending():
                    context.iteration(False)
                return locked == [True]

            wait(lock_received)
            # The root fixture may request a lock but is not this user's locker.
            must_fail(lambda: session.SetLockedHint(True))
            assert not session_props.Get(LOGIN + '.Session', 'LockedHint')
            must_fail(lambda: session.SetBrightness('backlight', '../panel', dbus.UInt32(3)))
            session.SetBrightness('backlight', 'panel', dbus.UInt32(3))
            assert (backlight / 'brightness').read_text() == '3'

            blocker = manager.Inhibit('shutdown', 'fixture', 'block', 'block').take()
            real = ('shutdown', 'fixture', 'block', 'block', 0, os.getpid())
            local = manager.Inhibit('handle-lid-switch', 'fixture', 'restart', 'block').take()
            try:
                assert real in manager.ListInhibitors()
                assert any(row[2] == 'restart' for row in manager.ListInhibitors())
                login.kill()
                login.wait(timeout=5)
                children.remove(login)
                wait(lambda: not connection.name_has_owner(LOGIN))
                login = start_compat()
                manager = proxy()
                props = dbus.Interface(manager.proxy_object, PROPS)
                assert manager.ListInhibitors() == [real], 'restart changed native attribution or retained local hold'
                assert props.Get(MG, 'BlockInhibited') == 'shutdown'
            finally:
                os.close(local)
                os.close(blocker)
            wait(lambda: not manager.ListInhibitors())
            old_backend_holder = manager.Inhibit('shutdown', 'fixture', 'backend restart', 'block').take()
            try:
                stop(powerd)
                powerd = start_native()
                assert not manager.ListInhibitors(), 'new backend adopted an old inhibitor'
            finally:
                os.close(old_backend_holder)

            sleep_edges = []
            shutdown_edges = []
            connection.add_signal_receiver(lambda active: sleep_edges.append(bool(active)),
                                           signal_name='PrepareForSleep', dbus_interface=MG, path=PATH)
            connection.add_signal_receiver(lambda active: shutdown_edges.append(bool(active)),
                                           signal_name='PrepareForShutdown', dbus_interface=MG, path=PATH)

            def received(edges, expected):
                context = GLib.MainContext.default()
                while context.pending():
                    context.iteration(False)
                return edges == expected

            subprocess.run([cli, '--no-ask-password', 'suspend'], check=True, timeout=8)
            wait(lambda: received(sleep_edges, [True, False]))
            effects = root / 'effects'
            assert effects.read_text() == 'Suspend\n'
            blocker = manager.Inhibit('shutdown', 'fixture', 'block', 'block').take()
            delay = manager.Inhibit('shutdown', 'fixture', 'delay', 'delay').take()
            try:
                must_fail(lambda: manager.PowerOff(False))
                assert effects.read_text() == 'Suspend\n'
                # The original bus sender, not the root compatibility daemon,
                # must be the subject of the mandatory override authorization.
                assert manager.CanPowerOff() == 'yes'
                manager.PowerOffWithFlags(dbus.UInt64(16))
                wait(lambda: received(shutdown_edges, [True]))
                assert effects.read_text() == 'Suspend\n'
                os.close(delay)
                delay = None
                wait(lambda: effects.read_text() == 'Suspend\nPowerOff\n')
                assert props.Get(MG, 'PreparingForShutdown')
            finally:
                if delay is not None:
                    os.close(delay)
                os.close(blocker)
            assert auth.poll() is None and powerd.poll() is None
        finally:
            for child in reversed(children):
                if child.poll() is None:
                    child.terminate()
                child.communicate(timeout=5)


def policy(address):
    import dbus.service
    DBusGMainLoop(set_as_default=True)
    connection = dbus.bus.BusConnection(address)
    name = dbus.service.BusName('org.freedesktop.PolicyKit1', bus=connection)

    class Policy(dbus.service.Object):
        @dbus.service.method('org.freedesktop.PolicyKit1.Authority', in_signature='(sa{sv})sa{ss}us',
                             out_signature='(bba{ss})', sender_keyword='sender')
        def CheckAuthorization(self, subject, action, details, flags, cancellation, sender):
            allowed = (subject[0] == 'system-bus-name' and str(subject[1]['name']).startswith(':')
                       and subject[1]['name'] != sender and action == LOGIN + '.power-off-ignore-inhibit'
                       and flags == 0)
            return (allowed, False, {})

    authority = Policy(name, '/org/freedesktop/PolicyKit1/Authority')
    GLib.MainLoop().run()
    del authority


if __name__ == '__main__':
    if sys.argv[1] == 'policy':
        policy(sys.argv[2])
    else:
        tests(*sys.argv[1:])

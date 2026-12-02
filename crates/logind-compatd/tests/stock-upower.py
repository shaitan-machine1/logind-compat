#!/usr/bin/env python3
"""Stock UPower activation and critical-battery poweroff with recording effects.

Run in a disposable root mount/PID/network namespace with an empty /run and
/sys, the stock polkit policy (including UPower's rule), and only the tested
UPower activation file in the supplied services directory. Supply the stock
polkitd, compatd, seat-powerd, facts-fixture, service dir and UMockdev preload
DSO as absolute paths. Python needs dbus, GI and the UMockdev typelib; preload
UMockdev in the Python process too so it can send synthetic uevents. The
optional final argument 'reject' uses a test authority to deny the actual
flagged call after allowing the noninteractive capability query.
"""
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile
import time

import dbus
import gi

gi.require_version('UMockdev', '1.0')
from gi.repository import UMockdev

LOGIN = 'org.freedesktop.login1'
UPOWER = 'org.freedesktop.UPower'
NATIVE = 'org.SGLogin.SeatPowerd.System'


def wait(predicate, message, timeout=5):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        if predicate():
            return
        time.sleep(.02)
    raise AssertionError(message)


def main(polkit, compat, native, facts, services, preload, mode='allow'):
    assert mode in ('allow', 'reject')
    assert os.geteuid() == 0 and os.path.ismount('/run') and os.path.ismount('/sys')
    assert {node.name for node in Path('/sys').iterdir()} == {'fs'}, 'host sysfs must not be visible'
    with tempfile.TemporaryDirectory(dir='/run', prefix='upower-gate-') as tmp:
        root = Path(tmp)
        root.chmod(0o755)
        (root / 'power').mkdir()
        for name, value in [('state', 'mem'), ('mem_sleep', '[s2idle]'), ('wakeup_count', '42')]:
            (root / 'power' / name).write_text(value)
        (root / 'history').mkdir()
        config = root / 'UPower.conf'
        config.write_text('[UPower]\nUsePercentageForPolicy=true\nPercentageAction=5.0\n')
        busconf = root / 'bus.conf'
        busconf.write_text(f'''<busconfig><type>system</type><listen>unix:path={tmp}/bus</listen>
          <servicedir>{services}</servicedir><auth>EXTERNAL</auth>
          <policy context="default"><allow user="*"/><allow own="*"/>
          <allow send_destination="*"/><allow receive_sender="*"/></policy></busconfig>''')
        children = []

        def spawn(*args, **kwargs):
            child = subprocess.Popen(args, **kwargs)
            children.append(child)
            return child

        try:
            broker = spawn('dbus-daemon', '--config-file=' + str(busconf), '--nofork', '--print-address=1',
                           stdout=subprocess.PIPE, text=True)
            assert select.select([broker.stdout], [], [], 5)[0]
            address = broker.stdout.readline().strip()
            assert address.startswith('unix:path=' + tmp + '/bus')
            (root / 'bus').chmod(0o777)
            os.environ['DBUS_SYSTEM_BUS_ADDRESS'] = address
            os.environ['FIXTURE_BUS'] = address
            bus = dbus.bus.BusConnection(address)
            daemon = dbus.Interface(bus.get_object('org.freedesktop.DBus', '/org/freedesktop/DBus'), 'org.freedesktop.DBus')
            budget = root / 'override-budget'
            if mode == 'reject':
                spawn(sys.executable, __file__, 'authority', address, str(budget))
            else:
                spawn(polkit, '--no-debug')
            spawn(facts, 'session')
            spawn(native, '--bus-address', address, '--control-socket', str(root / 'power.sock'),
                  '--fixture', tmp, '--inhibit-delay-ms', '5000')
            spawn(compat)
            names = [LOGIN, NATIVE, 'org.freedesktop.PolicyKit1', 'org.SGLogin.Sessiond1']
            wait(lambda: all(bus.name_has_owner(name) for name in names), 'private providers not ready')

            mock = UMockdev.Testbed.new()
            battery = mock.add_device('power_supply', 'BAT0', None,
                                      ['type', 'Battery', 'present', '1', 'status', 'Discharging',
                                       'energy_full', '60000000', 'energy_full_design', '80000000',
                                       'energy_now', '50000000', 'voltage_now', '12000000'], [])
            daemon.UpdateActivationEnvironment({'LD_PRELOAD': preload, 'UMOCKDEV_DIR': mock.get_root_dir(),
                                                'DBUS_SYSTEM_BUS_ADDRESS': address,
                                                'UPOWER_CONF_FILE_NAME': str(config),
                                                'UPOWER_HISTORY_DIR': str(root / 'history')})
            assert not bus.name_has_owner(UPOWER)
            up = dbus.Interface(bus.get_object(UPOWER, '/org/freedesktop/UPower'), UPOWER)
            assert up.EnumerateDevices(), 'stock activation failed to enumerate mock battery'
            assert daemon.GetConnectionUnixUser(UPOWER) == 0, 'stock activation is not root'
            assert up.GetCriticalAction() == 'PowerOff'

            login = bus.get_object(LOGIN, '/org/freedesktop/login1', introspect=False)
            manager = dbus.Interface(login, LOGIN + '.Manager')
            props = dbus.Interface(login, 'org.freedesktop.DBus.Properties')
            mp = LOGIN + '.Manager'
            block = manager.Inhibit('shutdown', 'fixture', 'block', 'block').take()
            delay = manager.Inhibit('shutdown', 'fixture', 'delay', 'delay').take()
            effects = root / 'effects'
            try:
                assert up.GetCriticalAction() == 'PowerOff', 'stock root override not authorized'
                trace = root / 'trace'
                if mode == 'reject':
                    # The first query is CanPowerOff; the actual override is denied.
                    actor = daemon.GetNameOwner(UPOWER)
                    budget.write_text('1')
                    with trace.open('w') as output:
                        spawn('stdbuf', '-oL', 'dbus-monitor', '--profile', '--address', address,
                              f"type='method_call',sender='{actor}',interface='{mp}'",
                              f"type='error',destination='{actor}'", stdout=output)
                    time.sleep(.2)
                mock.set_attribute(battery, 'energy_now', '600000')
                mock.uevent(battery, 'change')
                if mode == 'reject':
                    def rejected_and_retried():
                        lines = [line.split() for line in trace.read_text().splitlines()]
                        sent = {row[-1]: row[2] for row in lines if len(row) >= 8 and row[0] == 'mc'
                                and row[3] == actor}
                        if not {'PowerOffWithFlags', 'PowerOff'} <= sent.keys():
                            return False
                        return any(len(row) >= 6 and row[0] == 'err' and row[4] == actor
                                   and row[5] == sent['PowerOffWithFlags'] for row in lines)

                    try:
                        wait(rejected_and_retried, 'stock UPower did not retry the rejected override', 28)
                    except AssertionError:
                        print(trace.read_text(), file=sys.stderr)
                        raise
                    # The asynchronous stock retry requests no reply. Give
                    # it longer than the backend's delay budget; it must not
                    # admit or record any effect with the block still held.
                    deadline = time.monotonic() + 5.2
                    while time.monotonic() < deadline:
                        assert not props.Get(mp, 'PreparingForShutdown') and not effects.exists()
                        time.sleep(.05)
                    print('stock UPower ordinary retry respected the shutdown block')
                    return
                wait(lambda: props.Get(mp, 'PreparingForShutdown'), 'no admission from activated UPower', 28)
                assert not effects.exists(), 'flagged poweroff bypassed the shutdown delay'
                os.close(delay)
                delay = None
                wait(lambda: effects.exists() and effects.read_text() == 'PowerOff\n', 'recording effect missing')
                assert props.Get(mp, 'BlockInhibited') == 'shutdown'
            finally:
                if delay is not None:
                    os.close(delay)
                os.close(block)
            print('stock UPower activation, blocked poweroff override and delay passed')
        finally:
            for child in reversed(children):
                if child.poll() is None:
                    child.terminate()
                child.communicate(timeout=5)


def authority(address, budget):
    import dbus.service
    from dbus.mainloop.glib import DBusGMainLoop
    from gi.repository import GLib

    DBusGMainLoop(set_as_default=True)
    bus = dbus.bus.BusConnection(address)
    name = dbus.service.BusName('org.freedesktop.PolicyKit1', bus=bus)
    budget = Path(budget)

    class Authority(dbus.service.Object):
        @dbus.service.method('org.freedesktop.PolicyKit1.Authority', in_signature='(sa{sv})sa{ss}us',
                             out_signature='(bba{ss})')
        def CheckAuthorization(self, subject, action, details, flags, cancel):
            assert action == LOGIN + '.power-off-ignore-inhibit' and flags == 0
            assert subject[0] == 'system-bus-name' and subject[1]['name'] == bus.get_name_owner(UPOWER)
            if not budget.exists():
                return True, False, {}
            left = int(budget.read_text())
            budget.write_text(str(max(0, left - 1)))
            return left > 0, False, {}

    service = Authority(name, '/org/freedesktop/PolicyKit1/Authority')
    GLib.MainLoop().run()
    del service


if __name__ == '__main__':
    if sys.argv[1] == 'authority':
        authority(*sys.argv[2:])
    else:
        main(*sys.argv[1:])

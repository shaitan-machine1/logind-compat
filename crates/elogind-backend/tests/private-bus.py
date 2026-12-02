#!/usr/bin/env python3
"""Run as namespace root with a disposable /run and no host system bus."""
import ctypes as c
import errno
import os
import select
import subprocess
import sys
import tempfile
import time

from fixture_scopes import SSH, SCOPE, attributes, record

SID = b'0123456789abcdef0123456789abcdef'


def wait_line(child):
    assert select.select([child.stdout], [], [], 4)[0], 'fixture did not start'
    return child.stdout.readline().strip()


def stop(child):
    child.terminate()
    child.communicate(timeout=4)


def main(library, fake_provider):
    assert os.geteuid() == 0 and os.path.ismount('/run')
    with tempfile.TemporaryDirectory(dir='/run', prefix='compat-facts-') as tmp:
        bus = subprocess.Popen(['dbus-daemon', '--session', '--nofork', '--print-address=1',
                                '--address=unix:path=' + tmp + '/bus'],
                               stdout=subprocess.PIPE, text=True)
        try:
            address = wait_line(bus)
            assert address.startswith('unix:path=' + tmp + '/bus')
            os.environ['DBUS_SYSTEM_BUS_ADDRESS'] = address
            os.environ['FIXTURE_BUS'] = address
            sdk = c.CDLL(library)
            real_libc = c.CDLL(None)
            real_libc.free.argtypes = (c.c_void_p,)
            sdk.sd_login_monitor_new.argtypes = (c.c_char_p, c.POINTER(c.c_void_p))
            sdk.sd_login_monitor_get_fd.argtypes = (c.c_void_p,)
            sdk.sd_login_monitor_flush.argtypes = (c.c_void_p,)
            sdk.sd_login_monitor_get_events.argtypes = (c.c_void_p,)
            sdk.sd_login_monitor_get_timeout.argtypes = (c.c_void_p, c.POINTER(c.c_uint64))
            sdk.sd_login_monitor_unref.argtypes = (c.c_void_p,)
            sdk.sd_login_monitor_unref.restype = c.c_void_p

            def provider(mode):
                child = subprocess.Popen([fake_provider, mode], stdout=subprocess.PIPE, text=True)
                if wait_line(child) != 'ready':
                    stop(child)
                    raise AssertionError('provider did not claim its test name')
                return child

            def string(function, key):
                result = c.c_void_p()
                rc = function(key, c.byref(result))
                if rc < 0:
                    assert result.value is None
                    return rc
                value = c.string_at(result)
                real_libc.free(result)
                return value

            def signal_fixture(provider, method, *args):
                bus_name, path = {
                    'seat': ('org.SGLogin.SeatContextd', '/org/SGLogin/SeatContextd'),
                    'session': ('org.SGLogin.Sessiond1', '/org/SGLogin/Sessiond1'),
                }[provider]
                subprocess.run(['dbus-send', '--bus=' + address, '--print-reply', '--dest=' + bus_name,
                                path, bus_name + '.Manager.' + method, *args], check=True, stdout=subprocess.DEVNULL)

            session = provider('session')
            monitor = c.c_void_p()
            machine = c.c_void_p()
            try:
                assert sdk.sd_login_monitor_new(b'session', c.byref(monitor)) == 0
                assert sdk.sd_login_monitor_new(b'invalid', c.byref(machine)) == -errno.EINVAL
                assert sdk.sd_login_monitor_new(b'machine', c.byref(machine)) == 0
                machine_fd = sdk.sd_login_monitor_get_fd(machine)
                fd = sdk.sd_login_monitor_get_fd(monitor)
                assert sdk.sd_login_monitor_get_events(monitor) == select.POLLIN
                timeout = c.c_uint64()
                assert sdk.sd_login_monitor_get_timeout(monitor, c.byref(timeout)) == 0
                assert timeout.value == 2**64 - 1
                assert select.select([fd], [], [], 4)[0]
                assert sdk.sd_login_monitor_flush(monitor) == 0
                assert sdk.sd_session_is_active(SID) == 0
                assert string(sdk.sd_session_get_seat, SID) == b'seat0'
                assert string(sdk.sd_session_get_state, SID) == b'online'
                assert sdk.sd_uid_get_sessions(1000, 0, None) == 1
                assert sdk.sd_uid_get_sessions(1000, 1, None) == 0
                assert sdk.sd_uid_get_seats(1000, 0, None) == 1
                assert sdk.sd_uid_get_seats(1000, 1, None) == 0
                assert string(sdk.sd_session_get_class, SID) == b'user'

                ssh = record(os.getpid(), sid=SSH)
                assert sdk.sd_get_sessions(None) == 1
                attributes(ssh, {'ready': '1'})
                signal_fixture('session', 'Notify', 'string:SessionNew', 'string:' + SSH)
                assert select.select([fd], [], [], 4)[0], 'publication signal was missed'
                assert sdk.sd_get_sessions(None) == 2
                assert sdk.sd_login_monitor_flush(monitor) == 0
                ssh.rmdir()
                signal_fixture('session', 'Notify', 'string:SessionRemoved', 'string:' + SSH)
                assert select.select([fd], [], [], 4)[0], 'removal signal was missed'
                assert sdk.sd_get_sessions(None) == 1
                assert sdk.sd_login_monitor_flush(monitor) == 0

                for mode, active, state in [('effective', 1, b'active'),
                                            ('ineffective', 0, b'online'),
                                            ('missing', 0, b'online'),
                                            ('failure', 0, b'online')]:
                    seat = provider(mode)
                    try:
                        assert select.select([fd], [], [], 4)[0], 'owner replacement was missed'
                        assert sdk.sd_login_monitor_get_fd(monitor) == fd
                        assert sdk.sd_session_is_active(SID) == active
                        assert string(sdk.sd_session_get_seat, SID) == b'seat0'
                        assert string(sdk.sd_session_get_state, SID) == state
                        assert sdk.sd_uid_get_sessions(1000, 0, None) == 1
                        assert sdk.sd_uid_get_sessions(1000, 1, None) == active
                        assert sdk.sd_login_monitor_flush(monitor) == 0
                        if mode == 'effective':
                            # Wait for the resubscribed owner, then test a VT-like
                            # edge without a provider-owner or inventory change.
                            time.sleep(.2)
                            sdk.sd_login_monitor_flush(monitor)
                            signal_fixture('seat', 'Toggle')
                            assert select.select([fd], [], [], 4)[0], 'session category missed activity edge'
                            assert sdk.sd_uid_get_sessions(1000, 0, None) == 1
                            assert sdk.sd_session_is_active(SID) == 0
                            assert sdk.sd_login_monitor_flush(monitor) == 0
                    finally:
                        stop(seat)
                assert not select.select([machine_fd], [], [], .1)[0], 'machine woke on SGLogin events'
            finally:
                if machine.value:
                    assert sdk.sd_login_monitor_unref(machine) is None
                if monitor.value:
                    assert sdk.sd_login_monitor_unref(monitor) is None
                stop(session)
            assert sdk.sd_session_is_active(SID) == 0
            assert string(sdk.sd_session_get_seat, SID) == b'seat0'
            leader = c.c_int()
            assert sdk.sd_session_get_leader(SID, c.byref(leader)) == -errno.ENODATA
            assert sdk.sd_get_sessions(None) == 1
            os.rmdir(SCOPE)
            assert sdk.sd_get_sessions(None) == 0
            assert string(sdk.sd_session_get_seat, SID) == -errno.ENXIO
            other = record(os.getpid(), uid=1001, ready='1', REMOTE_HOST='127.0.0.1')
            assert sdk.sd_session_is_remote(SID) == 1
            attributes(other, {'ready': '1'})
            assert sdk.sd_session_is_remote(SID) == 0
            attributes(other, {'ready': '1', 'REMOTE_HOST': 'test.LOCALHOST.'})
            assert sdk.sd_session_is_remote(SID) == 0
            os.setxattr(other, 'user.scoped.attributes', b'invalid test record')
            assert sdk.sd_get_sessions(None) == -errno.EIO
            assert sdk.sd_uid_get_seats(1000, 0, None) == 0
            assert sdk.sd_session_is_remote(SID) == -errno.EIO
        finally:
            stop(bus)


if __name__ == '__main__':
    main(*sys.argv[1:])

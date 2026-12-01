#!/usr/bin/env python3
"""Run as namespace root with a disposable /run and no host system bus."""
import ctypes as c
import errno
import os
import select
import subprocess
import sys
import tempfile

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

            session = provider('session')
            monitor = c.c_void_p()
            try:
                assert sdk.sd_login_monitor_new(None, c.byref(monitor)) == 0
                fd = sdk.sd_login_monitor_get_fd(monitor)
                assert select.select([fd], [], [], 4)[0]
                assert sdk.sd_login_monitor_flush(monitor) == 0
                assert sdk.sd_session_is_active(SID) == 0
                assert string(sdk.sd_session_get_seat, SID) == b'seat0'
                assert string(sdk.sd_session_get_state, SID) == -errno.EHOSTDOWN
                assert sdk.sd_uid_get_sessions(1000, 0, None) == 1
                assert sdk.sd_uid_get_sessions(1000, 1, None) == -errno.EHOSTDOWN

                for mode, active, state in [('effective', 1, b'active'),
                                            ('ineffective', 0, b'online'),
                                            ('missing', 0, b'online'),
                                            ('failure', 0, -errno.EIO)]:
                    seat = provider(mode)
                    try:
                        assert select.select([fd], [], [], 4)[0], 'owner replacement was missed'
                        assert sdk.sd_login_monitor_get_fd(monitor) == fd
                        assert sdk.sd_session_is_active(SID) == active
                        assert string(sdk.sd_session_get_seat, SID) == b'seat0'
                        assert string(sdk.sd_session_get_state, SID) == state
                        assert sdk.sd_uid_get_sessions(1000, 0, None) == 1
                        assert sdk.sd_uid_get_sessions(1000, 1, None) == (active if mode != 'failure' else -errno.EIO)
                        assert sdk.sd_login_monitor_flush(monitor) == 0
                    finally:
                        stop(seat)
            finally:
                if monitor.value:
                    assert sdk.sd_login_monitor_unref(monitor) is None
                stop(session)
            assert sdk.sd_session_is_active(SID) == 0
            assert string(sdk.sd_session_get_seat, SID) == -errno.EHOSTDOWN
        finally:
            stop(bus)


if __name__ == '__main__':
    main(*sys.argv[1:])

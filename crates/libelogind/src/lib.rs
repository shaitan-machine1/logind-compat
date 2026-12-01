//! Scoped libelogind C ABI and native read-only session facts.
mod monitor;
use login_facts::{Facts, Process, Result, valid_sid};
use std::{
    ffi::{CStr, CString, c_char, c_int},
    os::linux::net::SocketAddrExt,
    os::unix::net::{SocketAddr, UnixDatagram},
    ptr,
};

fn code(result: Result<c_int>) -> c_int {
    result.unwrap_or_else(|errno| -errno)
}

unsafe fn write_string(out: *mut *mut c_char, value: String) -> Result<c_int> {
    if out.is_null() {
        return Err(libc::EINVAL);
    }
    let value = CString::new(value).map_err(|_| libc::EPROTO)?;
    let p = unsafe { libc::strdup(value.as_ptr()) };
    if p.is_null() {
        return Err(libc::ENOMEM);
    }
    unsafe { out.write(p) };
    Ok(0)
}
unsafe fn write_uid(out: *mut libc::uid_t, uid: u32) -> Result<c_int> {
    if out.is_null() {
        return Err(libc::EINVAL);
    }
    unsafe { out.write(uid) };
    Ok(0)
}
unsafe fn sid(facts: &Facts, input: *const c_char) -> Result<String> {
    if input.is_null() {
        return Ok(facts.by_process(&Process::open(0)?)?.0);
    }
    let input = unsafe { CStr::from_ptr(input) }
        .to_str()
        .map_err(|_| libc::EINVAL)?;
    if valid_sid(input) {
        Ok(input.to_owned())
    } else {
        Err(libc::EINVAL)
    }
}

// All raw pointer reads and writes follow the declarations in sd-login.h.
#[unsafe(no_mangle)]
unsafe extern "C" fn sd_pid_get_session(pid: libc::pid_t, out: *mut *mut c_char) -> c_int {
    code((|| unsafe {
        write_string(out, Facts::connect()?.by_process(&Process::open(pid)?)?.0)
    })())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn sd_pidfd_get_session(fd: c_int, out: *mut *mut c_char) -> c_int {
    code((|| unsafe {
        write_string(out, Facts::connect()?.by_process(&Process::from_fd(fd)?)?.0)
    })())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn sd_pid_get_owner_uid(pid: libc::pid_t, out: *mut libc::uid_t) -> c_int {
    code((|| unsafe {
        write_uid(out, Facts::connect()?.owner(&Process::open(pid)?)?)
    })())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn sd_pidfd_get_owner_uid(fd: c_int, out: *mut libc::uid_t) -> c_int {
    code((|| unsafe {
        write_uid(out, Facts::connect()?.owner(&Process::from_fd(fd)?)?)
    })())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn sd_session_get_uid(id: *const c_char, out: *mut libc::uid_t) -> c_int {
    code((|| unsafe {
        let f = Facts::connect()?;
        write_uid(out, f.session(&sid(&f, id)?)?.1)
    })())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn sd_session_get_seat(id: *const c_char, out: *mut *mut c_char) -> c_int {
    code((|| unsafe {
        let f = Facts::connect()?;
        write_string(out, f.recorded_seat(&sid(&f, id)?)?.ok_or(libc::ENODATA)?)
    })())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn sd_session_get_state(id: *const c_char, out: *mut *mut c_char) -> c_int {
    code((|| unsafe {
        let f = Facts::connect()?;
        let id = sid(&f, id)?;
        let active = f.activity(&id)?;
        write_string(out, if active { "active" } else { "online" }.into())
    })())
}
/// When facts cannot confirm activity, return zero rather than negative errno.
/// Stock polkit 128 can otherwise interpret that errno as active in its fallback.
#[unsafe(no_mangle)]
unsafe extern "C" fn sd_session_is_active(id: *const c_char) -> c_int {
    if !id.is_null() && unsafe { CStr::from_ptr(id) }.to_str().is_err() {
        return -libc::EINVAL;
    }
    activity_for_logind(Facts::connect().and_then(|f| f.activity(&unsafe { sid(&f, id) }?)))
}
fn activity_for_logind(result: Result<bool>) -> c_int {
    c_int::from(matches!(result, Ok(true)))
}

fn uid_argument(uid: u32) -> u32 {
    if uid == u32::MAX {
        unsafe { libc::getuid() }
    } else {
        uid
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn sd_uid_get_display(uid: libc::uid_t, out: *mut *mut c_char) -> c_int {
    code((|| {
        let f = Facts::connect()?;
        let mut candidate = None;
        for (sid, _, _) in f
            .sessions()?
            .into_iter()
            .filter(|row| row.1 == uid_argument(uid))
        {
            let attrs = f.attrs(&sid)?;
            if !matches!(
                attrs.get("XDG_SESSION_TYPE").map(String::as_str),
                Some("x11" | "wayland" | "mir")
            ) || matches!(
                attrs.get("XDG_SESSION_CLASS").map(String::as_str),
                Some("greeter" | "lock-screen" | "background")
            ) {
                continue;
            }
            let active = f.activity(&sid)?;
            let row = (!active, sid);
            if candidate.as_ref().is_none_or(|old| &row < old) {
                candidate = Some(row);
            }
        }
        unsafe { write_string(out, candidate.ok_or(libc::ENODATA)?.1) }
    })())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn sd_uid_get_state(uid: libc::uid_t, out: *mut *mut c_char) -> c_int {
    code((|| {
        let f = Facts::connect()?;
        let mut state = "offline";
        for (sid, _, _) in f
            .sessions()?
            .into_iter()
            .filter(|row| row.1 == uid_argument(uid))
        {
            if f.activity(&sid)? {
                state = "active";
                break;
            }
            state = "online";
        }
        unsafe { write_string(out, state.into()) }
    })())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn sd_uid_get_sessions(
    uid: libc::uid_t,
    require_active: c_int,
    out: *mut *mut *mut c_char,
) -> c_int {
    // Snapshot monitor visibility before the query: flush must not acknowledge
    // a new event that can arrive while the caller is processing these results.
    monitor::begin_query();
    code((|| {
        let f = Facts::connect()?;
        let mut list = Vec::new();
        for (sid, _, _) in f
            .sessions()?
            .into_iter()
            .filter(|row| row.1 == uid_argument(uid))
        {
            if require_active <= 0 || f.activity(&sid)? {
                list.push(sid);
            }
        }
        list.sort_unstable();
        list.dedup();
        let count = c_int::try_from(list.len()).map_err(|_| libc::EOVERFLOW)?;
        if !out.is_null() {
            unsafe { write_strv(out, list)? };
        }
        Ok(count)
    })())
}
unsafe fn write_strv(out: *mut *mut *mut c_char, list: Vec<String>) -> Result<()> {
    if list.is_empty() {
        unsafe {
            out.write(ptr::null_mut());
        }
        return Ok(());
    }
    let array =
        unsafe { libc::calloc(list.len() + 1, size_of::<*mut c_char>()) }.cast::<*mut c_char>();
    if array.is_null() {
        return Err(libc::ENOMEM);
    }
    for (i, sid) in list.into_iter().enumerate() {
        if let Err(error) = unsafe { write_string(array.add(i), sid) } {
            for j in 0..i {
                unsafe { libc::free((*array.add(j)).cast()) };
            }
            unsafe { libc::free(array.cast()) };
            return Err(error);
        }
    }
    unsafe { out.write(array) };
    Ok(())
}

#[unsafe(no_mangle)]
unsafe extern "C" fn sd_notify(unset: c_int, state: *const c_char) -> c_int {
    use std::os::unix::ffi::OsStrExt;
    let address = std::env::var_os("NOTIFY_SOCKET");
    if unset != 0 {
        unsafe { libc::unsetenv(c"NOTIFY_SOCKET".as_ptr()) };
    }
    let Some(address) = address else { return 0 };
    if state.is_null() {
        return -libc::EINVAL;
    }
    let state = unsafe { CStr::from_ptr(state) }.to_bytes();
    code((|| {
        let sock = UnixDatagram::unbound().map_err(io_errno)?;
        sock.set_nonblocking(true).map_err(io_errno)?;
        let destination = match address.as_bytes().first() {
            Some(b'/') => SocketAddr::from_pathname(&address),
            Some(b'@') => SocketAddr::from_abstract_name(&address.as_bytes()[1..]),
            _ => return Err(libc::EINVAL),
        }
        .map_err(io_errno)?;
        sock.send_to_addr(state, &destination).map_err(io_errno)?;
        Ok(1)
    })())
}
fn io_errno(error: std::io::Error) -> i32 {
    error.raw_os_error().unwrap_or(libc::EINVAL)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn sd_watchdog_enabled(unset: c_int, out: *mut u64) -> c_int {
    let period = std::env::var_os("WATCHDOG_USEC");
    let pid = std::env::var_os("WATCHDOG_PID");
    if unset != 0 {
        unsafe {
            libc::unsetenv(c"WATCHDOG_USEC".as_ptr());
            libc::unsetenv(c"WATCHDOG_PID".as_ptr());
        }
    }
    let Some(period) = period else { return 0 };
    let Some(period) = period
        .to_str()
        .and_then(|p| p.parse::<u64>().ok())
        .filter(|p| *p > 0)
    else {
        return -libc::EINVAL;
    };
    if let Some(pid) = pid {
        let Some(pid) = pid
            .to_str()
            .and_then(|p| p.parse::<u32>().ok())
            .filter(|p| *p > 0)
        else {
            return -libc::EINVAL;
        };
        if pid != std::process::id() {
            return 0;
        }
    }
    if !out.is_null() {
        unsafe { out.write(period) };
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activity_is_fail_closed_without_dropping_reader_errors() {
        assert_eq!(activity_for_logind(Ok(true)), 1);
        assert_eq!(activity_for_logind(Ok(false)), 0);
        for e in [
            libc::ENOENT,
            libc::EHOSTDOWN,
            libc::EACCES,
            libc::ETIMEDOUT,
            libc::ESTALE,
        ] {
            assert_eq!(activity_for_logind(Err(e)), 0);
        }
    }
}

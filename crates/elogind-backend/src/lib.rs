//! Private C bridge. Meson owns the public ABI and version script.
mod monitor;
use lib_sessiond::inventory::{CREATED_ATTRIBUTE, Inventory, SessionRecord};
use login_facts::{Facts, Process, Result, seat_of, session_errno, valid_seat};
use std::{
    collections::BTreeSet,
    ffi::{CStr, CString, c_char, c_int},
    panic::catch_unwind,
    ptr,
};

fn code(f: impl FnOnce() -> Result<c_int> + std::panic::UnwindSafe) -> c_int {
    catch_unwind(f).map_or(-libc::EIO, |result| result.unwrap_or_else(|errno| -errno))
}

unsafe fn write_string(out: *mut *mut c_char, value: &str) -> Result<c_int> {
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

unsafe fn write_scalar<T>(out: *mut T, value: T) -> Result<c_int> {
    if out.is_null() {
        return Err(libc::EINVAL);
    }
    unsafe { out.write(value) };
    Ok(0)
}

unsafe fn read_str<'a>(input: *const c_char) -> Result<&'a str> {
    if input.is_null() {
        return Err(libc::EINVAL);
    }
    unsafe { CStr::from_ptr(input) }
        .to_str()
        .map_err(|_| libc::EINVAL)
}

unsafe fn session(facts: &Facts, input: *const c_char) -> Result<SessionRecord> {
    if input.is_null() {
        return facts.record_by_process(&Process::open(0)?);
    }
    facts.record(unsafe { read_str(input) }?)
}

unsafe fn seat(facts: &Facts, input: *const c_char) -> Result<String> {
    if input.is_null() {
        return seat_of(&unsafe { session(facts, ptr::null()) }?)?
            .map(str::to_owned)
            .ok_or(libc::ENODATA);
    }
    let name = unsafe { read_str(input) }?;
    if !valid_seat(name) {
        return Err(libc::EINVAL);
    }
    Ok(name.to_owned())
}

fn field<'a>(record: &'a SessionRecord, key: &str) -> Result<&'a str> {
    record
        .attributes
        .get(key)
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .ok_or(libc::ENODATA)
}

fn display_rank(record: &SessionRecord) -> (bool, bool, &str) {
    (
        !matches!(field(record, "XDG_SESSION_CLASS"), Ok("user")),
        !matches!(
            field(record, "XDG_SESSION_TYPE"),
            Ok("x11" | "wayland" | "mir")
        ),
        &record.sid,
    )
}

fn local_host(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    let lowered = host.to_ascii_lowercase();
    matches!(lowered.as_str(), "localhost" | "localhost.localdomain")
        || lowered.ends_with(".localhost")
        || lowered.ends_with(".localhost.localdomain")
}

fn known_activity(facts: &Facts, record: &SessionRecord) -> Result<bool> {
    seat_of(record)?; // A malformed seat is a data error, not a seatless session.
    Ok(facts.activity_of(record).unwrap_or(false))
}

fn list_for_uid(facts: &Facts, uid: u32) -> Result<Vec<SessionRecord>> {
    facts.inventory.sessions_for_uid(uid).map_err(session_errno)
}

unsafe fn write_strv(out: *mut *mut *mut c_char, list: Vec<String>) -> Result<c_int> {
    let count = c_int::try_from(list.len()).map_err(|_| libc::EOVERFLOW)?;
    if out.is_null() {
        return Ok(count);
    }
    if list.is_empty() {
        unsafe { out.write(ptr::null_mut()) };
        return Ok(0);
    }
    let array =
        unsafe { libc::calloc(list.len() + 1, size_of::<*mut c_char>()) }.cast::<*mut c_char>();
    if array.is_null() {
        return Err(libc::ENOMEM);
    }
    for (i, value) in list.iter().enumerate() {
        if let Err(error) = unsafe { write_string(array.add(i), value) } {
            for j in 0..i {
                unsafe { libc::free((*array.add(j)).cast()) }
            }
            unsafe { libc::free(array.cast()) };
            return Err(error);
        }
    }
    unsafe { out.write(array) };
    Ok(count)
}

struct Malloc(*mut libc::c_void);
impl Drop for Malloc {
    fn drop(&mut self) {
        unsafe { libc::free(self.0) };
    }
}
impl Malloc {
    fn uids(uids: &[u32]) -> Result<Self> {
        if uids.is_empty() {
            return Ok(Self(ptr::null_mut()));
        }
        let p = unsafe { libc::calloc(uids.len(), size_of::<libc::uid_t>()) };
        if p.is_null() {
            return Err(libc::ENOMEM);
        }
        unsafe { ptr::copy_nonoverlapping(uids.as_ptr(), p.cast(), uids.len()) };
        Ok(Self(p))
    }
    unsafe fn transfer(mut self, out: *mut *mut libc::uid_t) {
        unsafe { out.write(self.0.cast()) };
        self.0 = ptr::null_mut();
    }
}

fn username(uid: u32) -> Result<String> {
    let mut buffer = vec![0u8; 1024];
    loop {
        let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut found = ptr::null_mut();
        let status = unsafe {
            libc::getpwuid_r(
                uid,
                entry.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut found,
            )
        };
        if status == libc::ERANGE && buffer.len() < 1024 * 1024 {
            buffer.resize(buffer.len() * 2, 0);
        } else if status != 0 {
            return Err(status);
        } else if found.is_null() {
            return Err(libc::ENODATA);
        } else {
            return Ok(unsafe { read_str((*found).pw_name) }?.to_owned());
        }
    }
}

// All pointer arguments follow the private header and the upstream ABI.
macro_rules! login_fn {
    ($name:ident ($($arg:ident: $ty:ty),*) $body:block) => {
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $name($($arg: $ty),*) -> c_int {
            monitor::begin_query();
            code(|| $body)
        }
    };
}

login_fn!(sglogin_pid_get_session(pid: libc::pid_t, out: *mut *mut c_char) {
    let row = Facts::default().record_by_process(&Process::open(pid)?)?;
    unsafe { write_string(out, &row.sid) }
});
login_fn!(sglogin_pidfd_get_session(fd: c_int, out: *mut *mut c_char) {
    let row = Facts::default().record_by_process(&Process::from_fd(fd)?)?;
    unsafe { write_string(out, &row.sid) }
});
login_fn!(sglogin_pid_get_owner_uid(pid: libc::pid_t, out: *mut libc::uid_t) {
    let uid = Facts::default().owner(&Process::open(pid)?)?;
    if out.is_null() { return Ok(0) } // Private default-bus selector uses this as a predicate.
    unsafe { write_scalar(out, uid) }
});
login_fn!(sglogin_pidfd_get_owner_uid(fd: c_int, out: *mut libc::uid_t) {
    unsafe { write_scalar(out, Facts::default().owner(&Process::from_fd(fd)?)?) }
});

login_fn!(sglogin_uid_get_display(uid: u32, out: *mut *mut c_char) {
    let rows = list_for_uid(&Facts::default(), uid)?;
    let best = rows.iter().min_by(|a, b| display_rank(a).cmp(&display_rank(b))).ok_or(libc::ENODATA)?;
    unsafe { write_string(out, &best.sid) }
});
login_fn!(sglogin_uid_get_state(uid: u32, out: *mut *mut c_char) {
    let f = Facts::default();
    let mut state = "offline";
    for r in list_for_uid(&f, uid)? {
        if known_activity(&f, &r)? { state = "active"; break }
        state = "online";
    }
    unsafe { write_string(out, state) }
});
login_fn!(sglogin_uid_get_sessions(uid: u32, require_active: c_int, out: *mut *mut *mut c_char) {
    let f = Facts::default();
    let mut list = Vec::new();
    for r in list_for_uid(&f, uid)? {
        if require_active <= 0 || known_activity(&f, &r)? { list.push(r.sid) }
    }
    unsafe { write_strv(out, list) }
});
login_fn!(sglogin_uid_get_seats(uid: u32, require_active: c_int, out: *mut *mut *mut c_char) {
    let f = Facts::default();
    let mut list = BTreeSet::new();
    for r in list_for_uid(&f, uid)? {
        if let Some(seat) = seat_of(&r)? && (require_active <= 0 || known_activity(&f, &r)?) {
            list.insert(seat.to_owned());
        }
    }
    unsafe { write_strv(out, list.into_iter().collect()) }
});
login_fn!(sglogin_uid_is_on_seat(uid: u32, require_active: c_int, name: *const c_char) {
    let f = Facts::default();
    let name = unsafe { seat(&f, name) }?;
    for r in list_for_uid(&f, uid)? {
        if seat_of(&r)? == Some(&name) && (require_active == 0 || known_activity(&f, &r)?) { return Ok(1) }
    }
    Ok(0)
});

login_fn!(sglogin_session_is_active(id: *const c_char) {
    let f = Facts::default();
    let active = unsafe { session(&f, id) }.and_then(|r| known_activity(&f, &r));
    Ok(c_int::from(matches!(active, Ok(true))))
});
login_fn!(sglogin_session_is_remote(id: *const c_char) {
    let record = unsafe { session(&Facts::default(), id) }?;
    let remote = field(&record, "REMOTE_HOST").is_ok_and(|host| !local_host(host));
    Ok(c_int::from(remote))
});
login_fn!(sglogin_session_get_state(id: *const c_char, out: *mut *mut c_char) {
    let f = Facts::default();
    let active = known_activity(&f, &unsafe { session(&f, id) }?)?;
    unsafe { write_string(out, if active { "active" } else { "online" }) }
});
login_fn!(sglogin_session_get_uid(id: *const c_char, out: *mut u32) {
    unsafe { write_scalar(out, session(&Facts::default(), id)?.uid) }
});
login_fn!(sglogin_session_get_username(id: *const c_char, out: *mut *mut c_char) {
    let uid = unsafe { session(&Facts::default(), id) }?.uid;
    unsafe { write_string(out, &username(uid)?) }
});
login_fn!(sglogin_session_get_seat(id: *const c_char, out: *mut *mut c_char) {
    let record = unsafe { session(&Facts::default(), id) }?;
    unsafe { write_string(out, seat_of(&record)?.ok_or(libc::ENODATA)?) }
});
login_fn!(sglogin_session_get_start_time(id: *const c_char, out: *mut u64) {
    let record = unsafe { session(&Facts::default(), id) }?;
    let value = field(&record, CREATED_ATTRIBUTE)?.parse::<u64>().map_err(|_| libc::EIO)?;
    unsafe { write_scalar(out, value) }
});
login_fn!(sglogin_session_get_vt(id: *const c_char, out: *mut libc::c_uint) {
    let record = unsafe { session(&Facts::default(), id) }?;
    let value = field(&record, "XDG_VTNR")?.parse::<u32>().map_err(|_| libc::EINVAL)?;
    unsafe { write_scalar(out, value) }
});
login_fn!(sglogin_session_get_leader(id: *const c_char, out: *mut libc::pid_t) {
    let f = Facts::default();
    let record = unsafe { session(&f, id) }?;
    let master = f.inventory.live_master(&record).map_err(session_errno)?.ok_or(libc::ENODATA)?;
    unsafe { write_scalar(out, master.pid as libc::pid_t) }
});
macro_rules! string_field {
    ($name:ident, $key:literal) => {
        login_fn!($name(id: *const c_char, out: *mut *mut c_char) {
            let record = unsafe { session(&Facts::default(), id) }?;
            unsafe { write_string(out, field(&record, $key)?) }
        });
    }
}
string_field!(sglogin_session_get_tty, "TTY");
string_field!(sglogin_session_get_service, "SERVICE");
string_field!(sglogin_session_get_type, "XDG_SESSION_TYPE");
string_field!(sglogin_session_get_class, "XDG_SESSION_CLASS");
string_field!(sglogin_session_get_desktop, "XDG_SESSION_DESKTOP");
string_field!(sglogin_session_get_display, "DISPLAY");
string_field!(sglogin_session_get_remote_user, "REMOTE_USER");
string_field!(sglogin_session_get_remote_host, "REMOTE_HOST");

fn seat_sessions(facts: &Facts, seat: &str) -> Result<Vec<SessionRecord>> {
    if !facts.seats()?.contains_key(seat) {
        return Err(libc::ENXIO);
    }
    let mut list = Vec::new();
    for record in facts.inventory.sessions().map_err(session_errno)? {
        if seat_of(&record)? == Some(seat) {
            list.push(record)
        }
    }
    Ok(list)
}
login_fn!(sglogin_seat_get_active(name: *const c_char, out_sid: *mut *mut c_char, out_uid: *mut u32) {
    let f = Facts::default();
    let name = unsafe { seat(&f, name) }?;
    let mut current = None;
    for record in seat_sessions(&f, &name)? {
        if f.activity_of(&record)? && current.replace(record).is_some() { return Err(libc::ENODATA) }
    }
    let current = current.ok_or(libc::ENODATA)?;
    if !out_sid.is_null() { unsafe { write_string(out_sid, &current.sid)? }; }
    if !out_uid.is_null() { unsafe { out_uid.write(current.uid) }; }
    Ok(0)
});
login_fn!(sglogin_seat_get_sessions(name: *const c_char, sids: *mut *mut *mut c_char, uids: *mut *mut u32, n: *mut libc::c_uint) {
    let f = Facts::default();
    let name = unsafe { seat(&f, name) }?;
    let records = seat_sessions(&f, &name)?;
    let uids_space = if uids.is_null() { None } else {
        Some(Malloc::uids(&records.iter().map(|r| r.uid).collect::<Vec<_>>())?)
    };
    let count = unsafe { write_strv(sids, records.into_iter().map(|r| r.sid).collect()) }?;
    if let Some(allocation) = uids_space { unsafe { allocation.transfer(uids) }; }
    if !n.is_null() { unsafe { n.write(count as libc::c_uint) }; }
    Ok(count)
});
login_fn!(sglogin_seat_can_tty(name: *const c_char) {
    let f = Facts::default();
    let name = unsafe { seat(&f, name) }?;
    Ok(c_int::from(f.seats()?.get(&name).ok_or(libc::ENXIO)?.tty))
});
login_fn!(sglogin_seat_can_graphical(name: *const c_char) {
    let f = Facts::default();
    let name = unsafe { seat(&f, name) }?;
    Ok(c_int::from(f.seats()?.get(&name).ok_or(libc::ENXIO)?.graphical))
});
login_fn!(sglogin_get_seats(out: *mut *mut *mut c_char) {
    unsafe { write_strv(out, Facts::default().seats()?.into_keys().collect()) }
});
login_fn!(sglogin_get_sessions(out: *mut *mut *mut c_char) {
    let rows = Inventory::default().sessions().map_err(session_errno)?;
    unsafe { write_strv(out, rows.into_iter().map(|r| r.sid).collect()) }
});
login_fn!(sglogin_get_uids(out: *mut *mut u32) {
    let uids = Inventory::default().managed_uids().map_err(session_errno)?;
    let count = c_int::try_from(uids.len()).map_err(|_| libc::EOVERFLOW)?;
    if !out.is_null() { unsafe { Malloc::uids(&uids)?.transfer(out) }; }
    Ok(count)
});

#[unsafe(no_mangle)]
unsafe extern "C" fn sglogin_cgroup_session(path: *const c_char, out: *mut *mut c_char) -> c_int {
    code(|| {
        let path = unsafe { read_str(path) }?;
        let row = Inventory::default()
            .session_in_cgroup(path)
            .map_err(session_errno)?
            .ok_or(libc::ENXIO)?;
        unsafe { write_string(out, &row.sid) }
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn sglogin_cgroup_owner(path: *const c_char, out: *mut u32) -> c_int {
    code(|| {
        let path = unsafe { read_str(path) }?;
        let uid = Inventory::default()
            .managed_owner_in_cgroup(path)
            .map_err(session_errno)?
            .ok_or(libc::ENXIO)?;
        unsafe { write_scalar(out, uid) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn locality_uses_names_not_loopback_addresses() {
        for name in [
            "localhost",
            "LOCALHOST.",
            "x.localhost",
            "x.localhost.localdomain.",
        ] {
            assert!(local_host(name));
        }
        for name in ["127.0.0.1", "::1", "mylocalhost", "localhost.example"] {
            assert!(!local_host(name));
        }
    }

    #[test]
    fn display_prefers_class_then_graphics_then_sid() {
        let row = |sid: &str, class: &str, kind: &str| SessionRecord {
            sid: sid.into(),
            uid: 1000,
            master: Some(lib_sessiond::ProcessIdentity {
                pid: 1,
                start_time: 1,
            }),
            attributes: [
                ("XDG_SESSION_CLASS".into(), class.into()),
                ("XDG_SESSION_TYPE".into(), kind.into()),
            ]
            .into(),
        };
        let candidates = [
            row("a", "greeter", "wayland"),
            row("b", "user", "tty"),
            row("d", "user", "mir"),
            row("c", "user", "x11"),
        ];
        assert_eq!(
            candidates
                .iter()
                .min_by(|a, b| display_rank(a).cmp(&display_rank(b)))
                .unwrap()
                .sid,
            "c"
        );
    }
}

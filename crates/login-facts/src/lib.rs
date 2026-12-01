//! Read-only native bus contracts. No login1 calls and no facts cache.
use dbus::{
    arg::{AppendAll, ReadAll},
    blocking::Connection,
};
use std::{
    cell::OnceCell,
    collections::HashMap,
    fs, io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    time::Duration,
};

pub type Result<T> = std::result::Result<T, i32>;
pub type Session = (String, u32, String);
type Context = (String, String, u32, u32, u64, bool, bool, bool);
const TIMEOUT: Duration = Duration::from_millis(750);
pub const SESSION_BUS: &str = "org.SGLogin.Sessiond1";
pub const SEAT_BUS: &str = "org.SGLogin.SeatContextd";
const SESSION_PATH: &str = "/org/SGLogin/Sessiond1";
const SEAT_PATH: &str = "/org/SGLogin/SeatContextd";
pub const SESSION_IFACE: &str = "org.SGLogin.Sessiond1.Manager";
pub const SEAT_IFACE: &str = "org.SGLogin.SeatContextd.Manager";

fn bus_errno(e: dbus::Error) -> i32 {
    match e.name().unwrap_or_default() {
        "org.SGLogin.Sessiond1.Error.SessionNotFound" => libc::ENOENT,
        "org.SGLogin.Sessiond1.Error.NoSession" | "org.SGLogin.SeatContextd.Error.NotFound" => {
            libc::ENODATA
        }
        "org.SGLogin.Sessiond1.Error.ProcessNotFound" => libc::ESRCH,
        "org.SGLogin.Sessiond1.Error.ProcessChanged" => libc::ESTALE,
        "org.SGLogin.Sessiond1.Error.InvalidArgument" => libc::EINVAL,
        "org.freedesktop.DBus.Error.AccessDenied" => libc::EACCES,
        "org.freedesktop.DBus.Error.NoReply" | "org.freedesktop.DBus.Error.Timeout" => {
            libc::ETIMEDOUT
        }
        "org.freedesktop.DBus.Error.NameHasNoOwner"
        | "org.freedesktop.DBus.Error.ServiceUnknown"
        | "org.freedesktop.DBus.Error.Disconnected" => libc::EHOSTDOWN,
        _ => libc::EIO,
    }
}

pub fn dbus_call<A: AppendAll, R: ReadAll>(conn: &Connection, method: &str, args: A) -> Result<R> {
    conn.with_proxy("org.freedesktop.DBus", "/org/freedesktop/DBus", TIMEOUT)
        .method_call("org.freedesktop.DBus", method, args)
        .map_err(bus_errno)
}

fn pin(conn: &Connection, name: &str) -> Result<String> {
    let (owner,): (String,) = dbus_call(conn, "GetNameOwner", (name,))?;
    let (uid,): (u32,) = dbus_call(conn, "GetConnectionUnixUser", (&owner,))?;
    if uid != 0 || !owner.starts_with(':') {
        return Err(libc::EACCES);
    }
    Ok(owner)
}

pub struct Facts {
    conn: Connection,
    session: String,
    seat: OnceCell<String>,
}
impl Facts {
    pub fn connect() -> Result<Self> {
        let conn = Connection::new_system().map_err(bus_errno)?;
        let session = pin(&conn, SESSION_BUS)?;
        Ok(Self {
            conn,
            session,
            seat: OnceCell::new(),
        })
    }
    fn check_owner(&self, name: &str, expected: &str) -> Result<()> {
        let (current,): (String,) = dbus_call(&self.conn, "GetNameOwner", (name,))?;
        if current == expected {
            Ok(())
        } else {
            Err(libc::ESTALE)
        }
    }
    fn session_call<A: AppendAll, R: ReadAll>(&self, method: &str, args: A) -> Result<R> {
        let result = self
            .conn
            .with_proxy(&self.session, SESSION_PATH, TIMEOUT)
            .method_call(SESSION_IFACE, method, args)
            .map_err(bus_errno);
        self.check_owner(SESSION_BUS, &self.session)?;
        result
    }
    fn context(&self, seat: &str, pid: u32, start: u64) -> Result<bool> {
        if self.seat.get().is_none() {
            let _ = self.seat.set(pin(&self.conn, SEAT_BUS)?);
        }
        let owner = self.seat.get().ok_or(libc::EIO)?;
        let result: Result<(Context,)> = self
            .conn
            .with_proxy(owner, SEAT_PATH, TIMEOUT)
            .method_call(SEAT_IFACE, "GetContextByMasterPid", (seat, pid, start))
            .map_err(bus_errno);
        self.check_owner(SEAT_BUS, owner)?;
        self.check_owner(SESSION_BUS, &self.session)?;
        match result {
            Ok(((_, context_seat, _, context_pid, context_start, active, _, effective),))
                if context_seat == seat
                    && context_pid == pid
                    && context_start == start
                    && (!effective || active) =>
            {
                Ok(effective)
            }
            Ok(_) => Err(libc::EPROTO),
            Err(libc::ENODATA) => Ok(false),
            Err(e) => Err(e),
        }
    }
    pub fn session(&self, sid: &str) -> Result<Session> {
        let (row,): (Session,) = self.session_call("GetSession", (sid,))?;
        if row.0 == sid && valid_row(&row) {
            Ok(row)
        } else {
            Err(libc::EPROTO)
        }
    }
    pub fn by_process(&self, process: &Process) -> Result<Session> {
        let (row,): (Session,) =
            self.session_call("GetSessionByPid", (process.pid, process.start))?;
        process.check()?;
        if valid_row(&row) {
            Ok(row)
        } else {
            Err(libc::EPROTO)
        }
    }
    pub fn owner(&self, process: &Process) -> Result<u32> {
        let (uid,): (u32,) = self.session_call("GetOwnerUidByPid", (process.pid, process.start))?;
        process.check()?;
        if uid == u32::MAX {
            Err(libc::EPROTO)
        } else {
            Ok(uid)
        }
    }
    pub fn sessions(&self) -> Result<Vec<Session>> {
        let (rows,): (Vec<Session>,) = self.session_call("ListSessions", ())?;
        if rows.iter().all(valid_row) {
            Ok(rows)
        } else {
            Err(libc::EPROTO)
        }
    }
    pub fn attrs(&self, sid: &str) -> Result<HashMap<String, String>> {
        self.session_call::<_, (HashMap<String, String>,)>("GetSessionAttrs", (sid,))
            .map(|x| x.0)
    }
    pub fn recorded_seat(&self, sid: &str) -> Result<Option<String>> {
        seat_from_attrs(self.attrs(sid)?)
    }
    pub fn activity(&self, sid: &str) -> Result<bool> {
        let Some(seat) = self.recorded_seat(sid)? else {
            return Ok(false);
        };
        let (pid, start): (u32, u64) = self.session_call("GetSessionMasterPid", (sid,))?;
        if pid == 0 || pid > i32::MAX as u32 || start == 0 {
            return Err(libc::EPROTO);
        }
        self.context(&seat, pid, start)
    }
}

fn valid_row(row: &Session) -> bool {
    valid_sid(&row.0) && row.1 != u32::MAX
}
pub fn valid_sid(sid: &str) -> bool {
    sid.len() == 32
        && sid
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn seat_from_attrs(mut attrs: HashMap<String, String>) -> Result<Option<String>> {
    match attrs.remove("XDG_SEAT") {
        Some(seat)
            if seat.starts_with("seat")
                && seat.len() <= 255
                && !seat.chars().any(char::is_control) =>
        {
            Ok(Some(seat))
        }
        Some(_) => Err(libc::EPROTO),
        None => Ok(None),
    }
}
fn io_errno(e: io::Error) -> i32 {
    e.raw_os_error().unwrap_or(libc::EIO)
}

pub struct Process {
    fd: OwnedFd,
    pid: u32,
    start: u64,
}
impl Process {
    pub fn open(pid: libc::pid_t) -> Result<Self> {
        if pid < 0 {
            return Err(libc::EINVAL);
        }
        let pid = if pid == 0 {
            std::process::id()
        } else {
            pid as u32
        };
        // SAFETY: syscall has scalar arguments and returns an owned descriptor.
        let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if raw < 0 {
            return Err(io_errno(io::Error::last_os_error()));
        }
        Self::identify(unsafe { OwnedFd::from_raw_fd(raw as RawFd) })
    }
    pub fn from_fd(fd: RawFd) -> Result<Self> {
        if fd < 0 {
            return Err(libc::EBADF);
        }
        // Duplicate untrusted descriptor numbers before borrowing them in Rust.
        let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
        if copy < 0 {
            return Err(io_errno(io::Error::last_os_error()));
        }
        Self::identify(unsafe { OwnedFd::from_raw_fd(copy) })
    }
    fn identify(fd: OwnedFd) -> Result<Self> {
        let raw = fd.as_raw_fd();
        let link = fs::read_link(format!("/proc/self/fd/{raw}")).map_err(io_errno)?;
        if link.as_os_str() != "anon_inode:[pidfd]" {
            return Err(libc::EBADF);
        }
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{raw}")).map_err(io_errno)?;
        let pid: i32 = info
            .lines()
            .find_map(|l| l.strip_prefix("Pid:\t"))
            .and_then(|s| s.parse().ok())
            .ok_or(libc::EPROTO)?;
        if pid <= 0 {
            return Err(libc::ESRCH);
        }
        let pid = pid as u32;
        let start = start_time(pid)?;
        let process = Self { fd, pid, start };
        process.check()?;
        Ok(process)
    }
    fn check(&self) -> Result<()> {
        if start_time(self.pid)? != self.start {
            return Err(libc::ESTALE);
        }
        let mut poll = libc::pollfd {
            fd: self.fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: a single live descriptor and a writable pollfd.
        match unsafe { libc::poll(&mut poll, 1, 0) } {
            0 => Ok(()),
            n if n > 0 => Err(libc::ESRCH),
            _ => Err(io_errno(io::Error::last_os_error())),
        }
    }
}
fn start_time(pid: u32) -> Result<u64> {
    let stat = fs::read(format!("/proc/{pid}/stat")).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            libc::ESRCH
        } else {
            io_errno(e)
        }
    })?;
    let close = stat.iter().rposition(|&b| b == b')').ok_or(libc::EPROTO)?;
    std::str::from_utf8(&stat[close + 1..])
        .map_err(|_| libc::EPROTO)?
        .split_ascii_whitespace()
        .nth(19)
        .and_then(|s| s.parse().ok())
        .ok_or(libc::EPROTO)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn self_pidfd_round_trips_and_non_pidfds_are_rejected() {
        let p = Process::open(0).unwrap();
        let other = Process::from_fd(p.fd.as_raw_fd()).unwrap();
        assert_eq!((p.pid, p.start), (other.pid, other.start));
        let file = fs::File::open("/dev/null").unwrap();
        assert!(matches!(
            Process::from_fd(file.as_raw_fd()),
            Err(libc::EBADF)
        ));
    }
}

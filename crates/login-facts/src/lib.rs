//! Bus-free public session facts; only seat/activity queries open a bus.
use dbus::{
    arg::{AppendAll, ReadAll},
    blocking::Connection,
};
pub use lib_sessiond::inventory::SessionRecord;
use lib_sessiond::{ErrorCode, ProcessHandle, inventory::Inventory};
use std::{
    cell::OnceCell,
    collections::{BTreeMap, HashMap},
    io,
    os::fd::{BorrowedFd, RawFd},
    time::Duration,
};

pub type Result<T> = std::result::Result<T, i32>;
pub type Session = (String, u32);
type Context = (String, String, u32, u32, u64, bool, bool, bool);
const TIMEOUT: Duration = Duration::from_millis(750);
pub const SESSION_BUS: &str = "org.SGLogin.Sessiond1";
pub const SEAT_BUS: &str = "org.SGLogin.SeatContextd";
const SEAT_PATH: &str = "/org/SGLogin/SeatContextd";
pub const SESSION_IFACE: &str = "org.SGLogin.Sessiond1.Manager";
pub const SEAT_IFACE: &str = "org.SGLogin.SeatContextd.Manager";

pub fn session_errno(e: lib_sessiond::Error) -> i32 {
    match e.code {
        ErrorCode::InvalidArgument => libc::EINVAL,
        ErrorCode::SessionNotFound => libc::ENXIO,
        ErrorCode::NoSession | ErrorCode::MasterNotRecorded => libc::ENODATA,
        ErrorCode::ProcessNotFound => libc::ESRCH,
        ErrorCode::ProcessChanged => libc::ESTALE,
        ErrorCode::NotAuthorized => libc::EACCES,
        _ => libc::EIO,
    }
}

fn bus_errno(e: dbus::Error) -> i32 {
    match e.name().unwrap_or_default() {
        "org.SGLogin.SeatContextd.Error.NotFound" => libc::ENODATA,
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

pub fn pin(conn: &Connection, name: &str) -> Result<String> {
    let (owner,): (String,) = dbus_call(conn, "GetNameOwner", (name,))?;
    let (uid,): (u32,) = dbus_call(conn, "GetConnectionUnixUser", (&owner,))?;
    if uid != 0 || !owner.starts_with(':') {
        return Err(libc::EACCES);
    }
    Ok(owner)
}

#[derive(Clone, Copy, Default)]
pub struct SeatFacts {
    pub tty: bool,
    pub graphical: bool,
}

#[derive(Default)]
pub struct Facts {
    pub inventory: Inventory,
    seat: OnceCell<(Connection, String)>,
}
impl Facts {
    pub fn connect() -> Result<Self> {
        Ok(Self::default())
    }

    fn seat_call<A: AppendAll, R: ReadAll>(&self, method: &str, args: A) -> Result<R> {
        if self.seat.get().is_none() {
            let conn = Connection::new_system().map_err(bus_errno)?;
            let owner = pin(&conn, SEAT_BUS)?;
            let _ = self.seat.set((conn, owner));
        }
        let (conn, owner) = self.seat.get().ok_or(libc::EIO)?;
        let result = conn
            .with_proxy(owner, SEAT_PATH, TIMEOUT)
            .method_call(SEAT_IFACE, method, args)
            .map_err(bus_errno);
        let (current,): (String,) = dbus_call(conn, "GetNameOwner", (SEAT_BUS,))?;
        if current != *owner {
            return Err(libc::ESTALE);
        }
        result
    }

    pub fn context_seats(&self) -> Result<BTreeMap<String, SeatFacts>> {
        let (contexts,): (Vec<(String, bool)>,) = self.seat_call("ListSeats", ())?;
        let mut seats = BTreeMap::<String, SeatFacts>::new();
        for (seat, tty) in contexts {
            if !valid_seat(&seat)
                || seats
                    .insert(
                        seat,
                        SeatFacts {
                            tty,
                            graphical: false,
                        },
                    )
                    .is_some()
            {
                return Err(libc::EPROTO);
            }
        }
        Ok(seats)
    }

    pub fn seats(&self) -> Result<BTreeMap<String, SeatFacts>> {
        let mut seats = self.context_seats()?;
        for device in seat_udev::enumerate_devices().map_err(|_| libc::EIO)? {
            if device.master_of_seat || device.kind == seat_udev::DeviceKind::Drm {
                let facts = seats.entry(device.seat.to_string()).or_default();
                facts.graphical |=
                    device.kind == seat_udev::DeviceKind::Drm && device.devnode.is_some();
            }
        }
        Ok(seats)
    }

    pub fn record(&self, sid: &str) -> Result<SessionRecord> {
        self.inventory
            .session(sid)
            .map_err(session_errno)?
            .ok_or(libc::ENXIO)
    }
    pub fn session(&self, sid: &str) -> Result<Session> {
        let record = self.record(sid)?;
        Ok((record.sid, record.uid))
    }
    pub fn record_by_process(&self, process: &Process) -> Result<SessionRecord> {
        self.inventory
            .session_of(&process.0)
            .map_err(session_errno)?
            .ok_or(libc::ENODATA)
    }
    pub fn by_process(&self, process: &Process) -> Result<Session> {
        let record = self.record_by_process(process)?;
        Ok((record.sid, record.uid))
    }
    pub fn owner(&self, process: &Process) -> Result<u32> {
        self.inventory
            .managed_owner_of(&process.0)
            .map_err(session_errno)?
            .ok_or(libc::ENODATA)
    }
    pub fn sessions(&self) -> Result<Vec<Session>> {
        Ok(self
            .inventory
            .sessions()
            .map_err(session_errno)?
            .into_iter()
            .map(|r| (r.sid, r.uid))
            .collect())
    }
    pub fn attrs(&self, sid: &str) -> Result<HashMap<String, String>> {
        Ok(self.record(sid)?.attributes.into_iter().collect())
    }
    pub fn recorded_seat(&self, sid: &str) -> Result<Option<String>> {
        Ok(seat_of(&self.record(sid)?)?.map(str::to_owned))
    }
    pub fn activity(&self, sid: &str) -> Result<bool> {
        self.activity_of(&self.record(sid)?)
    }
    pub fn activity_of(&self, record: &SessionRecord) -> Result<bool> {
        if seat_of(record)?.is_none() {
            return Ok(true);
        }
        Ok(self
            .live_seat_context(record)?
            .is_some_and(|(_, _, active)| active))
    }

    /// Verify the PAM-recorded seat against the live exact-master context.
    /// The tuple is (seat, VT, effective), not a grant or a credential.
    pub fn live_seat_context(&self, record: &SessionRecord) -> Result<Option<(String, u32, bool)>> {
        let Some(seat) = seat_of(record)? else {
            return Ok(None);
        };
        let Some(master) = self.inventory.live_master(record).map_err(session_errno)? else {
            return Ok(None);
        };
        let result: Result<(Context,)> = self.seat_call(
            "GetContextByMasterPid",
            (seat, master.pid, master.start_time),
        );
        match result {
            Ok(((_, context_seat, vt, pid, start, active, _, effective),))
                if context_seat == seat
                    && pid == master.pid
                    && start == master.start_time
                    && vt <= 63
                    && (!effective || active) =>
            {
                Ok(Some((context_seat, vt, effective)))
            }
            Ok(_) => Err(libc::EPROTO),
            Err(libc::ENODATA) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

pub fn valid_sid(sid: &str) -> bool {
    lib_sessiond::validate_session_id(sid).is_ok()
}
pub fn valid_seat(seat: &str) -> bool {
    seat.starts_with("seat") && seat.len() <= 255 && !seat.chars().any(char::is_control)
}
pub fn seat_of(record: &SessionRecord) -> Result<Option<&str>> {
    match record.attributes.get("XDG_SEAT").map(String::as_str) {
        Some(seat) if valid_seat(seat) => Ok(Some(seat)),
        Some(_) => Err(libc::EPROTO),
        None => Ok(None),
    }
}

fn io_errno(e: io::Error) -> i32 {
    e.raw_os_error().unwrap_or_else(|| {
        if e.kind() == io::ErrorKind::NotFound {
            libc::ESRCH
        } else {
            libc::EIO
        }
    })
}

pub struct Process(ProcessHandle);
impl Process {
    pub fn pid(&self) -> u32 {
        self.0.identity().pid
    }
    pub fn open(pid: libc::pid_t) -> Result<Self> {
        if pid < 0 {
            return Err(libc::EINVAL);
        }
        let pid = if pid == 0 {
            std::process::id()
        } else {
            pid as u32
        };
        ProcessHandle::open(pid).map(Self).map_err(io_errno)
    }
    pub fn from_fd(fd: RawFd) -> Result<Self> {
        if fd < 0 {
            return Err(libc::EBADF);
        }
        // The integer may be invalid. Validate and duplicate it before making a borrowed fd.
        let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
        if copy < 0 {
            return Err(io_errno(io::Error::last_os_error()));
        }
        use std::os::fd::{AsFd, FromRawFd, OwnedFd};
        let copy = unsafe { OwnedFd::from_raw_fd(copy) };
        Self::from_pidfd(copy.as_fd())
    }
    fn from_pidfd(fd: BorrowedFd<'_>) -> Result<Self> {
        ProcessHandle::from_pidfd(fd).map(Self).map_err(io_errno)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::{AsFd, AsRawFd};
    #[test]
    fn self_pidfd_round_trips_and_non_pidfds_are_rejected() {
        let process = Process::open(0).unwrap();
        let duplicated = Process::from_fd(process.0.as_fd().as_raw_fd()).unwrap();
        assert_eq!(process.0.identity(), duplicated.0.identity());
        let file = std::fs::File::open("/dev/null").unwrap();
        assert!(matches!(
            Process::from_fd(file.as_raw_fd()),
            Err(libc::EBADF)
        ));
    }
}

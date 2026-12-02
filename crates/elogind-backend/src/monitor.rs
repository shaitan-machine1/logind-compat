//! Stable eventfd backed by a bounded observer (never a session facts cache).
use dbus::{blocking::Connection, channel::MatchingReceiver, message::MatchRule};
use login_facts::{SEAT_BUS, SEAT_IFACE, SESSION_BUS, SESSION_IFACE, dbus_call, pin};
use std::{
    cell::Cell,
    ffi::{CStr, c_char, c_int, c_void},
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);
thread_local! { static QUERY_STARTED: Cell<Option<u64>> = const { Cell::new(None) }; }
pub fn begin_query() {
    QUERY_STARTED.with(|start| {
        if start.get().is_none() {
            start.set(Some(SEQUENCE.load(Ordering::Acquire)));
        }
    });
}

struct Shared {
    event: OwnedFd,
    generation: Mutex<u64>,
    stop: AtomicBool,
}
impl Shared {
    fn notify(&self) {
        let Ok(mut generation) = self.generation.lock() else {
            return;
        };
        *generation = SEQUENCE.fetch_add(1, Ordering::AcqRel) + 1;
        let data = 1u64.to_ne_bytes();
        // SAFETY: live eventfd and exactly 8 initialized bytes.
        loop {
            let n =
                unsafe { libc::write(self.event.as_raw_fd(), data.as_ptr().cast(), data.len()) };
            if n >= 0 || errno() != libc::EINTR {
                break;
            }
        }
    }
    fn flush(&self, observed: Option<u64>) -> c_int {
        let Ok(generation) = self.generation.try_lock() else {
            return 0;
        };
        if observed.is_some_and(|g| g < *generation) {
            return 0;
        }
        let mut value = 0u64;
        // SAFETY: live nonblocking eventfd and correctly sized writable output.
        let n = unsafe {
            libc::read(
                self.event.as_raw_fd(),
                (&mut value as *mut u64).cast(),
                size_of::<u64>(),
            )
        };
        if n < 0 {
            let error = errno();
            if error != libc::EAGAIN {
                return -error;
            }
        }
        0
    }
}
struct Monitor {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    pid: u32,
}
impl Monitor {
    fn new(machine: bool) -> std::result::Result<Self, i32> {
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        if fd < 0 {
            return Err(errno());
        }
        let shared = Arc::new(Shared {
            event: unsafe { OwnedFd::from_raw_fd(fd) },
            generation: Mutex::new(0),
            stop: AtomicBool::new(false),
        });
        let worker = if machine {
            None
        } else {
            let worker_shared = shared.clone();
            Some(
                thread::Builder::new()
                    .name("elogind-monitor".into())
                    .spawn(move || observe(worker_shared))
                    .map_err(|e| e.raw_os_error().unwrap_or(libc::EAGAIN))?,
            )
        };
        Ok(Self {
            shared,
            worker,
            pid: std::process::id(),
        })
    }
}
fn errno() -> i32 {
    io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or(libc::EIO)
}
fn subscribe(
    conn: &Connection,
    shared: &Arc<Shared>,
    rebound: &Arc<AtomicBool>,
) -> login_facts::Result<()> {
    let rule = MatchRule::new_signal("org.freedesktop.DBus", "NameOwnerChanged")
        .with_strict_sender("org.freedesktop.DBus");
    let base = rule.match_str();
    for name in [SESSION_BUS, SEAT_BUS] {
        dbus_call::<_, ()>(conn, "AddMatch", (format!("{base},arg0='{name}'"),))?;
    }
    // libdbus' Rust matcher has no arg0 filter and dispatches one callback.
    let invalidate = shared.clone();
    let rebound = rebound.clone();
    conn.start_receive(
        rule,
        Box::new(move |msg, _| {
            if matches!(msg.get1::<&str>(), Some(SESSION_BUS | SEAT_BUS)) {
                rebound.store(true, Ordering::Release);
                invalidate.notify();
            }
            true
        }),
    );
    for (sender, interface, members) in [
        (SEAT_BUS, SEAT_IFACE, &["StateChanged"][..]),
        (
            SESSION_BUS,
            SESSION_IFACE,
            &["SessionNew", "SessionRemoved"][..],
        ),
    ] {
        let Ok(owner) = pin(conn, sender) else {
            continue;
        };
        for &member in members {
            let rule = MatchRule::new_signal(interface, member).with_strict_sender(owner.clone());
            dbus_call::<_, ()>(conn, "AddMatch", (rule.match_str(),))?;
            let shared = shared.clone();
            conn.start_receive(
                rule,
                Box::new(move |_, _| {
                    shared.notify();
                    true
                }),
            );
        }
    }
    Ok(())
}
fn observe(shared: Arc<Shared>) {
    // Report loss/reattachment, without imposing a dependency on a provider
    // when the monitor is created. No fact queries run on this observer.
    while !shared.stop.load(Ordering::Acquire) {
        let rebound = Arc::new(AtomicBool::new(false));
        if let Ok(conn) = Connection::new_system()
            && subscribe(&conn, &shared, &rebound).is_ok()
        {
            shared.notify();
            while !shared.stop.load(Ordering::Acquire) && !rebound.load(Ordering::Acquire) {
                if conn.process(Duration::from_millis(100)).is_err() {
                    shared.notify();
                    break;
                }
            }
        }
        if !shared.stop.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(100));
        }
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn sglogin_login_monitor_new(
    category: *const c_char,
    out: *mut *mut c_void,
) -> c_int {
    if out.is_null() {
        return -libc::EINVAL;
    }
    let machine = if category.is_null() {
        false
    } else {
        match unsafe { CStr::from_ptr(category) }.to_bytes() {
            b"machine" => true,
            b"session" | b"uid" | b"seat" => false,
            _ => return -libc::EINVAL,
        }
    };
    crate::code(|| {
        let monitor = Monitor::new(machine)?;
        unsafe { out.write(Box::into_raw(Box::new(monitor)).cast()) };
        Ok(0)
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn sglogin_login_monitor_get_fd(monitor: *mut Monitor) -> c_int {
    match unsafe { monitor.as_ref() } {
        Some(monitor) if monitor.pid == std::process::id() => monitor.shared.event.as_raw_fd(),
        _ => -libc::EINVAL,
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn sglogin_login_monitor_flush(monitor: *mut Monitor) -> c_int {
    match unsafe { monitor.as_ref() } {
        Some(monitor) if monitor.pid == std::process::id() => {
            monitor.shared.flush(QUERY_STARTED.with(Cell::take))
        }
        _ => -libc::EINVAL,
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn sglogin_login_monitor_unref(monitor: *mut Monitor) -> *mut Monitor {
    if unsafe { monitor.as_ref() }.is_some_and(|m| m.pid == std::process::id()) {
        let monitor = unsafe { Box::from_raw(monitor) };
        monitor.shared.stop.store(true, Ordering::Release);
        // Do not leave a worker executing from a potentially unloaded library.
        if let Some(worker) = monitor.worker {
            let _ = worker.join();
        }
    }
    ptr::null_mut()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_change_during_callback_survives_flush() {
        let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
        assert!(fd >= 0);
        let shared = Shared {
            event: unsafe { OwnedFd::from_raw_fd(fd) },
            generation: Mutex::new(0),
            stop: AtomicBool::new(false),
        };
        let ready = || {
            let mut p = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            unsafe { libc::poll(&mut p, 1, 0) }
        };
        shared.notify();
        assert_eq!(ready(), 1);
        begin_query();
        shared.notify();
        assert_eq!(shared.flush(QUERY_STARTED.with(Cell::take)), 0);
        assert_eq!(ready(), 1);
        begin_query();
        assert_eq!(shared.flush(QUERY_STARTED.with(Cell::take)), 0);
        assert_eq!(ready(), 0);
    }
}

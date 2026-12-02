//! Disposable provider for private-bus tests; never run outside their namespace.
use dbus::{
    Message,
    blocking::Connection,
    channel::{MatchingReceiver, Sender},
    message::MatchRule,
};
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const SID: &str = "0123456789abcdef0123456789abcdef";
const SESSION: &str = "org.SGLogin.Sessiond1.Manager";
const CONTEXT: &str = "org.SGLogin.SeatContextd.Manager";
const BASE: &str = "/sys/fs/cgroup/sessiond/user/1000/session";

fn assert_fixture() {
    let mounts = fs::read_to_string("/proc/self/mountinfo").unwrap();
    assert!(mounts.lines().any(|line| {
        line.split_whitespace()
            .nth(3)
            .is_some_and(|root| root.starts_with("/sglogin-tests/"))
            && line.split_whitespace().nth(4) == Some("/sys/fs/cgroup")
    }));
}

fn publish(pid: u32) {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let start = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .nth(19)
        .unwrap();
    let path = PathBuf::from(BASE).join(SID);
    fs::create_dir_all(&path).unwrap();
    let mut attrs = b"scoped-attributes-v1\0".to_vec();
    for (name, value) in [
        ("ready", "1"),
        ("XDG_SEAT", "seat0"),
        ("XDG_SESSION_TYPE", "wayland"),
        ("XDG_SESSION_CLASS", "user"),
    ] {
        attrs.extend_from_slice(&(name.len() as u32).to_le_bytes());
        attrs.extend_from_slice(&(value.len() as u32).to_le_bytes());
        attrs.extend_from_slice(name.as_bytes());
        attrs.extend_from_slice(value.as_bytes());
    }
    let name = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    let record = format!("v2:{pid}:{start}");
    for (key, value) in [
        (c"user.scoped.target.master", record.as_bytes()),
        (c"user.scoped.attributes", &attrs),
    ] {
        assert_eq!(
            unsafe {
                libc::setxattr(
                    name.as_ptr(),
                    key.as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                )
            },
            0
        );
    }
}

fn main() {
    assert_fixture();
    let mut arguments = std::env::args().skip(1);
    let mode = arguments.next().unwrap();
    let pid = arguments
        .next()
        .map(|arg| arg.parse().unwrap())
        .unwrap_or_else(std::process::id);
    let bus = Connection::new_address(&std::env::var("FIXTURE_BUS").unwrap()).unwrap();
    let (name, path, interface) = match mode.as_str() {
        "session" | "empty" => ("org.SGLogin.Sessiond1", "/org/SGLogin/Sessiond1", SESSION),
        "effective" | "ineffective" | "missing" | "failure" => (
            "org.SGLogin.SeatContextd",
            "/org/SGLogin/SeatContextd",
            CONTEXT,
        ),
        _ => panic!("invalid fixture mode"),
    };
    if mode == "session" {
        publish(pid);
    } else if mode == "empty" {
        let scope = Path::new(BASE).join(SID);
        if scope.exists() {
            fs::remove_dir(&scope).unwrap();
        }
    }
    let on = Cell::new(mode == "effective");
    bus.start_receive(
        MatchRule::new_method_call(),
        Box::new(move |call, conn| {
            if call.path().as_deref() != Some(path)
                || call.interface().as_deref() != Some(interface)
            {
                return true;
            }
            let error = |name: &str| Message::error(&call, &name.into(), c"fixture result");
            let reply = match call.member().as_deref() {
                Some("ListSeats") if interface == CONTEXT => call
                    .method_return()
                    .append1(vec![("seat0", true), ("seat-empty", false)]),
                Some("GetContextByMasterPid") if interface == CONTEXT => {
                    let (seat, pid, start) = call.read3::<String, u32, u64>().unwrap();
                    match mode.as_str() {
                        "missing" => error("org.SGLogin.SeatContextd.Error.NotFound"),
                        "failure" => error("org.SGLogin.SeatContextd.Error.BackendError"),
                        _ => call.method_return().append1((
                            "fixture-context",
                            seat,
                            7u32,
                            pid,
                            start,
                            true,
                            true,
                            on.get(),
                        )),
                    }
                }
                Some("Notify") if interface == SESSION => {
                    let (member, sid) = call.read2::<String, String>().unwrap();
                    assert!(matches!(member.as_str(), "SessionNew" | "SessionRemoved"));
                    conn.send(
                        Message::new_signal(path, interface, &member)
                            .unwrap()
                            .append2(sid, 1000u32),
                    )
                    .unwrap();
                    call.method_return()
                }
                Some("Toggle") if interface == CONTEXT => {
                    on.set(!on.get());
                    conn.send(
                        Message::new_signal(path, interface, "StateChanged")
                            .unwrap()
                            .append1(42u64),
                    )
                    .unwrap();
                    call.method_return()
                }
                _ => error("org.freedesktop.DBus.Error.UnknownMethod"),
            };
            conn.send(reply).unwrap();
            true
        }),
    );
    bus.request_name(name, false, false, true).unwrap();
    println!("ready");
    loop {
        bus.process(Duration::from_secs(1)).unwrap();
    }
}

//! Disposable native facts providers. Use only inside the private-bus harness.
use dbus::{
    Message,
    blocking::Connection,
    channel::{MatchingReceiver, Sender},
    message::MatchRule,
};
use std::{collections::HashMap, time::Duration};
const SID: &str = "0123456789abcdef0123456789abcdef";
fn main() {
    let mode = std::env::args().nth(1).unwrap();
    let bus = Connection::new_address(&std::env::var("FIXTURE_BUS").unwrap()).unwrap();
    let (name, path, interface) = match mode.as_str() {
        "session" | "empty" => (
            "org.SGLogin.Sessiond1",
            "/org/SGLogin/Sessiond1",
            "org.SGLogin.Sessiond1.Manager",
        ),
        "effective" | "ineffective" | "missing" | "failure" => (
            "org.SGLogin.SeatContextd",
            "/org/SGLogin/SeatContextd",
            "org.SGLogin.SeatContextd.Manager",
        ),
        _ => panic!("invalid fixture mode"),
    };
    bus.start_receive(
        MatchRule::new_method_call(),
        Box::new(move |call, conn| {
            if call.path().as_deref() != Some(path)
                || call.interface().as_deref() != Some(interface)
            {
                return true;
            }
            let row = || (SID.to_owned(), 1000u32, "/run/user/1000".to_owned());
            let error = |name: &str| Message::error(&call, &name.into(), c"fixture result");
            let reply = match call.member().as_deref() {
                Some("GetSession" | "GetSessionByPid") => call.method_return().append1(row()),
                Some("GetOwnerUidByPid") => call.method_return().append1(1000u32),
                Some("ListSessions") => {
                    let rows = if mode == "empty" { vec![] } else { vec![row()] };
                    call.method_return().append1(rows)
                }
                Some("GetSessionAttrs") => call.method_return().append1(HashMap::from([
                    ("XDG_SEAT", "seat0"),
                    ("XDG_SESSION_TYPE", "wayland"),
                ])),
                Some("GetSessionMasterPid") => call.method_return().append2(42u32, 17u64),
                Some("GetContextByMasterPid") => {
                    assert_eq!(
                        call.read3::<String, u32, u64>().unwrap(),
                        ("seat0".into(), 42, 17)
                    );
                    match mode.as_str() {
                        "missing" => error("org.SGLogin.SeatContextd.Error.NotFound"),
                        "failure" => error("org.SGLogin.SeatContextd.Error.BackendError"),
                        _ => call.method_return().append1((
                            "00000000-0000-0000-0000-000000000000",
                            "seat0",
                            7u32,
                            42u32,
                            17u64,
                            true,
                            true,
                            mode == "effective",
                        )),
                    }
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

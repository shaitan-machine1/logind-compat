mod handle_inhibitors;
mod native;
mod policy;
mod seat_objects;

use dbus::{
    Message, Path,
    arg::{ArgType, PropMap, ReadAll, Variant},
    blocking::{Connection, SyncConnection},
    channel::{MatchingReceiver, Sender},
    message::MatchRule,
};
use login_facts::{Facts, Process, SEAT_BUS, SESSION_BUS, SESSION_IFACE, valid_sid};
use native::{Power, Snapshot};
use policy::{Caller, Verdict};
use std::{
    collections::HashMap,
    ffi::CString,
    fs::File,
    io::Write,
    os::fd::FromRawFd,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const NAME: &str = "org.freedesktop.login1";
const SEAT_MARKER: &str = "/run/systemd/seats";
const PATH: &str = "/org/freedesktop/login1";
const SESSION_PATH: &str = "/org/freedesktop/login1/session/";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const PROPS: &str = native::PROPS;
const SKIP_BLOCK: u64 = 16;
const NO_SESSION: &str = "org.freedesktop.login1.NoSuchSession";
const INHIBITED: &str = "org.freedesktop.DBus.Error.AccessDenied";
const BACKEND_FIELDS: &[&str] = &[
    "PreparingForSleep",
    "PreparingForShutdown",
    "InhibitDelayMaxUSec",
    "BlockInhibited",
    "DelayInhibited",
    "LidClosed",
];

#[derive(Debug)]
struct Error {
    name: &'static str,
    text: String,
}
type Result<T> = std::result::Result<T, Error>;
impl Error {
    fn new(name: &'static str, text: impl ToString) -> Self {
        Self {
            name,
            text: text.to_string(),
        }
    }
    fn failed(text: impl ToString) -> Self {
        Self::new("org.freedesktop.DBus.Error.Failed", text)
    }
    fn denied(text: impl ToString) -> Self {
        Self::new("org.freedesktop.DBus.Error.AccessDenied", text)
    }
    fn invalid(text: impl ToString) -> Self {
        Self::new("org.freedesktop.DBus.Error.InvalidArgs", text)
    }
    fn busy(text: impl ToString) -> Self {
        Self::new("org.freedesktop.login1.OperationInProgress", text)
    }
    fn facts(errno: i32) -> Self {
        let text = std::io::Error::from_raw_os_error(errno);
        match errno {
            libc::ENOENT | libc::ENXIO | libc::ENODATA | libc::ESRCH => Self::new(NO_SESSION, text),
            libc::EACCES => Self::denied(text),
            libc::EINVAL => Self::invalid(text),
            _ => Self::failed(text),
        }
    }
    fn native(error: dbus::Error) -> Self {
        match error
            .name()
            .and_then(|n| n.strip_prefix("org.SGLogin.SeatPowerd.Error."))
        {
            Some("Inhibited" | "NotAuthorized") => Self::denied(error),
            Some("Busy") => Self::busy(error),
            Some("NotSupported") => Self::new("org.freedesktop.DBus.Error.NotSupported", error),
            Some("InvalidArgument") => Self::invalid(error),
            _ => Self::failed(error),
        }
    }
    fn reply(self, call: &Message) -> Message {
        call.error(
            &self.name.into(),
            &CString::new(self.text.replace('\0', "?")).expect("NUL removed"),
        )
    }
}
fn args<A: ReadAll>(call: &Message) -> Result<A> {
    let mut iter = call.iter_init();
    let args = A::read(&mut iter).map_err(Error::invalid)?;
    if iter.arg_type() == ArgType::Invalid {
        Ok(args)
    } else {
        Err(Error::invalid("trailing arguments"))
    }
}
fn interactive_header(call: &Message) -> Result<bool> {
    let mut flag = false;
    // libdbus' Rust API doesn't expose the header flag; the wire flags byte is
    // always at offset 2, independent of endian or body signature.
    call.marshal(|bytes| {
        flag = bytes.get(2).is_some_and(|flags| flags & 4 != 0);
        Ok(())
    })
    .map_err(|()| Error::invalid("cannot inspect message flags"))?;
    Ok(flag)
}

#[derive(Clone, Copy)]
enum Action {
    PowerOff,
    Reboot,
    Suspend,
}
impl Action {
    fn method(self) -> &'static str {
        match self {
            Self::PowerOff => "PowerOff",
            Self::Reboot => "Reboot",
            Self::Suspend => "Suspend",
        }
    }
    fn policy(self) -> &'static str {
        match self {
            Self::PowerOff => "power-off",
            Self::Reboot => "reboot",
            Self::Suspend => "suspend",
        }
    }
    fn category(self) -> &'static str {
        if matches!(self, Self::Suspend) {
            "sleep"
        } else {
            "shutdown"
        }
    }
    fn blocked(self, state: &Snapshot) -> bool {
        state
            .block
            .split(':')
            .any(|category| category == self.category())
    }
}
fn power_call(
    conn: &Connection,
    call: &Message,
    action: Action,
    capability: bool,
    flags: bool,
) -> Result<Message> {
    let (requested_skip, interactive) = if capability {
        args::<()>(call)?;
        (false, false)
    } else if flags {
        let (flags,): (u64,) = args(call)?;
        if flags & !SKIP_BLOCK != 0 {
            return Err(Error::invalid("only flag 16 is supported"));
        }
        (flags != 0, interactive_header(call)?)
    } else {
        let (interactive,): (bool,) = args(call)?;
        (false, interactive || interactive_header(call)?)
    };
    let power = Power::open(conn)?;
    if !power.support(action.method())? {
        return if capability {
            Ok(call.method_return().append1("na"))
        } else {
            Err(Error::new(
                "org.freedesktop.DBus.Error.NotSupported",
                "operation backend unavailable",
            ))
        };
    }
    let caller = Caller::new(conn, call)?;
    let facts = Facts::connect().map_err(Error::facts)?;
    let multiple = caller.other_user_sessions(&facts)?;
    let blocked = action.blocked(&power.observers_snapshot()?);
    if blocked && !requested_skip && (!capability || !matches!(action, Action::PowerOff)) {
        return if capability {
            Ok(call.method_return().append1("no"))
        } else {
            Err(Error::new(
                INHIBITED,
                "operation is blocked by an inhibitor",
            ))
        };
    }
    let suffix = action.policy();
    let mut verdict = Verdict::Yes;
    if multiple {
        verdict = caller.authorize(
            conn,
            &format!("{suffix}-multiple-sessions"),
            interactive,
            false,
        )?;
    }
    if blocked && verdict != Verdict::No {
        verdict = verdict.min(caller.authorize(
            conn,
            &format!("{suffix}-ignore-inhibit"),
            interactive,
            true,
        )?);
    } else if !multiple && !blocked {
        verdict = caller.authorize(conn, suffix, interactive, false)?;
    }
    if capability {
        return Ok(call.method_return().append1(verdict.as_str()));
    }
    verdict.require()?;
    caller.check_live(conn)?;
    // A new other-user session must not inherit an ordinary authorization.
    if !multiple && caller.other_user_sessions(&Facts::connect().map_err(Error::facts)?)? {
        return Err(Error::busy("the session set changed during authorization"));
    }
    // Only actual ignore-inhibit authorization can select the flag. A blocker
    // arriving after ordinary authorization is handled by native admission.
    if blocked && requested_skip {
        power.effect::<_, ()>("PowerOffWithFlags", (SKIP_BLOCK,))?;
    } else {
        power.effect::<_, ()>(action.method(), ())?;
    }
    Ok(call.method_return())
}
fn inhibit(conn: &Connection, call: &Message, state: &State) -> Result<Message> {
    let (what, who, why, mode): (String, String, String, String) = args(call)?;
    let (what, local) = handle_inhibitors::parse(&what, &mode)?;
    if who.len() > 256
        || why.len() > 1024
        || who.chars().any(char::is_control)
        || why.chars().any(char::is_control)
    {
        return Err(Error::invalid("invalid inhibitor labels"));
    }
    let caller = Caller::new(conn, call)?;
    for category in what.split(':') {
        caller
            .authorize(
                conn,
                &if local {
                    format!("inhibit-{category}")
                } else {
                    format!("inhibit-{mode}-{category}")
                },
                interactive_header(call)?,
                false,
            )?
            .require()?;
    }
    let pid = caller.process()?.pid();
    caller.check_live(conn)?;
    let fd = if local {
        use std::os::fd::IntoRawFd;
        let owned = state.handles.add((what, who, why, mode, caller.uid, pid))?;
        // Transfer the pipe end exactly once to the D-Bus descriptor type.
        unsafe { dbus::arg::OwnedFd::from_raw_fd(owned.into_raw_fd()) }
    } else {
        let (fd,): (dbus::arg::OwnedFd,) =
            Power::open(conn)?.effect("InhibitFor", (what, who, why, mode, caller.uid, pid))?;
        fd
    };
    Ok(call.method_return().append1(fd))
}

#[derive(Default)]
struct State {
    locked: Mutex<HashMap<String, bool>>,
    handles: handle_inhibitors::Holds,
}
fn session_path(sid: &str) -> Path<'static> {
    // Equivalent to the bus label escape for a validated lowercase hex SID.
    let mut suffix = String::with_capacity(34);
    if sid.as_bytes()[0].is_ascii_digit() {
        use std::fmt::Write;
        write!(&mut suffix, "_{:02x}{}", sid.as_bytes()[0], &sid[1..]).unwrap();
    } else {
        suffix.push_str(sid);
    }
    Path::from(format!("{SESSION_PATH}{suffix}"))
}
fn path_sid(path: &str) -> Option<String> {
    let label = path.strip_prefix(SESSION_PATH)?;
    let sid = if let Some(tail) = label.strip_prefix("_3") {
        tail
    } else {
        label
    };
    (valid_sid(sid) && &*session_path(sid) == path).then(|| sid.to_owned())
}
fn lock_session(
    conn: &Connection,
    call: &Message,
    outgoing: &SyncConnection,
    requested: &str,
) -> Result<Message> {
    let caller = Caller::new(conn, call)?;
    let facts = Facts::connect().map_err(Error::facts)?;
    let own_session = if requested.is_empty() || requested == "auto" {
        Some(facts.by_process(&caller.process()?).map_err(Error::facts)?)
    } else if caller.uid != 0 {
        match facts.by_process(&caller.process()?) {
            Ok(row) => Some(row),
            Err(libc::ENODATA | libc::ENXIO) => None,
            Err(errno) => return Err(Error::facts(errno)),
        }
    } else {
        None
    };
    let target = match requested {
        "" | "auto" => own_session
            .as_ref()
            .expect("caller session resolved")
            .0
            .as_str(),
        id if valid_sid(id) => id,
        _ => return Err(Error::new(NO_SESSION, "invalid session ID")),
    };
    let record = facts.record(target).map_err(Error::facts)?;
    if caller.uid != 0
        && !own_session
            .as_ref()
            .is_some_and(|(sid, uid)| sid == target && *uid == caller.uid)
    {
        caller
            .authorize(conn, "lock-sessions", interactive_header(call)?, false)?
            .require()?;
    }
    caller.check_live(conn)?;
    if facts.record(target).map_err(Error::facts)? != record {
        return Err(Error::busy("target session changed during authorization"));
    }
    outgoing
        .send(Message::new_signal(&*session_path(target), SESSION, "Lock").map_err(Error::failed)?)
        .map_err(|()| Error::failed("could not send Lock signal"))?;
    Ok(call.method_return())
}
fn session_call(
    conn: &Connection,
    call: &Message,
    state: &State,
    outgoing: &SyncConnection,
    id: &str,
    member: &str,
) -> Result<Message> {
    if member == "Lock" {
        args::<()>(call)?;
        return lock_session(conn, call, outgoing, id);
    }
    let facts = Facts::connect().map_err(Error::facts)?;
    let row = facts.session(id).map_err(Error::facts)?;
    let caller = Caller::new(conn, call)?;
    match member {
        "SetLockedHint" => {
            let (locked,): (bool,) = args(call)?;
            if caller.uid != row.1
                || facts
                    .by_process(&caller.process()?)
                    .map_err(Error::facts)?
                    .0
                    != id
            {
                return Err(Error::denied("sender is not in this session"));
            }
            let mut hints = state.locked.lock().unwrap();
            if !hints.contains_key(id) && hints.len() >= 4096 {
                return Err(Error::busy("locked hint limit"));
            }
            let was = if locked {
                hints.insert(id.to_owned(), true)
            } else {
                hints.remove(id)
            };
            if was.unwrap_or(false) != locked {
                let mut props = PropMap::new();
                props.insert("LockedHint".into(), Variant(Box::new(locked)));
                emit_props(outgoing, &session_path(id), SESSION, props, Vec::new());
            }
        }
        "SetBrightness" => {
            let (subsystem, name, value): (String, String, u32) = args(call)?;
            if subsystem != "backlight"
                || name.is_empty()
                || name.len() > 255
                || name.contains('/')
                || name == "."
                || name == ".."
            {
                return Err(Error::invalid("expected a kernel backlight name"));
            }
            if (caller.uid != 0 && caller.uid != row.1)
                || facts.recorded_seat(id).map_err(Error::facts)?.is_none()
                || !facts.activity(id).map_err(Error::facts)?
            {
                return Err(Error::denied("not authorized for this foreground session"));
            }
            let power = Power::open(conn)?;
            type Backlights = Vec<(String, String, String, String, u32, u32)>;
            let (rows,): (Backlights,) = power.effect("ListBacklights", ())?;
            let mut matching = rows.into_iter().filter(|row| row.1 == name);
            let id = matching
                .next()
                .ok_or_else(|| Error::invalid("unknown kernel backlight"))?
                .0;
            if matching.next().is_some() {
                return Err(Error::failed("ambiguous kernel backlight"));
            }
            caller.check_live(conn)?;
            let (_actual,): (u32,) = power.effect("SetBrightness", (id, value))?;
        }
        _ => return Err(unknown_method()),
    }
    Ok(call.method_return())
}
fn unknown_method() -> Error {
    Error::new(
        "org.freedesktop.DBus.Error.UnknownMethod",
        "unsupported login1 method",
    )
}
fn properties(
    conn: &Connection,
    call: &Message,
    state: &State,
    id: Option<&str>,
    seat: Option<&str>,
    member: &str,
) -> Result<Message> {
    let (iface, property): (String, Option<String>) = match member {
        "Get" => {
            let (iface, name) = args(call)?;
            (iface, Some(name))
        }
        "GetAll" => {
            let (iface,) = args(call)?;
            (iface, None)
        }
        _ => return Err(unknown_method()),
    };
    let expected = if id.is_some() {
        SESSION
    } else if seat.is_some() {
        seat_objects::SEAT
    } else {
        MANAGER
    };
    if iface != expected && !iface.is_empty() {
        return Err(Error::invalid("unknown property interface"));
    }
    let mut props = if let Some(sid) = id {
        let facts = Facts::connect().map_err(Error::facts)?;
        let mut props = if property.as_deref() == Some("LockedHint") {
            facts.record(sid).map_err(Error::facts)?;
            PropMap::new()
        } else {
            seat_objects::session_properties(&facts, sid)?
        };
        props.insert(
            "LockedHint".into(),
            Variant(Box::new(
                state
                    .locked
                    .lock()
                    .unwrap()
                    .get(sid)
                    .copied()
                    .unwrap_or(false),
            )),
        );
        props
    } else if let Some(seat) = seat {
        seat_objects::seat_properties(seat)?
    } else {
        let snapshot = Power::open(conn).and_then(|p| p.observers_snapshot());
        let local = state.handles.blocked();
        match snapshot {
            Ok(snapshot) => snapshot.props_with_local(&local),
            Err(error)
                if error.name == "org.freedesktop.DBus.Error.NameHasNoOwner"
                    && property.as_deref() == Some("BlockInhibited") =>
            {
                PropMap::from([(
                    "BlockInhibited".into(),
                    Variant(Box::new(local) as Box<dyn dbus::arg::RefArg>),
                )])
            }
            Err(err) => return Err(err),
        }
    };
    if let Some(property) = property {
        if let Some(value) = props.remove(&property) {
            Ok(call.method_return().append1(value))
        } else if property == "LidClosed" && expected == MANAGER {
            Err(Error::failed("lid state is not known"))
        } else {
            Err(Error::new(
                "org.freedesktop.DBus.Error.UnknownProperty",
                "unknown login1 property",
            ))
        }
    } else {
        Ok(call.method_return().append1(props))
    }
}
fn dispatch(call: &Message, state: &State, outgoing: &SyncConnection) -> Result<Message> {
    let path = call
        .path()
        .ok_or_else(|| Error::invalid("no object path"))?;
    let member = call.member().ok_or_else(|| Error::invalid("no method"))?;
    let iface = call.interface();
    let iface = iface.as_deref().unwrap_or("");
    let id = path_sid(&path);
    let seat = seat_objects::name(&path);
    if &*path != PATH && id.is_none() && seat.is_none() {
        return Err(Error::new(
            "org.freedesktop.DBus.Error.UnknownObject",
            "unknown login1 object",
        ));
    }
    if iface == "org.freedesktop.DBus.Peer" && &*member == "Ping" {
        args::<()>(call)?;
        return Ok(call.method_return());
    }
    if iface == "org.freedesktop.DBus.Introspectable" && &*member == "Introspect" {
        args::<()>(call)?;
        return Ok(call.method_return().append1(if id.is_some() {
            include_str!("../dbus/session.xml")
        } else if seat.is_some() {
            include_str!("../dbus/seat.xml")
        } else {
            include_str!("../dbus/manager.xml")
        }));
    }
    let conn = Connection::new_system().map_err(Error::failed)?;
    if iface == PROPS {
        return properties(&conn, call, state, id.as_deref(), seat.as_deref(), &member);
    }
    if let Some(id) = id {
        if iface != SESSION {
            return Err(unknown_method());
        }
        return session_call(&conn, call, state, outgoing, &id, &member);
    }
    if iface != MANAGER || seat.is_some() {
        return Err(unknown_method());
    }
    match &*member {
        "CanHibernate" | "CanHybridSleep" => {
            args::<()>(call)?;
            Ok(call.method_return().append1("na"))
        }
        "CanPowerOff" | "PowerOff" | "PowerOffWithFlags" => power_call(
            &conn,
            call,
            Action::PowerOff,
            member.starts_with("Can"),
            member.ends_with("WithFlags"),
        ),
        "CanReboot" | "Reboot" => power_call(
            &conn,
            call,
            Action::Reboot,
            member.starts_with("Can"),
            false,
        ),
        "CanSuspend" | "Suspend" => power_call(
            &conn,
            call,
            Action::Suspend,
            member.starts_with("Can"),
            false,
        ),
        "Inhibit" => inhibit(&conn, call, state),
        "ListInhibitors" => {
            args::<()>(call)?;
            type Rows = Vec<handle_inhibitors::Row>;
            let mut rows = match Power::open(&conn) {
                Ok(power) => {
                    let (mut system, access): (Rows, Rows) = power.effect("ListInhibitors", ())?;
                    system.extend(access);
                    system
                }
                Err(error) if error.name == "org.freedesktop.DBus.Error.NameHasNoOwner" => {
                    Vec::new()
                }
                Err(error) => return Err(error),
            };
            rows.extend(state.handles.rows());
            Ok(call.method_return().append1(rows))
        }
        "LockSession" => {
            let (id,): (String,) = args(call)?;
            lock_session(&conn, call, outgoing, &id)
        }
        "GetSession" => {
            let (id,): (String,) = args(call)?;
            let facts = Facts::connect().map_err(Error::facts)?;
            let row = if id == "auto" || id.is_empty() {
                facts.by_process(&Caller::new(&conn, call)?.process()?)
            } else if valid_sid(&id) {
                facts.session(&id)
            } else {
                return Err(Error::new(NO_SESSION, "invalid session ID"));
            };
            Ok(call
                .method_return()
                .append1(session_path(&row.map_err(Error::facts)?.0)))
        }
        "GetSessionByPID" => {
            let (pid,): (u32,) = args(call)?;
            let process = if pid == 0 {
                Caller::new(&conn, call)?.process()?
            } else {
                Process::open(i32::try_from(pid).map_err(Error::invalid)?).map_err(Error::facts)?
            };
            let row = Facts::connect()
                .and_then(|f| f.by_process(&process))
                .map_err(Error::facts)?;
            Ok(call.method_return().append1(session_path(&row.0)))
        }
        _ => Err(unknown_method()),
    }
}

fn emit_props(conn: &SyncConnection, path: &str, iface: &str, props: PropMap, invalid: Vec<&str>) {
    if props.is_empty() && invalid.is_empty() {
        return;
    }
    let _ = conn.send(
        Message::new_signal(path, PROPS, "PropertiesChanged")
            .unwrap()
            .append3(iface, props, invalid),
    );
}
fn prepare(conn: &SyncConnection, sleep: bool, active: bool) {
    let name = if sleep {
        "PrepareForSleep"
    } else {
        "PrepareForShutdown"
    };
    let _ = conn.send(
        Message::new_signal(PATH, MANAGER, name)
            .unwrap()
            .append1(active),
    );
}

struct Observer {
    owner: Option<String>,
    snapshot: Option<Snapshot>,
    session_owner: Option<String>,
    local_blocks: String,
}
impl Observer {
    fn new() -> Self {
        Self {
            owner: None,
            snapshot: None,
            session_owner: None,
            local_blocks: String::new(),
        }
    }
    fn set_state(&mut self, conn: &SyncConnection, state: Option<Snapshot>) {
        if self.snapshot == state {
            return;
        }
        match state.as_ref() {
            Some(s) => {
                let invalid = if s.lid.is_none()
                    && self.snapshot.as_ref().is_some_and(|old| old.lid.is_some())
                {
                    vec!["LidClosed"]
                } else {
                    Vec::new()
                };
                emit_props(
                    conn,
                    PATH,
                    MANAGER,
                    s.props_with_local(&self.local_blocks),
                    invalid,
                );
            }
            None => emit_props(
                conn,
                PATH,
                MANAGER,
                self.block_property(None),
                BACKEND_FIELDS
                    .iter()
                    .copied()
                    .filter(|&p| p != "BlockInhibited")
                    .collect(),
            ),
        }
        self.snapshot = state;
    }
    fn block_property(&self, snapshot: Option<&Snapshot>) -> PropMap {
        let native = snapshot.map_or("", |s| s.block.as_str());
        let block = handle_inhibitors::merge([native, &self.local_blocks]);
        PropMap::from([(
            "BlockInhibited".into(),
            Variant(Box::new(block) as Box<dyn dbus::arg::RefArg>),
        )])
    }
    fn refresh_local(&mut self, conn: &SyncConnection, state: &State) {
        let local = state.handles.blocked();
        if self.local_blocks != local {
            self.local_blocks = local;
            emit_props(
                conn,
                PATH,
                MANAGER,
                self.block_property(self.snapshot.as_ref()),
                vec![],
            );
        }
    }
    fn refresh(&mut self, outgoing: &SyncConnection, state: &State) {
        let Ok(conn) = Connection::new_system() else {
            return;
        };
        let owner = native::owner(&conn, native::NAME).ok();
        if owner != self.owner {
            self.owner = owner;
            // A lost owner isn't evidence of resume/completion.
            self.set_state(outgoing, None);
        }
        if self.owner.is_some() && self.snapshot.is_none() {
            self.set_state(
                outgoing,
                Power::open(&conn).and_then(|p| p.observers_snapshot()).ok(),
            );
        }
        let session_owner = native::owner(&conn, SESSION_BUS).ok();
        if session_owner != self.session_owner {
            state.locked.lock().unwrap().clear();
            self.session_owner = session_owner;
        }
    }
    fn signal(&mut self, conn: &SyncConnection, state: &State, signal: Message) {
        let sender = signal.sender();
        let member = signal.member();
        let iface = signal.interface();
        let path = signal.path();
        let Some(sender) = sender.as_deref() else {
            return;
        };
        let Some(member) = member.as_deref() else {
            return;
        };
        if sender == "org.freedesktop.DBus" && member == "NameOwnerChanged" {
            self.refresh(conn, state);
        } else if Some(sender) == self.owner.as_deref() && path.as_deref() == Some(native::PATH) {
            if iface.as_deref() == Some(native::OBSERVER)
                && matches!(member, "ActionStarting" | "ActionStopped")
            {
                match signal.get1::<&str>() {
                    Some("suspend") => prepare(conn, true, member == "ActionStarting"),
                    Some("poweroff" | "reboot") => prepare(conn, false, member == "ActionStarting"),
                    _ => {}
                }
            } else if iface.as_deref() == Some(PROPS)
                && member == "PropertiesChanged"
                && let Ok((interface, props, _)) = signal.read3::<String, PropMap, Vec<String>>()
                && interface == native::OBSERVER
                && let Ok(snapshot) = Snapshot::parse(props)
            {
                self.set_state(conn, Some(snapshot));
            }
        } else if Some(sender) == self.session_owner.as_deref()
            && iface.as_deref() == Some(SESSION_IFACE)
            && path.as_deref() == Some("/org/SGLogin/Sessiond1")
            && member == "SessionRemoved"
            && let Some(sid) = signal.get1::<&str>()
        {
            state.locked.lock().unwrap().remove(sid);
        }
    }
}

fn inherit_pipe() -> std::io::Result<Option<File>> {
    let mut args = std::env::args().skip(1);
    let Some(option) = args.next() else {
        return Ok(None);
    };
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "expected --ready-fd WRITE_PIPE_FD",
        )
    };
    if option != "--ready-fd" {
        return Err(invalid());
    }
    let fd: i32 = args
        .next()
        .and_then(|s| s.parse().ok())
        .filter(|fd| *fd >= 3)
        .ok_or_else(invalid)?;
    if args.next().is_some() {
        return Err(invalid());
    }
    // The launcher's one inherited descriptor is transferred before opening any others.
    unsafe {
        let mut stat: libc::stat = std::mem::zeroed();
        if libc::fstat(fd, &mut stat) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if stat.st_mode & libc::S_IFMT != libc::S_IFIFO || flags & libc::O_ACCMODE != libc::O_WRONLY
        {
            return Err(invalid());
        }
        if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Some(File::from_raw_fd(fd)))
    }
}
fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let ready = inherit_pipe()?;
    if unsafe { libc::geteuid() } != 0 {
        return Err("logind-compatd requires UID 0".into());
    }
    let conn = Arc::new(SyncConnection::new_system()?);
    let state = Arc::new(State::default());
    let (tx, rx) = mpsc::sync_channel::<(Message, Instant)>(32);
    let rx = Arc::new(Mutex::new(rx));
    for _ in 0..4 {
        let conn = conn.clone();
        let rx = rx.clone();
        let state = state.clone();
        thread::Builder::new()
            .name("login1-requests".into())
            .spawn(move || {
                loop {
                    let next = rx.lock().unwrap().recv();
                    let Ok((call, at)) = next else { break };
                    let result = if at.elapsed() < Duration::from_secs(5) {
                        dispatch(&call, &state, &conn)
                    } else {
                        Err(Error::busy("request expired before admission"))
                    };
                    if !call.get_no_reply() {
                        let _ = conn.send(result.unwrap_or_else(|error| error.reply(&call)));
                    }
                }
            })?;
    }
    conn.start_receive(
        MatchRule::new_method_call(),
        Box::new(move |call, conn| {
            if let Err(mpsc::TrySendError::Full((call, _))) = tx.try_send((call, Instant::now()))
                && !call.get_no_reply()
            {
                let _ = conn.send(Error::busy("bounded login1 queue is full").reply(&call));
            }
            true
        }),
    );
    let mut observer = Observer::new();
    observer.refresh(&conn, &state);
    let state_for_signals = state.clone();
    let observer = Arc::new(Mutex::new(observer));
    let signal_observer = observer.clone();
    let observe = Box::new(move |signal, conn: &SyncConnection| {
        signal_observer
            .lock()
            .unwrap()
            .signal(conn, &state_for_signals, signal);
        true
    });
    let observer_rule = MatchRule::new_signal(native::OBSERVER, "ActionStarting");
    let mut local_rule = observer_rule;
    local_rule.member = None;
    local_rule.interface = None;
    // Only trusted native events change local hints or emit preparation edges.
    for name in [native::NAME, SESSION_BUS, SEAT_BUS] {
        conn.add_match_no_cb(&format!(
            "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{name}'"
        ))?;
    }
    conn.add_match_no_cb(&format!(
        "type='signal',sender='{}',path='{}'",
        native::NAME,
        native::PATH
    ))?;
    conn.add_match_no_cb(&format!(
        "type='signal',sender='{SESSION_BUS}',member='SessionRemoved'"
    ))?;
    conn.start_receive(local_rule, observe);
    // Stock D-Bus uses this directory's presence to enable its at_console check.
    std::fs::create_dir_all(SEAT_MARKER).map_err(|error| {
        std::io::Error::new(error.kind(), format!("create {SEAT_MARKER}: {error}"))
    })?;
    if conn.request_name(NAME, false, false, true)?
        != dbus::blocking::stdintf::org_freedesktop_dbus::RequestNameReply::PrimaryOwner
    {
        return Err("org.freedesktop.login1 is already owned".into());
    }
    let watch_conn = conn.clone();
    let watch_state = state.clone();
    thread::Builder::new()
        .name("login1-seat-facts".into())
        .spawn(move || seat_objects::watch(&watch_conn, &watch_state))?;
    if let Some(mut pipe) = ready {
        pipe.write_all(b"\n")?;
    }
    loop {
        conn.process(Duration::from_millis(100))?;
        observer.lock().unwrap().refresh_local(&conn, &state);
    }
}

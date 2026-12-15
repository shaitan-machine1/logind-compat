use crate::{Error, Result, State, emit_props, session_path};
use dbus::{
    Path,
    arg::{PropMap, Variant},
    blocking::SyncConnection,
};
use login_facts::{Facts, SessionRecord, seat_of, valid_seat};
use std::{collections::BTreeMap, thread, time::Duration};

pub const SEAT: &str = "org.freedesktop.login1.Seat";
const PREFIX: &str = "/org/freedesktop/login1/seat/";

pub fn path(name: &str) -> Path<'static> {
    let mut encoded = PREFIX.to_owned();
    use std::fmt::Write as _;
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() {
            encoded.push(char::from(byte));
        } else {
            write!(&mut encoded, "_{byte:02x}").unwrap();
        }
    }
    Path::from(encoded)
}

pub fn name(pathname: &str) -> Option<String> {
    let mut encoded = pathname.strip_prefix(PREFIX)?;
    let mut decoded = Vec::new();
    while !encoded.is_empty() {
        if let Some(escaped) = encoded.strip_prefix('_') {
            decoded.push(u8::from_str_radix(escaped.get(..2)?, 16).ok()?);
            encoded = escaped.get(2..)?;
        } else {
            decoded.push(*encoded.as_bytes().first()?);
            encoded = encoded.get(1..)?;
        }
    }
    let decoded = String::from_utf8(decoded).ok()?;
    (valid_seat(&decoded) && &*path(&decoded) == pathname).then_some(decoded)
}

#[derive(Default, Eq, PartialEq)]
struct Graph {
    seats: BTreeMap<String, String>,
    sessions: BTreeMap<String, SessionSeat>,
}

#[derive(Default, Eq, PartialEq)]
struct SessionSeat {
    seat: String,
    active: bool,
    vt: u32,
}

impl SessionSeat {
    fn read(facts: &Facts, record: &SessionRecord) -> Result<Self> {
        let mut result = Self {
            active: seat_of(record).map_err(Error::facts)?.is_none(),
            ..Self::default()
        };
        let context = facts.live_seat_context(record);
        match context {
            Ok(Some((seat, vt, active))) => result = Self { seat, active, vt },
            Ok(None) | Err(libc::EHOSTDOWN) => (),
            Err(errno) => return Err(Error::facts(errno)),
        }
        Ok(result)
    }
    fn props(&self) -> PropMap {
        let seat = if self.seat.is_empty() {
            Path::from("/")
        } else {
            path(&self.seat)
        };
        let mut props = PropMap::new();
        props.insert("Seat".into(), Variant(Box::new((self.seat.clone(), seat))));
        props.insert("Active".into(), Variant(Box::new(self.active)));
        props.insert("VTNr".into(), Variant(Box::new(self.vt)));
        props
    }
}

fn active_property(sid: &str) -> PropMap {
    let object = if sid.is_empty() {
        Path::from("/")
    } else {
        session_path(sid)
    };
    PropMap::from([(
        "ActiveSession".into(),
        Variant(Box::new((sid.to_owned(), object)) as Box<dyn dbus::arg::RefArg>),
    )])
}

impl Graph {
    fn read() -> Result<Self> {
        let facts = Facts::connect().map_err(Error::facts)?;
        let seats = match facts.context_seats() {
            Ok(seats) => seats
                .into_keys()
                .map(|name| (name, String::new()))
                .collect(),
            Err(libc::EHOSTDOWN) => BTreeMap::new(),
            Err(errno) => return Err(Error::facts(errno)),
        };
        let mut graph = Self {
            seats,
            sessions: BTreeMap::new(),
        };
        for record in facts
            .inventory
            .sessions()
            .map_err(|error| Error::facts(login_facts::session_errno(error)))?
        {
            let seat = SessionSeat::read(&facts, &record)?;
            if seat.active && !seat.seat.is_empty() {
                let active = graph
                    .seats
                    .get_mut(&seat.seat)
                    .ok_or_else(|| Error::busy("seat set changed during read"))?;
                if !active.is_empty() {
                    return Err(Error::busy("active session changed during read"));
                }
                *active = record.sid.clone();
            }
            graph.sessions.insert(record.sid, seat);
        }
        Ok(graph)
    }

    fn notify(&self, previous: &Self, conn: &SyncConnection) {
        for (sid, seat) in &self.sessions {
            if previous.sessions.get(sid) != Some(seat) {
                emit_props(
                    conn,
                    &session_path(sid),
                    crate::SESSION,
                    seat.props(),
                    vec![],
                );
            }
        }
        for (name, active) in &self.seats {
            if previous.seats.get(name) != Some(active) {
                emit_props(conn, &path(name), SEAT, active_property(active), vec![]);
            }
        }
        for name in previous
            .seats
            .keys()
            .filter(|name| !self.seats.contains_key(*name))
        {
            emit_props(conn, &path(name), SEAT, active_property(""), vec![]);
        }
    }
}

pub fn session_properties(facts: &Facts, id: &str) -> Result<PropMap> {
    let record = facts.record(id).map_err(Error::facts)?;
    Ok(SessionSeat::read(facts, &record)?.props())
}

pub fn seat_properties(seat: &str) -> Result<PropMap> {
    let graph = Graph::read()?;
    let active = graph
        .seats
        .get(seat)
        .ok_or_else(|| Error::new("org.freedesktop.login1.NoSuchSeat", "unknown seat"))?;
    Ok(active_property(active))
}

pub fn watch(conn: &SyncConnection, state: &State) {
    let mut previous = Graph::default();
    loop {
        // Re-read inventory even without a Sessiond1 owner: daemonless PAM
        // publishes and withdraws readiness locally, without a D-Bus signal.
        if let Ok(graph) = Graph::read() {
            graph.notify(&previous, conn);
            // A hint added concurrently for a newly published session was
            // not in the previous snapshot and must not be pruned here.
            state.locked.lock().unwrap().retain(|sid, _| {
                !previous.sessions.contains_key(sid) || graph.sessions.contains_key(sid)
            });
            previous = graph;
        }
        thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seat_paths_have_a_unique_encoding() {
        for seat in ["seat0", "seat_multi", "seat-é"] {
            assert_eq!(name(&path(seat)).as_deref(), Some(seat));
        }
        assert!(name("/org/freedesktop/login1/seat/seat_30").is_none());
    }
}

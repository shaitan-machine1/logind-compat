use crate::{Error, Result};
use dbus::{
    arg::{AppendAll, PropMap, ReadAll, Variant},
    blocking::{BlockingSender, Connection},
};
use login_facts::dbus_call;
use std::time::Duration;

pub const NAME: &str = "org.SGLogin.SeatPowerd";
pub const SYSTEM: &str = "org.SGLogin.SeatPowerd.System";
pub const OBSERVER: &str = "org.SGLogin.SeatPowerd.Observer";
pub const PATH: &str = "/org/SGLogin/SeatPowerd";
const SYSTEM_PATH: &str = "/org/SGLogin/SeatPowerd/System";
pub const PROPS: &str = "org.freedesktop.DBus.Properties";

pub fn owner(conn: &Connection, name: &str) -> Result<String> {
    let (owner,): (String,) = dbus_call(conn, "GetNameOwner", (name,)).map_err(|errno| {
        if errno == libc::EHOSTDOWN {
            Error::new("org.freedesktop.DBus.Error.NameHasNoOwner", name)
        } else {
            Error::facts(errno)
        }
    })?;
    let (uid,): (u32,) =
        dbus_call(conn, "GetConnectionUnixUser", (&owner,)).map_err(Error::facts)?;
    if uid != 0 {
        return Err(Error::denied("untrusted power provider"));
    }
    Ok(owner)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub sleep: bool,
    pub shutdown: bool,
    pub delay_max: u64,
    pub block: String,
    pub delay: String,
    pub lid: Option<bool>,
}
impl Snapshot {
    pub fn parse(props: PropMap) -> Result<Self> {
        let field = |name: &str| {
            props
                .get(name)
                .ok_or_else(|| Error::failed("incomplete native properties"))
        };
        let number = |name| {
            field(name)?
                .0
                .as_u64()
                .ok_or_else(|| Error::failed("invalid native property"))
        };
        let text = |name| {
            field(name)?
                .0
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::failed("invalid native string"))
        };
        let lid = match field("LidClosed")?.0.as_i64() {
            Some(-1) => None,
            Some(0) => Some(false),
            Some(1) => Some(true),
            _ => return Err(Error::failed("invalid native lid")),
        };
        Ok(Self {
            sleep: number("PreparingForSleep")? != 0,
            shutdown: number("PreparingForShutdown")? != 0,
            delay_max: number("InhibitDelayMaxUSec")?,
            block: text("BlockInhibited")?,
            delay: text("DelayInhibited")?,
            lid,
        })
    }
    pub fn props_with_local(&self, local: &str) -> PropMap {
        let mut props = PropMap::new();
        props.insert("PreparingForSleep".into(), Variant(Box::new(self.sleep)));
        props.insert(
            "PreparingForShutdown".into(),
            Variant(Box::new(self.shutdown)),
        );
        props.insert(
            "InhibitDelayMaxUSec".into(),
            Variant(Box::new(self.delay_max)),
        );
        props.insert(
            "BlockInhibited".into(),
            Variant(Box::new(crate::handle_inhibitors::merge([
                self.block.as_str(),
                local,
            ]))),
        );
        props.insert(
            "DelayInhibited".into(),
            Variant(Box::new(self.delay.clone())),
        );
        if let Some(lid) = self.lid {
            props.insert("LidClosed".into(), Variant(Box::new(lid)));
        }
        props
    }
}

pub struct Power<'a> {
    conn: &'a Connection,
    destination: String,
}
impl<'a> Power<'a> {
    pub fn open(conn: &'a Connection) -> Result<Self> {
        let destination = owner(conn, NAME)?;
        if owner(conn, SYSTEM)? != destination {
            return Err(Error::failed("native System and Observer owners differ"));
        }
        Ok(Self { conn, destination })
    }
    fn call<A: AppendAll, R: ReadAll>(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        args: A,
    ) -> Result<R> {
        let mut msg = dbus::Message::new_method_call(&self.destination, path, interface, method)
            .map_err(Error::failed)?;
        msg.set_auto_start(false);
        msg.append_all(args);
        let reply = self
            .conn
            .send_with_reply_and_block(msg, Duration::from_secs(2))
            .map_err(Error::native)?;
        R::read(&mut reply.iter_init()).map_err(Error::failed)
    }
    pub fn observers_snapshot(&self) -> Result<Snapshot> {
        let (props,): (PropMap,) = self.call(PATH, PROPS, "GetAll", (OBSERVER,))?;
        Snapshot::parse(props)
    }
    pub fn support(&self, suffix: &str) -> Result<bool> {
        let (support,): (String,) = self.call(PATH, OBSERVER, &format!("Can{suffix}"), ())?;
        match support.as_str() {
            "yes" => Ok(true),
            "na" => Ok(false),
            _ => Err(Error::failed("invalid native support")),
        }
    }
    pub fn effect<A: AppendAll, R: ReadAll>(&self, method: &str, args: A) -> Result<R> {
        if owner(self.conn, SYSTEM)? != self.destination {
            return Err(Error::failed("native power provider replaced"));
        }
        self.call(SYSTEM_PATH, SYSTEM, method, args)
    }
}

//! Authorization refers only to the original unique system-bus sender.
use crate::{Error, Result};
use dbus::{
    Message,
    arg::{PropMap, Variant},
    blocking::Connection,
};
use login_facts::{Facts, Process, dbus_call};
use std::{collections::HashMap, os::fd::AsRawFd, time::Duration};

pub struct Caller {
    sender: String,
    pub uid: u32,
    credentials: PropMap,
}
impl Caller {
    pub fn new(conn: &Connection, call: &Message) -> Result<Self> {
        let sender = call
            .sender()
            .filter(|s| s.starts_with(':'))
            .ok_or_else(|| Error::denied("missing unique sender"))?
            .to_string();
        let (credentials,): (PropMap,) =
            dbus_call(conn, "GetConnectionCredentials", (&sender,)).map_err(Error::facts)?;
        let uid = credentials
            .get("UnixUserID")
            .and_then(|v| v.0.as_u64())
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v != u32::MAX)
            .ok_or_else(|| Error::denied("missing sender UID"))?;
        Ok(Self {
            sender,
            uid,
            credentials,
        })
    }
    pub fn process(&self) -> Result<Process> {
        let file = self
            .credentials
            .get("ProcessFD")
            .and_then(|v| v.0.as_any().downcast_ref::<std::fs::File>())
            .ok_or_else(|| Error::denied("authenticated sender process FD unavailable"))?;
        Process::from_fd(file.as_raw_fd()).map_err(Error::facts)
    }
    pub fn check_live(&self, conn: &Connection) -> Result<()> {
        let (live,): (bool,) =
            dbus_call(conn, "NameHasOwner", (&self.sender,)).map_err(Error::facts)?;
        if live {
            Ok(())
        } else {
            Err(Error::denied("original caller left the bus"))
        }
    }
    pub fn other_user_sessions(&self, facts: &Facts) -> Result<bool> {
        for (sid, uid, _) in facts.sessions().map_err(Error::facts)? {
            if uid == self.uid {
                continue;
            }
            let attrs = facts.attrs(&sid).map_err(Error::facts)?;
            // With no explicit PAM class, ordinary login is the default. Greeters
            // and non-login classes don't count, as in the pinned elogind.
            if matches!(
                attrs.get("XDG_SESSION_CLASS").map(String::as_str),
                None | Some("user" | "user-early")
            ) {
                return Ok(true);
            }
        }
        Ok(false)
    }
    pub fn authorize(
        &self,
        conn: &Connection,
        action: &str,
        interactive: bool,
        always_query: bool,
    ) -> Result<Verdict> {
        // Elogind's normal privileged path; ignoring a blocker is an exception.
        if self.uid == 0 && !always_query {
            return Ok(Verdict::Yes);
        }
        let action = format!("org.freedesktop.login1.{action}");
        let mut attributes = PropMap::new();
        attributes.insert("name".into(), Variant(Box::new(self.sender.clone())));
        let subject = ("system-bus-name", attributes);
        let timeout = if interactive {
            Duration::from_secs(105)
        } else {
            Duration::from_secs(5)
        };
        let cancellation = format!(
            "sglogin-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let authority = conn.with_proxy(
            "org.freedesktop.PolicyKit1",
            "/org/freedesktop/PolicyKit1/Authority",
            timeout,
        );
        let result: std::result::Result<(Authorization,), dbus::Error> = authority.method_call(
            "org.freedesktop.PolicyKit1.Authority",
            "CheckAuthorization",
            (
                subject,
                action,
                HashMap::<String, String>::new(),
                u32::from(interactive),
                &cancellation,
            ),
        );
        let ((allowed, challenge, _),) = match result {
            Ok(result) => result,
            Err(error) => {
                // Cancel an ambiguous pending prompt; never retry an effect.
                let _: std::result::Result<(), _> = conn
                    .with_proxy(
                        "org.freedesktop.PolicyKit1",
                        "/org/freedesktop/PolicyKit1/Authority",
                        Duration::from_millis(300),
                    )
                    .method_call(
                        "org.freedesktop.PolicyKit1.Authority",
                        "CancelCheckAuthorization",
                        (&cancellation,),
                    );
                return Err(Error::failed(error));
            }
        };
        Ok(if allowed {
            Verdict::Yes
        } else if challenge {
            Verdict::Challenge
        } else {
            Verdict::No
        })
    }
}
static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
type Authorization = (bool, bool, HashMap<String, String>);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    No,
    Challenge,
    Yes,
}
impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::No => "no",
            Self::Challenge => "challenge",
            Self::Yes => "yes",
        }
    }
    pub fn require(self) -> Result<()> {
        match self {
            Self::Yes => Ok(()),
            Self::Challenge => Err(Error::new(
                "org.freedesktop.DBus.Error.InteractiveAuthorizationRequired",
                "interactive authorization is required",
            )),
            Self::No => Err(Error::denied("not authorized by polkit")),
        }
    }
}

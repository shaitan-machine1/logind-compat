use crate::{Error, Result};
use std::{
    collections::BTreeSet,
    fs::File,
    os::fd::{AsRawFd, OwnedFd},
    sync::Mutex,
};

pub type Row = (String, String, String, String, u32, u32);

#[derive(Default)]
pub struct Holds(Mutex<Vec<(Row, File)>>);

pub fn parse(what: &str, mode: &str) -> Result<(String, bool)> {
    if !matches!(mode, "block" | "delay") {
        return Err(Error::invalid("unsupported inhibitor mode"));
    }
    let mut native = false;
    let mut local = false;
    let mut parts = BTreeSet::new();
    for item in what.split(':') {
        match item {
            "sleep" | "shutdown" => native = true,
            "handle-lid-switch"
            | "handle-power-key"
            | "handle-suspend-key"
            | "handle-hibernate-key" => local = true,
            _ => return Err(Error::invalid("unsupported inhibitor category")),
        }
        if !parts.insert(item) {
            return Err(Error::invalid("duplicate inhibitor category"));
        }
    }
    if local && (native || mode != "block") {
        return Err(Error::invalid(
            "handle inhibitors must be separate block holds",
        ));
    }
    Ok((parts.into_iter().collect::<Vec<_>>().join(":"), local))
}

impl Holds {
    pub fn add(&self, row: Row) -> Result<OwnedFd> {
        let mut entries = self.0.lock().unwrap();
        Self::reap(&mut entries);
        if entries.len() >= 4096 {
            return Err(Error::busy("handle inhibitor limit"));
        }
        let (read, write) = std::io::pipe().map_err(Error::failed)?;
        entries.push((row, File::from(OwnedFd::from(read))));
        Ok(write.into())
    }

    fn reap(entries: &mut Vec<(Row, File)>) {
        entries.retain(|(_, end)| {
            // POLLHUP is independent of any data written to the pipe. The
            // hold lives until the last duplicate of the write end closes.
            let mut poll = libc::pollfd {
                fd: end.as_raw_fd(),
                events: 0,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut poll, 1, 0) };
            ready <= 0 || poll.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) == 0
        });
    }

    pub fn rows(&self) -> Vec<Row> {
        let mut entries = self.0.lock().unwrap();
        Self::reap(&mut entries);
        entries.iter().map(|(row, _)| row.clone()).collect()
    }

    pub fn blocked(&self) -> String {
        let entries = self.rows();
        merge(entries.iter().map(|row| row.0.as_str()))
    }
}

pub fn merge<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    names
        .into_iter()
        .flat_map(|name| name.split(':'))
        .filter(|part| !part.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_hold_lasts_until_last_duplicate_closes() {
        let (what, local) = parse(
            "handle-suspend-key:handle-lid-switch:handle-power-key:handle-hibernate-key",
            "block",
        )
        .unwrap();
        assert!(local);
        assert!(parse("handle-lid-switch", "delay").is_err());
        assert!(parse("sleep:handle-lid-switch", "block").is_err());
        let holds = Holds::default();
        let fd = holds
            .add((
                what.clone(),
                "fixture".into(),
                "test".into(),
                "block".into(),
                5,
                6,
            ))
            .unwrap();
        let copy = fd.try_clone().unwrap();
        drop(fd);
        assert_eq!(holds.blocked(), what);
        drop(copy);
        assert!(holds.blocked().is_empty());
    }
}

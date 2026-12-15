use dbus::{
    Message,
    blocking::{BlockingSender, Connection},
};
use std::{process::ExitCode, time::Duration};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == "reconcile-neosession") {
        args.next();
        let (Some(uid), Some(sid), None) = (args.next(), args.next(), args.next()) else {
            return Err("expected reconcile-neosession UID SESSION".into());
        };
        let uid: u32 = uid.parse()?;
        if uid == u32::MAX {
            return Err("invalid UID".into());
        }
        neosession::reconcile(uid, &sid, &neosession::Options::default())?;
        return Ok(());
    }
    let mut action = None;
    let mut interactive = true;
    let mut session = None;
    for arg in args {
        match arg.as_str() {
            "--no-ask-password" if interactive => interactive = false,
            "--help" | "-h" => {
                println!(
                    "Usage: loginctl [--no-ask-password] poweroff|reboot|suspend|lock-session [SESSION]\n       loginctl reconcile-neosession UID SESSION"
                );
                return Ok(());
            }
            "poweroff" | "reboot" | "suspend" | "lock-session" if action.is_none() => {
                action = Some(arg)
            }
            _ if action.as_deref() == Some("lock-session")
                && session.is_none()
                && !arg.starts_with('-') =>
            {
                session = Some(arg)
            }
            _ => return Err(format!("unexpected argument: {arg}").into()),
        }
    }
    if action.as_deref() == Some("lock-session") {
        let call = Message::new_method_call(
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "LockSession",
        )?
        .append1(session.unwrap_or_default());
        // Session locking is non-interactive in this CLI. Cross-session
        // requests still require authorization on the daemon side.
        Connection::new_system()?.send_with_reply_and_block(call, Duration::from_secs(125))?;
        return Ok(());
    }
    let method = match action.as_deref() {
        Some("poweroff") => "PowerOff",
        Some("reboot") => "Reboot",
        Some("suspend") => "Suspend",
        _ => {
            return Err(
                "expected poweroff, reboot, suspend, lock-session, or reconcile-neosession".into(),
            );
        }
    };
    Connection::new_system()?
        .with_proxy(
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            Duration::from_secs(125),
        )
        .method_call::<(), _, _, _>("org.freedesktop.login1.Manager", method, (interactive,))?;
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("loginctl: {error}");
            ExitCode::FAILURE
        }
    }
}

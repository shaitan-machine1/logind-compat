use dbus::{
    Message,
    blocking::{BlockingSender, Connection},
};
use std::{process::ExitCode, time::Duration};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().skip(1);
    let mut action = None;
    let mut interactive = true;
    let mut session = None;
    for arg in args {
        match arg.as_str() {
            "--no-ask-password" if interactive => interactive = false,
            "--help" | "-h" => {
                println!(
                    "Usage: loginctl [--no-ask-password] poweroff|reboot|suspend|lock-session [SESSION]"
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
        _ => return Err("expected poweroff, reboot, suspend, or lock-session".into()),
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

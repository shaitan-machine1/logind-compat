use dbus::blocking::Connection;
use std::{process::ExitCode, time::Duration};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut action = None;
    let mut interactive = true;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--no-ask-password" if interactive => interactive = false,
            "--help" | "-h" => {
                println!("Usage: loginctl [--no-ask-password] poweroff|reboot|suspend");
                return Ok(());
            }
            "poweroff" | "reboot" | "suspend" if action.is_none() => action = Some(arg),
            _ => return Err(format!("unexpected argument: {arg}").into()),
        }
    }
    let method = match action.as_deref() {
        Some("poweroff") => "PowerOff",
        Some("reboot") => "Reboot",
        Some("suspend") => "Suspend",
        _ => return Err("expected poweroff, reboot, or suspend".into()),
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

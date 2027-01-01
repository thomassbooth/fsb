//! The part of fsb that is inside the sandbox: it makes ready what cannot be made from
//! outside, and becomes the command.
use std::convert::Infallible;
use std::env;
use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::Command;

use super::link;
use crate::core::Result;
use crate::foreground;

/// How the command gets the terminal: in a session of its own, or in that of fsb outside.
pub const ALONE: &str = "alone";
pub const SHARED: &str = "shared";

/// Takes `FOLDER ALONE|SHARED PORT... -- COMMAND [ARGS...]`, with the folder that `link` made.
pub fn inside() -> Result<Infallible> {
    let mut args = env::args_os().skip(1);
    let folder = PathBuf::from(args.next().ok_or("no folder")?);
    let shared = args.next().ok_or("no terminal")? == SHARED;
    let ports: Option<Vec<u16>> = args
        .by_ref()
        .take_while(|arg| arg != "--")
        .map(|port| port.to_str()?.parse().ok())
        .collect();
    link::listen(&folder, &ports.ok_or("no port")?)?;
    let mut command = Command::new(args.next().ok_or("no command")?);
    command.args(args);
    // SAFETY: isatty takes a plain value.
    if let Some(terminal) = (0..3).find(|fd| unsafe { libc::isatty(*fd) } == 1) {
        if shared {
            return stay(command, terminal);
        }
        take_terminal(terminal)?;
    }
    Err(command.exec().into())
}

/// Starts the command in front of the terminal and waits for it. It cannot become the
/// command: bubblewrap would then be what has to wake that after Ctrl-Z, and it does not.
fn stay(mut command: Command, terminal: i32) -> Result<Infallible> {
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe { command.pre_exec(move || foreground::take(terminal)) };
    let status = foreground::wait(&command.spawn()?, terminal)?;
    std::process::exit(status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
}

/// Makes the command the first of its terminal, as a terminal app does. If bubblewrap had
/// the terminal with it, Ctrl-C would end the sandbox, whatever the command makes of it.
fn take_terminal(terminal: i32) -> io::Result<()> {
    // SAFETY: these calls take plain values.
    unsafe {
        if libc::setsid() < 0 || libc::ioctl(terminal, libc::TIOCSCTTY as _, 0) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

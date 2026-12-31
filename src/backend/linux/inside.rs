//! The part of fsb that is inside the sandbox: it makes ready what cannot be made from
//! outside, and becomes the command.
use std::convert::Infallible;
use std::env;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use super::link;
use crate::core::Result;

/// Takes `FOLDER PORT... -- COMMAND [ARGS...]`, with the folder that `link` made.
pub fn inside() -> Result<Infallible> {
    let mut args = env::args_os().skip(1);
    let folder = PathBuf::from(args.next().ok_or("no folder")?);
    let ports: Option<Vec<u16>> = args
        .by_ref()
        .take_while(|arg| arg != "--")
        .map(|port| port.to_str()?.parse().ok())
        .collect();
    link::listen(&folder, &ports.ok_or("no port")?)?;
    take_terminal()?;
    Err(Command::new(args.next().ok_or("no command")?).args(args).exec().into())
}

/// Makes the command the first of its terminal, as a terminal app does. If bubblewrap had
/// the terminal with it, Ctrl-C would end the sandbox, whatever the command makes of it.
fn take_terminal() -> io::Result<()> {
    // SAFETY: these calls take plain values, and the descriptors are the standard streams.
    unsafe {
        let Some(terminal) = (0..3).find(|fd| libc::isatty(*fd) == 1) else {
            return Ok(());
        };
        if libc::setsid() < 0 || libc::ioctl(terminal, libc::TIOCSCTTY as _, 0) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

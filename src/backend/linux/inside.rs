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

/// Takes `[PORT SOCKET] -- COMMAND [ARGS...]`, with the first two if there is a proxy.
pub fn inside() -> Result<Infallible> {
    let mut args = env::args_os().skip(1);
    let first = args.next().ok_or("no command")?;
    if first != "--" {
        let port = first.to_str().and_then(|port| port.parse().ok()).ok_or("no port")?;
        link::listen(port, PathBuf::from(args.next().ok_or("no socket")?))?;
        args.next(); // the --
    }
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

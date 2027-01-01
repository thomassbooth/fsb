//! Puts a command in front of a terminal that it shares a session with, as a shell does for
//! each of its own.
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, ExitStatus};

/// Gives this process a group of its own, in front of `terminal`: what is typed and Ctrl-C
/// go to that. Only async-signal-safe calls.
pub fn take(terminal: i32) -> io::Result<()> {
    // SAFETY: these calls take plain values.
    unsafe {
        if libc::setpgid(0, 0) < 0 {
            return Err(io::Error::last_os_error());
        }
        give(terminal, libc::getpid())
    }
}

/// Puts a group of this session in front of `terminal`. Only async-signal-safe calls.
pub fn give(terminal: i32, group: i32) -> io::Result<()> {
    // SAFETY: these calls take plain values.
    unsafe {
        // Who is not in front itself would be stopped for this.
        let usual = libc::signal(libc::SIGTTOU, libc::SIG_IGN);
        let result = match libc::tcsetpgrp(terminal, group) {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        };
        libc::signal(libc::SIGTTOU, usual);
        result
    }
}

/// Waits for a command that called `take`. If it stops, as for Ctrl-Z, it is woken again:
/// there is no shell in this terminal to do that.
pub fn wait(child: &Child, terminal: i32) -> io::Result<ExitStatus> {
    let pid = child.id() as i32;
    loop {
        let mut status = 0;
        // SAFETY: the status is valid to write to, and the child was not waited for yet.
        if unsafe { libc::waitpid(pid, &mut status, libc::WUNTRACED) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if !libc::WIFSTOPPED(status) {
            return Ok(ExitStatus::from_raw(status));
        }
        // In front first, or one that stopped as it was not would stop again at once.
        let _ = give(terminal, pid);
        // SAFETY: this call takes plain values.
        unsafe { libc::kill(-pid, libc::SIGCONT) };
    }
}

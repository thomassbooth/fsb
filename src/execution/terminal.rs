//! Gives the sandbox a terminal of its own. Sharing the real one would let a
//! sandboxed process type into it (TIOCSTI) and run commands in your shell. So that is only
//! for a terminal which nothing but fsb uses: see `OwnTerminal`.
use std::ffi::{CStr, OsStr};
use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use super::foreground;
use crate::core::Result;
use crate::processes;

static MASTER: AtomicI32 = AtomicI32::new(-1);

pub struct Terminal {
    master: File,
    slave: File,
    pub path: PathBuf,
}

pub struct Relay {
    saved: Option<libc::termios>,
    done: Receiver<()>,
}

impl Terminal {
    /// None when no standard stream is a terminal.
    pub fn open() -> io::Result<Option<Self>> {
        if !(io::stdin().is_terminal() || io::stdout().is_terminal() || io::stderr().is_terminal())
        {
            return Ok(None);
        }
        let (mut master, mut slave) = (-1, -1);
        let mut name = [0 as libc::c_char; 128];
        // SAFETY: the out pointers are valid and macOS tty names fit in 128 bytes.
        let (master, slave) = unsafe {
            if libc::openpty(&mut master, &mut slave, name.as_mut_ptr(), null_mut(), null_mut())
                != 0
            {
                return Err(io::Error::last_os_error());
            }
            for fd in [master, slave] {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            (File::from_raw_fd(master), File::from_raw_fd(slave))
        };
        // SAFETY: openpty wrote a terminated string.
        let name = unsafe { CStr::from_ptr(name.as_ptr()) };
        let path = PathBuf::from(OsStr::from_bytes(name.to_bytes()));
        Ok(Some(Self { master, slave, path }))
    }

    pub fn attach(&self, command: &mut Command) -> io::Result<()> {
        if io::stdin().is_terminal() {
            command.stdin(Stdio::from(self.slave.try_clone()?));
        }
        if io::stdout().is_terminal() {
            command.stdout(Stdio::from(self.slave.try_clone()?));
        }
        if io::stderr().is_terminal() {
            command.stderr(Stdio::from(self.slave.try_clone()?));
        }
        Ok(())
    }

    pub fn slave_fd(&self) -> i32 {
        self.slave.as_raw_fd()
    }

    /// Copies input and output until the sandbox closes its side.
    pub fn relay(self) -> io::Result<Relay> {
        MASTER.store(self.master.as_raw_fd(), Ordering::SeqCst);
        // SAFETY: copy_size only calls ioctl.
        unsafe { libc::signal(libc::SIGWINCH, copy_size as *const () as libc::sighandler_t) };
        // Only now, or a change in between would be missed.
        copy_size(libc::SIGWINCH);

        let mut saved = None;
        if io::stdin().is_terminal() {
            let mut mode = MaybeUninit::<libc::termios>::uninit();
            // SAFETY: tcgetattr fills mode when it returns 0.
            unsafe {
                if libc::tcgetattr(0, mode.as_mut_ptr()) == 0 {
                    let original = mode.assume_init();
                    let mut raw = original;
                    libc::cfmakeraw(&mut raw);
                    libc::tcsetattr(0, libc::TCSANOW, &raw);
                    saved = Some(original);
                }
            }
            let mut input = self.master.try_clone()?;
            thread::spawn(move || io::copy(&mut io::stdin().lock(), &mut input));
        }
        let to_stdout = io::stdout().is_terminal();
        let mut master = self.master;
        let (finished, done) = channel();
        thread::spawn(move || {
            let mut buffer = [0; 16 * 1024];
            while let Ok(count @ 1..) = master.read(&mut buffer) {
                // Goes on if the window was closed: on macOS a process cannot end before what
                // it wrote to its terminal is read.
                let _ = if to_stdout {
                    let mut out = io::stdout().lock();
                    out.write_all(&buffer[..count]).and_then(|()| out.flush())
                } else {
                    io::stderr().write_all(&buffer[..count])
                };
            }
            let _ = finished.send(());
            // Keep the descriptor open: the resize handler still refers to it.
            std::mem::forget(master);
        });
        Ok(Relay { saved, done })
    }
}

/// The terminal that fsb is in, for a command to have as it is.
pub struct OwnTerminal {
    /// One of the standard streams.
    pub fd: i32,
    pub path: PathBuf,
    saved: libc::termios,
    /// It is no longer the terminal of fsb's session.
    is_gone: bool,
}

impl OwnTerminal {
    /// Refuses a terminal that any other program uses: the command could type into that
    /// program, or put it in front. To be called before fsb starts anything.
    pub fn claim() -> Result<Self> {
        let own = std::process::id() as i32;
        // SAFETY: isatty takes a plain value.
        let mut terminals = (0..3).filter(|fd| unsafe { libc::isatty(*fd) } == 1);
        let fd = terminals
            .clone()
            .next()
            .ok_or("--own-terminal needs a terminal, and fsb is in none. Leave that option out")?;
        // SAFETY: tcgetsid takes a plain value.
        if terminals.any(|fd| unsafe { libc::tcgetsid(fd) } != own) {
            return Err("--own-terminal is refused: fsb does not lead the session of its \
                 terminal, so that is for another program too, such as the shell it was typed \
                 in. The command could type into that, and so get out of the sandbox. Leave \
                 the option out, or start fsb as the first program of a new terminal"
                .into());
        }
        if !processes::is_alone() {
            return Err("--own-terminal is refused: another program runs in this terminal, \
                 which the command could type into, and so get out of the sandbox. Leave the \
                 option out, or start nothing else there before fsb"
                .into());
        }
        let mut name = [0 as libc::c_char; 128];
        let mut mode = MaybeUninit::<libc::termios>::uninit();
        // SAFETY: both are valid to write to, and read only once they are filled. macOS tty
        // names fit in 128 bytes.
        let (name, saved) = unsafe {
            if libc::ttyname_r(fd, name.as_mut_ptr(), name.len()) != 0
                || libc::tcgetattr(fd, mode.as_mut_ptr()) != 0
            {
                return Err("--own-terminal cannot find out about the terminal".into());
            }
            (CStr::from_ptr(name.as_ptr()), mode.assume_init())
        };
        Ok(Self {
            fd,
            path: PathBuf::from(OsStr::from_bytes(name.to_bytes())),
            saved,
            is_gone: false,
        })
    }
}

impl OwnTerminal {
    /// Lets another session have it, as it can be that of one only. What is typed and Ctrl-C
    /// then go to that one.
    pub fn let_go(&mut self) -> io::Result<()> {
        // SAFETY: these calls take plain values.
        unsafe {
            // Who leads the session is told that the terminal has gone.
            let usual = libc::signal(libc::SIGHUP, libc::SIG_IGN);
            let result = match libc::ioctl(self.fd, libc::TIOCNOTTY as _) {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            };
            libc::signal(libc::SIGHUP, usual);
            result?;
        }
        self.is_gone = true;
        Ok(())
    }
}

impl Drop for OwnTerminal {
    /// Puts fsb in front again, for what it has to say at the end. Nothing is left to do
    /// where that fails: the terminal was closed.
    fn drop(&mut self) {
        if self.is_gone {
            // SAFETY: takes plain values. It can be had again once the command has ended.
            unsafe { libc::ioctl(self.fd, libc::TIOCSCTTY as _, 0) };
        }
        let _ = foreground::give(self.fd, std::process::id() as i32);
        // SAFETY: saved came from tcgetattr.
        unsafe { libc::tcsetattr(self.fd, libc::TCSANOW, &self.saved) };
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.done.recv_timeout(Duration::from_millis(500));
        if let Some(mode) = &self.saved {
            // SAFETY: mode came from tcgetattr.
            unsafe { libc::tcsetattr(0, libc::TCSANOW, mode) };
        }
    }
}

extern "C" fn copy_size(_: libc::c_int) {
    let mut size = MaybeUninit::<libc::winsize>::uninit();
    // SAFETY: size is only read once the first ioctl has filled it.
    unsafe {
        if (0..3).any(|fd| libc::ioctl(fd, libc::TIOCGWINSZ, size.as_mut_ptr()) == 0) {
            libc::ioctl(MASTER.load(Ordering::SeqCst), libc::TIOCSWINSZ, size.as_ptr());
        }
    }
}

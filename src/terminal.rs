//! Gives the sandbox a terminal of its own. Sharing the real one would let a
//! sandboxed process type into it (TIOCSTI) and run commands in your shell.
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

static MASTER: AtomicI32 = AtomicI32::new(-1);

#[cfg(target_os = "linux")]
pub fn redirected() -> Vec<PathBuf> {
    Vec::new() // open files can be looked at whatever their path
}

/// The files that standard streams go to. Some programs stop if they may not look at them.
#[cfg(target_os = "macos")]
pub fn redirected() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for fd in 0..3 {
        let mut path = [0 as libc::c_char; libc::PATH_MAX as usize];
        // SAFETY: F_GETPATH writes a terminated string of at most PATH_MAX bytes.
        let path = unsafe {
            if libc::isatty(fd) == 1 || libc::fcntl(fd, libc::F_GETPATH, path.as_mut_ptr()) != 0 {
                continue;
            }
            CStr::from_ptr(path.as_ptr())
        };
        let path = PathBuf::from(OsStr::from_bytes(path.to_bytes()));
        if path.is_absolute() && path.to_str().is_some() {
            paths.push(path);
        }
    }
    paths
}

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
        copy_size(libc::SIGWINCH);
        // SAFETY: copy_size only calls ioctl.
        unsafe { libc::signal(libc::SIGWINCH, copy_size as *const () as libc::sighandler_t) };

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
                let written = if to_stdout {
                    let mut out = io::stdout().lock();
                    out.write_all(&buffer[..count]).and_then(|()| out.flush())
                } else {
                    io::stderr().write_all(&buffer[..count])
                };
                if written.is_err() {
                    break;
                }
            }
            let _ = finished.send(());
            // Keep the descriptor open: the resize handler still refers to it.
            std::mem::forget(master);
        });
        Ok(Relay { saved, done })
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

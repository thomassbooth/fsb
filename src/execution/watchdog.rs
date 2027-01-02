//! Ends everything the sandbox started, even if the keeper itself is killed.
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::FromRawFd;

use crate::processes::{self, Session};

/// Tells a small helper process which sessions are running. When the keeper dies, the
/// pipe closes and the helper ends those, and what has left them to go on in the background:
/// that still has the marker.
pub struct Watchdog {
    pipe: File,
    marker: String,
    sessions: Vec<Session>,
}

/// In the environment of all that runs in a sandbox, with the sandbox's id.
pub const MARKER: &str = "FSB";

/// What the helper is told of a session.
const ENDED: i32 = 0;
const BEGAN: i32 = 1;
const BEGAN_IN_OURS: i32 = 2;
/// All is over, and nothing is left to end.
const DONE: i32 = 3;

impl Watchdog {
    /// Forks, so it must run before any thread starts. The helper closes all that is open.
    pub fn start(id: &str) -> io::Result<Self> {
        let marker = format!("{MARKER}={id}");
        let mut ends = [0; 2];
        // SAFETY: the process has one thread, so the child may run ordinary code.
        unsafe {
            if libc::pipe(ends.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            let [read, write] = ends;
            match libc::fork() {
                -1 => Err(io::Error::last_os_error()),
                0 => {
                    libc::setsid();
                    // Holding these open would keep our caller's pipes from ending.
                    close_all_but(&[read]);
                    watch(File::from_raw_fd(read), &marker);
                    libc::_exit(0)
                }
                _ => {
                    libc::close(read);
                    libc::fcntl(write, libc::F_SETFD, libc::FD_CLOEXEC);
                    Ok(Self { pipe: File::from_raw_fd(write), marker, sessions: Vec::new() })
                }
            }
        }
    }

    /// To be called before the command in the session goes on: see specs/Keeper.md.
    pub fn begin(&mut self, session: Session) -> io::Result<()> {
        self.tell(session.id, if session.is_ours { BEGAN_IN_OURS } else { BEGAN })?;
        self.sessions.push(session);
        Ok(())
    }

    /// Ends what is left of a session.
    pub fn end(&mut self, id: i32) -> io::Result<()> {
        let (ends, stays) = self.sessions.iter().partition(|session| session.id == id);
        self.sessions = stays;
        processes::end(&ends, None);
        self.tell(id, ENDED)
    }

    /// Ends all sessions, and what has left them.
    pub fn end_all(&mut self) -> io::Result<()> {
        processes::end(&self.sessions, Some(&self.marker));
        for session in std::mem::take(&mut self.sessions) {
            self.tell(session.id, ENDED)?;
        }
        Ok(())
    }

    /// For when all has ended and no more will begin.
    pub fn dismiss(&mut self) {
        let _ = self.tell(0, DONE);
    }

    fn tell(&mut self, id: i32, what: i32) -> io::Result<()> {
        let [id, what] = [id, what].map(i32::to_ne_bytes);
        self.pipe.write_all(&[id, what].concat())
    }
}

fn watch(mut pipe: File, marker: &str) {
    let mut sessions: Vec<Session> = Vec::new();
    let mut word = [0; 8];
    while pipe.read_exact(&mut word).is_ok() {
        let [id, what] = [0, 4]
            .map(|at| i32::from_ne_bytes([word[at], word[at + 1], word[at + 2], word[at + 3]]));
        match what {
            ENDED => sessions.retain(|session| session.id != id),
            DONE => return,
            _ => sessions.push(Session { id, is_ours: what == BEGAN_IN_OURS }),
        }
    }
    processes::end(&sessions, Some(marker));
}

/// Closes what this process got from the one that it was forked from. Only for before it has
/// opened anything itself.
pub fn close_all_but(kept: &[i32]) {
    for fd in (0..1024).filter(|fd| !kept.contains(fd)) {
        // SAFETY: a plain descriptor call. Nothing in this process uses the others.
        unsafe { libc::close(fd) };
    }
}

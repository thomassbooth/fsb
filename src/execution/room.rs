//! Where a part of fsb inside the sandbox starts the commands, on Linux: this is the end
//! outside. What comes back from inside is hostile, so a wrong word or a closed connection is
//! only ever a reason to end the run.
use std::ffi::OsString;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use crate::core::Result;
use crate::wire::{self, Kind, News, Newsreader, Wire, pack};

/// How much is shown of what went wrong at the start.
const MAX_ERROR: u64 = 16 * 1024;

pub struct Room {
    /// What the sandbox ends with.
    first: Child,
    wire: Wire,
    reader: Newsreader,
}

/// A command to be started inside.
pub struct Order<'a> {
    pub command: &'a [OsString],
    pub env: &'a [(OsString, OsString)],
    pub start: &'a Path,
}

impl Room {
    /// Starts the sandbox and waits until it can start commands. `make` is given the
    /// descriptor that the part inside finds its orders at.
    pub fn open(make: impl FnOnce(RawFd) -> Result<Command>) -> Result<Self> {
        let (ours, theirs) = UnixStream::pair()?;
        let orders = theirs.as_raw_fd();
        let mut command = make(orders)?;
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() < 0 || libc::fcntl(orders, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let first = command.spawn()?;
        drop(theirs);
        let mut room = Self { first, wire: Wire::impatient(ours)?, reader: Newsreader::default() };
        let errors = room.first.stderr.take();
        loop {
            wire::wait(&mut [wire::poll_for(room.fd(), libc::POLLIN)], None)?;
            match room.news() {
                Ok(None) => {}
                Ok(Some(News::Ready)) => return Ok(room),
                _ => break,
            }
        }
        // Nothing hostile has run yet.
        let mut why = Vec::new();
        room.close();
        errors.map(|errors| errors.take(MAX_ERROR).read_to_end(&mut why)).transpose()?;
        Err(format!("the sandbox did not start: {}", String::from_utf8_lossy(&why).trim()).into())
    }

    pub fn session(&self) -> i32 {
        self.first.id() as i32
    }

    pub fn fd(&self) -> RawFd {
        self.wire.fd()
    }

    /// Never waits. Fails if nothing more can come.
    pub fn news(&mut self) -> io::Result<Option<News>> {
        self.reader.read(&self.wire)
    }

    /// The command gets the three files as its standard streams. If one is a terminal, that is
    /// the command's own from then on.
    pub fn start(&mut self, number: u32, order: &Order, files: [RawFd; 3]) -> io::Result<()> {
        let fields = [
            &number.to_le_bytes()[..],
            order.start.as_os_str().as_bytes(),
            &pack(order.command.iter().map(|word| word.as_bytes())),
            &pack(order.env.iter().flat_map(|(name, value)| [name.as_bytes(), value.as_bytes()])),
        ];
        let sent = self.wire.send(Kind::Order, &fields, &files);
        // After half an order no other can be understood, so this is the end of the run.
        if sent.as_ref().is_err_and(|error| error.kind() != io::ErrorKind::InvalidInput) {
            self.close();
        }
        sent
    }

    pub fn signal(&self, number: u32, signal: i32) -> io::Result<()> {
        self.wire.send(Kind::Signal, &[&number.to_le_bytes(), &signal.to_le_bytes()], &[])
    }

    /// Ends one command. That is only asked of the part inside: what hides from it goes on
    /// until the run ends.
    pub fn end(&self, number: u32) -> io::Result<()> {
        self.wire.send(Kind::End, &[&number.to_le_bytes()], &[])
    }

    /// Ends the sandbox with all that is in it, whatever the part inside makes of that.
    pub fn close(&mut self) {
        let _ = self.first.kill();
        let _ = self.first.wait();
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        self.close();
    }
}

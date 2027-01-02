//! Lets git work at the end of a run only for as long as someone waits for it. In a clone it
//! obeys the config that the sandbox left there, so it may never end by itself.
use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::process::{Child, ExitStatus};
use std::time::{Duration, Instant};

use crate::core::Result;
use crate::wire::{self, Kind, Wire};

/// How much is kept of what git says.
const MAX_OUTPUT: usize = 1024 * 1024;

/// Each fsb that is told when the run is cleaned up, and the time by which that has to be.
pub struct Waiting {
    wires: Vec<Wire>,
    limit: Duration,
    until: Instant,
}

impl Waiting {
    pub fn new(wires: Vec<Wire>, limit: Duration) -> Self {
        Self { wires, limit, until: Instant::now() + limit }
    }

    /// Waits until there is something to read, and says where. Fails once there is no reason
    /// to go on: nobody waits any more, or who does has passed on a signal, or time is up.
    pub fn wait(&mut self, fds: &[RawFd], most: Option<Duration>) -> Result<Vec<bool>> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(format!("it took more than {} seconds", self.limit.as_secs()).into());
        }
        if self.wires.is_empty() {
            return Err("the fsb that waited for it is gone".into());
        }
        let all = fds.iter().copied().chain(self.wires.iter().map(Wire::fd));
        let mut polled: Vec<_> = all.map(|fd| wire::poll_for(fd, libc::POLLIN)).collect();
        wire::wait(&mut polled, Some(most.map_or(left, |most| most.min(left))))?;
        let mut ready: Vec<_> = polled.iter().map(|at| at.revents != 0).collect();
        for at in (0..self.wires.len()).rev().filter(|at| ready[fds.len() + at]) {
            match self.wires[at].receive() {
                Ok(Some(frame)) if frame.kind == Kind::Signal => return Err("interrupted".into()),
                Ok(Some(_)) => {}
                _ => drop(self.wires.remove(at)),
            }
        }
        ready.truncate(fds.len());
        Ok(ready)
    }

    /// Reads both to their end, and keeps the beginning of each.
    pub fn read(&mut self, streams: [OwnedFd; 2]) -> Result<[Vec<u8>; 2]> {
        let mut files = streams.map(|stream| Some(File::from(stream)));
        let mut kept = [Vec::new(), Vec::new()];
        let mut buffer = [0; 16 * 1024];
        while files.iter().any(Option::is_some) {
            let open: Vec<_> = (0..2).filter(|at| files[*at].is_some()).collect();
            let fds: Vec<_> = files.iter().flatten().map(|file| file.as_raw_fd()).collect();
            let ready = self.wait(&fds, None)?;
            for at in open.into_iter().zip(ready).filter_map(|(at, ready)| ready.then_some(at)) {
                match files[at].as_mut().map_or(Ok(0), |file| file.read(&mut buffer)) {
                    Ok(0) => files[at] = None,
                    Ok(count) => {
                        let room = MAX_OUTPUT - kept[at].len();
                        kept[at].extend(&buffer[..count.min(room)]);
                    }
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(kept)
    }

    /// Waits for a child, of which both outputs are piped.
    pub fn output(&mut self, child: &mut Child) -> Result<(ExitStatus, [Vec<u8>; 2])> {
        let streams = child.stdout.take().zip(child.stderr.take()).ok_or("git has no output")?;
        let output = self.read([streams.0.into(), streams.1.into()])?;
        // It can close those and go on.
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok((status, output));
            }
            self.wait(&[], Some(Duration::from_millis(2)))?;
        }
    }

    /// Says to all that are left that everything is done.
    pub fn tell(&self, notes: &[u8]) {
        for wire in &self.wires {
            let _ = wire.send(Kind::Done, &[notes], &[]);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::process::{Command, Stdio};

    use super::*;

    const LONG: Duration = Duration::from_secs(60);

    fn sh(script: &str) -> Child {
        let mut sh = Command::new("sh");
        // Another test moves all of this process to a folder that it then removes.
        sh.current_dir("/")
            .args(["-c", script])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn waiting(limit: Duration) -> (Wire, Waiting) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        (Wire::new(ours), Waiting::new(vec![Wire::impatient(theirs).unwrap()], limit))
    }

    /// Each reason to stop, for a child that is quiet, one that writes without end, and one
    /// that has closed its output.
    #[test]
    fn a_child_is_waited_for_only_while_there_is_a_reason_to() {
        for script in ["exec sleep 30", "exec yes", "exec sleep 30 >&- 2>&-"] {
            for (reason, why) in
                [("time", "more than"), ("gone", "is gone"), ("signal", "interrupted")]
            {
                let short = Duration::from_millis(50);
                let (ours, mut waiting) = waiting(if reason == "time" { short } else { LONG });
                match reason {
                    "gone" => drop(ours),
                    "signal" => ours.send(Kind::Signal, &[&2i32.to_le_bytes()], &[]).unwrap(),
                    _ => std::mem::forget(ours),
                }
                let (mut child, start) = (sh(script), Instant::now());
                let error = waiting.output(&mut child).unwrap_err().to_string();
                child.kill().unwrap();
                child.wait().unwrap();
                assert!(error.contains(why), "{script} {reason}: {error}");
                assert!(start.elapsed() < LONG / 4, "{script} {reason}");
            }
        }
    }

    #[test]
    fn what_a_child_says_is_read_to_its_end_and_its_beginning_kept() {
        let (_ours, mut waiting) = waiting(LONG);
        let mut child = sh("echo out; echo err >&2; yes | head -c 3000000; exit 3");
        let (status, [out, err]) = waiting.output(&mut child).unwrap();
        assert_eq!((status.code(), out.len(), &err[..]), (Some(3), MAX_OUTPUT, &b"err\n"[..]));
        assert!(out.starts_with(b"out\ny\n"));
    }
}

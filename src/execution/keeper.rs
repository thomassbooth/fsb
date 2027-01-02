//! Keeps a run: a process of its own, outside the sandbox, that has the proxy, the guard and
//! the watchdog, and lasts as long as the commands in it. Each fsb that the user runs asks it
//! for one command. It does one thing at a time, so a join comes either before the run ends or
//! after, and never in between. specs/Keeper.md has the orders that were tried.
use std::fs::OpenOptions;
use std::io;
use std::os::fd::{AsRawFd, IntoRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::time::Duration;

use super::lifecycle::Sandbox;
use super::request::Request;
use super::room::{Order, Room};
use super::runs::Name;
use super::waiting::Waiting;
use super::watchdog::{Watchdog, close_all_but};
use super::workspace::RunDir;
use crate::backend::SandboxBackend;
use crate::core::{self, Policy, Result};
use crate::processes::Session;
use crate::say::say;
use crate::wire::{self, Frame, Kind, News, Wire, pack};

/// All that a run is made from.
pub struct Plan {
    pub id: String,
    pub dir: RunDir,
    pub policy: Policy,
    /// What `core::asked` said of it.
    pub asked: Vec<String>,
    /// For others to join it by.
    pub name: Option<String>,
    /// Where the names of runs are.
    pub runs: PathBuf,
}

/// Goes on as the keeper in a process of its own, and returns what it is asked through. It
/// forks, so this has to be before anything that starts a thread.
pub fn start<B: SandboxBackend>(plan: Plan) -> io::Result<UnixStream> {
    let (ours, keepers) = UnixStream::pair()?;
    // SAFETY: the process has one thread, so the child may run ordinary code.
    match unsafe { libc::fork() } {
        -1 => Err(io::Error::last_os_error()),
        0 => {
            // SAFETY: takes nothing. So no terminal's signals reach it.
            unsafe { libc::setsid() };
            // What the caller still has is for the other process to drop, so this one never
            // returns to it, whatever happens. If it fails, the watchdog ends the commands.
            let kept = AssertUnwindSafe(|| keep::<B>(plan, keepers, ours));
            std::process::exit(i32::from(std::panic::catch_unwind(kept).is_err()))
        }
        _ => {
            plan.dir.leave();
            Ok(ours)
        }
    }
}

fn keep<B: SandboxBackend>(plan: Plan, first: UnixStream, other_end: UnixStream) {
    drop(other_end);
    // Files that were open when fsb started would be held for as long as the run is up.
    close_all_but(&[0, 1, 2, first.as_raw_fd()]);
    let first = match Wire::impatient(first) {
        Ok(first) => first,
        Err(error) => return say(error),
    };
    match Keeper::<B>::prepare(plan) {
        Ok((keeper, listener)) => {
            // Until here its errors were for whoever ran fsb. They have the terminal now.
            // If that fails nobody is there any more, and `serve` sees that and cleans up.
            let _ = let_go_of_streams().and_then(|()| first.send(Kind::Ready, &[], &[]));
            keeper.serve(first, listener);
        }
        Err(error) => {
            let _ = first.send(Kind::Refused, &[error.to_string().as_bytes()], &[]);
        }
    }
}

fn let_go_of_streams() -> io::Result<()> {
    let nothing = OpenOptions::new().read(true).write(true).open("/dev/null")?.into_raw_fd();
    for stream in 0..3 {
        // SAFETY: both are open.
        if unsafe { libc::dup2(nothing, stream) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    // SAFETY: nothing else has it.
    unsafe { libc::close(nothing) };
    Ok(())
}

/// An fsb that the user ran.
struct Member {
    number: u32,
    wire: Wire,
    /// It has asked and was let in, so the run does not end before its command has.
    is_in: bool,
    /// Where each fsb starts its own command: the session that is in.
    session: Option<i32>,
    own_terminal: bool,
}

struct Keeper<B> {
    sandbox: Sandbox<B>,
    /// Where there is one, it goes before the rest does.
    room: Option<Room>,
    name: Option<(Name, String)>,
    asked: Vec<String>,
    members: Vec<Member>,
    last_number: u32,
    /// Whose command was the last to end. It is told what the user should know.
    last: Option<Wire>,
}

impl<B: SandboxBackend> Keeper<B> {
    fn prepare(plan: Plan) -> Result<(Self, Option<UnixListener>)> {
        let Plan { id, dir, policy, asked, name, runs } = plan;
        // It forks, so it comes before anything that starts a thread.
        let watchdog = Watchdog::start(&id)?;
        let (name, listener) = match name {
            Some(name) => {
                let (taken, listener) = Name::take(&runs, &name)?;
                listener.set_nonblocking(true)?;
                (Some((taken, name)), Some(listener))
            }
            None => (None, None),
        };
        std::env::set_current_dir("/")?;
        let mut sandbox = Sandbox::prepare(id, dir, policy, watchdog)?;
        let room = if B::HAS_ROOM { Some(sandbox.room()?) } else { None };
        let members = Vec::new();
        Ok((Self { sandbox, room, name, asked, members, last_number: 0, last: None }, listener))
    }

    fn serve(mut self, first: Wire, listener: Option<UnixListener>) {
        // The run is there for its command, so it counts before it has asked.
        self.add(first, true);
        while self.has_someone() {
            if self.turn(listener.as_ref()).is_err() {
                break; // with the room gone, no command is left
            }
        }
        // First the name, so that from here on nobody can ask, and the next run can have it.
        // Who is waiting hears that by the closed connection.
        drop(listener);
        let Self { mut sandbox, room, name, members, last, .. } = self;
        drop(name);
        drop(room);
        let _ = sandbox.watchdog.end_all();
        // Who was still in it has lost its command just now.
        let left: Vec<_> = members.into_iter().filter(|m| m.is_in).map(|m| m.wire).collect();
        for wire in &left {
            let _ = wire.send(Kind::Over, &[&KILLED.to_le_bytes()], &[]);
        }
        let mut waiting = Waiting::new(left.into_iter().chain(last).collect(), MOST_AT_THE_END);
        let notes = pack(sandbox.finish(&mut waiting));
        waiting.tell(&notes);
    }

    fn has_someone(&self) -> bool {
        self.members.iter().any(|member| member.is_in)
    }

    fn add(&mut self, wire: Wire, is_in: bool) {
        self.last_number += 1;
        let (number, session) = (self.last_number, None);
        self.members.push(Member { number, wire, is_in, session, own_terminal: false });
    }

    /// Waits for something to happen, and does what follows from it. Fails if the room is gone.
    fn turn(&mut self, listener: Option<&UnixListener>) -> io::Result<()> {
        let fds = self.members.iter().map(|member| member.wire.fd());
        let fds = fds.chain(self.room.iter().map(Room::fd));
        let fds = fds.chain(listener.iter().map(|listener| listener.as_raw_fd()));
        let mut polled: Vec<_> = fds.map(|fd| wire::poll_for(fd, libc::POLLIN)).collect();
        wire::wait(&mut polled, None)?;
        let ready = |fd: i32| polled.iter().any(|at| at.fd == fd && at.revents != 0);

        if let Some(room) = self.room.as_mut().filter(|room| ready(room.fd()))
            && let Some(news) = room.news()?
        {
            self.hear(news);
        }
        let asking: Vec<_> = self
            .members
            .iter()
            .filter(|member| ready(member.wire.fd()))
            .map(|member| member.number)
            .collect();
        for number in asking {
            // With the last one gone the run is over, also for who asked at the same time.
            if !self.has_someone() {
                break;
            }
            self.attend(number)?;
        }
        if let Some(listener) = listener.filter(|listener| ready(listener.as_raw_fd()))
            && let Ok((stream, _)) = listener.accept()
            && let Ok(wire) = Wire::impatient(stream)
        {
            self.add(wire, false);
        }
        Ok(())
    }

    /// What the part inside says. It can be a lie, so all that follows from it is that one fsb
    /// is told of an end: a number that nobody has is left alone.
    fn hear(&mut self, news: News) {
        let (number, kind, word) = match news {
            News::Ready => return,
            News::Ended(number, status) => {
                (number, Kind::Over, i32::from(status).to_le_bytes().to_vec())
            }
            News::Failed(number, error) => {
                let error = io::Error::from_raw_os_error(error).to_string();
                (number, Kind::Failed, error.into_bytes())
            }
        };
        if let Some(member) = self.members.iter().find(|m| m.number == number && m.is_in) {
            let _ = member.wire.send(kind, &[&word], &[]);
            self.part(number);
        }
    }

    /// Hears what a member has to say. Fails if the room is gone.
    fn attend(&mut self, number: u32) -> io::Result<()> {
        let Some(at) = self.members.iter().position(|member| member.number == number) else {
            return Ok(());
        };
        let Ok(Some(frame)) = self.members[at].wire.receive() else {
            return self.lose(at);
        };
        let member = &mut self.members[at];
        match frame.kind {
            Kind::Join => match self.let_in(at, &frame) {
                Ok(()) => {}
                Err(error) => {
                    let wire = self.members.remove(at).wire;
                    let _ = wire.send(Kind::Refused, &[error.to_string().as_bytes()], &[]);
                }
            },
            Kind::Session => {
                let Some(id) = frame.number(0).filter(|id| *id > 0 && member.is_in) else {
                    return self.lose(at);
                };
                // The watchdog first: from the next word on the command is hostile.
                let session = Session { id, is_ours: member.own_terminal };
                if self.sandbox.watchdog.begin(session).is_err() {
                    return self.lose(at);
                }
                member.session = Some(id);
                let _ = member.wire.send(Kind::Go, &[], &[]);
            }
            Kind::Signal => {
                let known = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGKILL];
                let signal = frame.number(0).filter(|signal| known.contains(signal));
                if let (Some(room), Some(signal), true) = (&self.room, signal, member.is_in) {
                    room.signal(number, signal)?;
                }
            }
            Kind::End if member.is_in => {
                self.end_session(at);
                let _ = self.members[at].wire.send(Kind::Over, &[&0i32.to_le_bytes()], &[]);
                self.part(number);
            }
            _ => return self.lose(at),
        }
        Ok(())
    }

    fn let_in(&mut self, at: usize, frame: &Frame) -> Result<()> {
        let request = Request::from(frame)?;
        let member = &mut self.members[at];
        let policy = &self.sandbox.policy;
        let start = match &self.name {
            Some((_, name)) if !member.is_in => {
                core::admit(policy, name, &self.asked, &request.joining)?
            }
            // The first asks for what the run was made for.
            _ => policy.start.clone(),
        };
        let env = self.sandbox.env_for(&request.env);
        if let Some(room) = &mut self.room {
            let [input, output, errors] = &frame.files[..] else {
                return Err("the command came without its standard streams".into());
            };
            let order = Order { command: &request.command, env: &env, start: &start };
            let files = [input, output, errors].map(|file| file.as_raw_fd());
            room.start(member.number, &order, files)?;
            member.wire.send(Kind::Start, &[], &[])?;
        } else {
            let locked = self.sandbox.locked(&request.place, &request.command)?;
            let fields = [
                start.as_os_str().as_bytes(),
                &pack(locked.iter().map(|word| word.as_bytes())),
                &pack(env.iter().flat_map(|(name, value)| [name.as_bytes(), value.as_bytes()])),
            ];
            member.wire.send(Kind::Start, &fields, &[])?;
        }
        member.own_terminal = request.own_terminal;
        member.is_in = true;
        Ok(())
    }

    /// Its fsb was killed, or has closed the connection: its command goes too.
    fn lose(&mut self, at: usize) -> io::Result<()> {
        self.end_session(at);
        let member = self.members.remove(at);
        match &self.room {
            Some(room) if member.is_in => room.end(member.number),
            _ => Ok(()),
        }
    }

    fn end_session(&mut self, at: usize) {
        if let Some(session) = self.members[at].session.take() {
            let _ = self.sandbox.watchdog.end(session);
        }
    }

    /// Lets go of a member whose command has ended. The last one waits until all is cleaned up.
    fn part(&mut self, number: u32) {
        let Some(at) = self.members.iter().position(|member| member.number == number) else {
            return;
        };
        let wire = self.members.remove(at).wire;
        if self.has_someone() {
            let _ = wire.send(Kind::Done, &[], &[]);
        } else {
            self.last = Some(wire);
        }
    }
}

/// How long git may take to bring back what was done in a clone. Long enough for a big one.
const MOST_AT_THE_END: Duration = Duration::from_secs(120);

/// The status of a command that was killed, as a shell says it.
const KILLED: i32 = 128 + libc::SIGKILL;

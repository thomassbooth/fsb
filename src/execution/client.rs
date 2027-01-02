//! What an fsb that the user ran does: it has one command run, and ends as that does. The
//! keeper does the rest.
use std::ffi::{OsStr, OsString};
use std::io::{self, ErrorKind, IsTerminal};
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitCode, ExitStatus};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::thread;
use std::time::Duration;

use super::foreground;
use super::keeper::{self, Plan};
use super::request::{Request, pairs, words};
use super::runs;
use super::terminal::{OwnTerminal, Terminal};
use crate::backend::{Place, SandboxBackend};
use crate::core::{Joining, Result};
use crate::say::say;
use crate::wire::{self, Frame, Kind, Wire, unpack};

/// Where signals sent to fsb go: to a group of processes, or to the keeper.
static GROUP: AtomicI32 = AtomicI32::new(0);
static KEEPER: AtomicI32 = AtomicI32::new(-1);
static HAS_ENDED: AtomicBool = AtomicBool::new(false);

/// How long a command may go on once its terminal is gone, to save what it has. Then it is
/// ended, and if that does not help, fsb ends, which ends it from outside.
const GRACE: Duration = Duration::from_secs(3);

/// Starts a run with its first command. With a `terminal`, the command gets that one.
pub fn start<B: SandboxBackend>(plan: Plan, terminal: Option<OwnTerminal>) -> Result<ExitCode> {
    let command = plan.policy.command.clone();
    let joining = Joining { name: plan.name.clone().unwrap_or_default(), ..Default::default() };
    let wire = Wire::new(keeper::start::<B>(plan)?);
    match wire.receive()? {
        Some(Frame { kind: Kind::Ready, .. }) => {}
        Some(frame) => return Err(text(frame.field(0)).into()),
        None => return Err("the keeper of the run has ended".into()),
    }
    run::<B>(wire, joining, command, terminal)
}

/// Runs a command in a run that is up.
pub fn join<B: SandboxBackend>(
    runs: &Path,
    joining: Joining,
    command: Vec<OsString>,
    terminal: Option<OwnTerminal>,
) -> Result<ExitCode> {
    let stream: UnixStream = runs::find(runs, &joining.name)?;
    run::<B>(Wire::new(stream), joining, command, terminal)
}

fn run<B: SandboxBackend>(
    wire: Wire,
    joining: Joining,
    command: Vec<OsString>,
    mut own: Option<OwnTerminal>,
) -> Result<ExitCode> {
    let relayed = if own.is_none() { Terminal::open()? } else { None };
    let path = own.as_ref().map(|own| &own.path).or(relayed.as_ref().map(|r| &r.path));
    let request = Request {
        joining,
        command,
        env: std::env::vars_os().collect(),
        own_terminal: own.is_some(),
        place: Place { terminal: path.cloned(), streams: B::streams() },
    };
    let sent = if B::HAS_ROOM {
        // Never your own terminal, but with the option for that: it is the one that fsb made
        // that goes in, and what copies from it to yours stays outside.
        let files = [0, 1, 2].map(|fd: RawFd| match &relayed {
            Some(relayed) if is_terminal(fd) => relayed.slave_fd(),
            _ => fd,
        });
        if let Some(own) = &mut own {
            own.let_go()?;
        }
        request.send(&wire, &files)
    } else {
        request.send(&wire, &[])
    };
    let too_late = "the run ended before the command could start";
    sent.map_err(|error| match error.kind() {
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset => too_late.into(),
        _ => format!("could not ask for the command: {error}"),
    })?;
    let frame = match wire.receive() {
        Ok(Some(frame)) if frame.kind == Kind::Start => frame,
        Ok(Some(frame)) => return Err(text(frame.field(0)).into()),
        _ => return Err(too_late.into()),
    };
    let ended = match B::HAS_ROOM {
        true => follow(&wire, relayed),
        false => start_here(&wire, &frame, relayed, own.as_ref()),
    };
    HAS_ENDED.store(true, Ordering::SeqCst);
    // Puts the terminal back, for what there is to say now.
    drop(own);
    // The keeper may still bring back work. A signal is for that from here on.
    KEEPER.store(wire.fd(), Ordering::SeqCst);
    while let Ok(Some(frame)) = wire.receive() {
        if frame.kind == Kind::Done {
            for note in unpack(frame.field(0)).unwrap_or_default() {
                say(text(&note));
            }
            break;
        }
    }
    Ok(ExitCode::from(ended?))
}

/// Starts the command, which locks itself in, and waits for it.
fn start_here(
    wire: &Wire,
    frame: &Frame,
    relayed: Option<Terminal>,
    own: Option<&OwnTerminal>,
) -> Result<u8> {
    let wrong = "the keeper does not say how to start the command";
    let locked = words(frame.field(1)).filter(|words| !words.is_empty()).ok_or(wrong)?;
    let mut command = Command::new(&locked[0]);
    command.args(&locked[1..]).current_dir(OsStr::from_bytes(frame.field(0)));
    command.env_clear().envs(pairs(frame.field(2)).ok_or(wrong)?);
    if let Some(relayed) = &relayed {
        relayed.attach(&mut command)?;
    }
    let (own_fd, keeper) = (own.map(|own| own.fd), wire.fd());
    let slave = relayed.as_ref().map(Terminal::slave_fd);
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(move || {
            match own_fd {
                Some(fd) => foreground::take(fd)?,
                None => lead(slave)?,
            }
            // If fsb is killed from here on, this still ends with the run or before.
            wire::ask_to_go(keeper)
        });
    }
    forward_signals();
    let mut child = command.spawn().map_err(|error| match error.raw_os_error() {
        Some(libc::EPIPE) => "the run ended before the command could start".into(),
        _ => format!("could not start the command: {error}"),
    })?;
    GROUP.store(child.id() as i32, Ordering::SeqCst);
    // Drop our copies of the slave, or the relay never sees the end of output.
    drop(command);
    let relay = relayed.map(Terminal::relay).transpose()?;
    let status = wait(&mut child, own);
    GROUP.store(0, Ordering::SeqCst);
    // The keeper ends what the command left in its session, which could still write.
    wire.send(Kind::End, &[], &[]).and_then(|()| wire.receive()).ok();
    drop(relay);
    let status = status?;
    Ok(status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)) as u8)
}

fn wait(child: &mut Child, own: Option<&OwnTerminal>) -> io::Result<ExitStatus> {
    match own {
        Some(own) => foreground::wait(child, own.fd),
        None => child.wait(),
    }
}

/// Makes this process the first of a session, and of the terminal if it is to have one: a new
/// session drops the real one. Only async-signal-safe calls.
fn lead(terminal: Option<RawFd>) -> io::Result<()> {
    // SAFETY: these calls take plain values.
    unsafe {
        if libc::setsid() < 0
            || terminal.is_some_and(|fd| libc::ioctl(fd, libc::TIOCSCTTY as _, 0) < 0)
        {
            return Err(io::Error::last_os_error());
        }
        if terminal.is_some() {
            // The terminal is the command's own, so its keys have to reach it, also where
            // whoever started fsb ignores them, as a script does for what it leaves running.
            libc::signal(libc::SIGINT, libc::SIG_DFL);
            libc::signal(libc::SIGQUIT, libc::SIG_DFL);
        }
    }
    Ok(())
}

/// Waits for a command that is started inside.
fn follow(wire: &Wire, relayed: Option<Terminal>) -> Result<u8> {
    KEEPER.store(wire.fd(), Ordering::SeqCst);
    forward_signals();
    let relay = relayed.map(Terminal::relay).transpose()?;
    let ended = wire.receive();
    drop(relay);
    match ended {
        Ok(Some(frame)) if frame.kind == Kind::Over => {
            Ok(frame.number(0).and_then(|status| status.try_into().ok()).unwrap_or(u8::MAX))
        }
        Ok(Some(frame)) => {
            Err(format!("could not start the command: {}", text(frame.field(0))).into())
        }
        // The keeper was killed, and the command with it.
        _ => Ok(128 + libc::SIGKILL as u8),
    }
}

fn is_terminal(fd: RawFd) -> bool {
    match fd {
        0 => io::stdin().is_terminal(),
        1 => io::stdout().is_terminal(),
        _ => io::stderr().is_terminal(),
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Passes signals sent to fsb on to its command, and sees to it that the command ends with the
/// terminal. It may ignore that it is told so, or not be told, as on Linux it can have the
/// terminal to itself.
fn forward_signals() {
    extern "C" fn forward(signal: libc::c_int) {
        let (group, keeper) = (GROUP.load(Ordering::SeqCst), KEEPER.load(Ordering::SeqCst));
        // SAFETY: kill and write are async-signal-safe, and the buffer is as long as stated.
        unsafe {
            if group > 0 {
                libc::kill(-group, signal);
            } else if keeper >= 0 {
                let word = wire::with_number(Kind::Signal, signal);
                libc::write(keeper, word.as_ptr().cast(), word.len());
            }
        }
    }
    let [_, _, hangup] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP].map(|signal| {
        // SAFETY: forward is async-signal-safe.
        unsafe { libc::signal(signal, forward as *const () as libc::sighandler_t) }
    });
    if hangup == libc::SIG_IGN {
        // Who starts fsb with `nohup` wants it to go on, and its command too, which has this
        // from here.
        // SAFETY: takes plain values.
        unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
    } else if let Some(terminal) = (0..3).find(|fd| is_terminal(*fd)) {
        thread::spawn(move || {
            wait_until_gone(terminal);
            for end in [|| forward(libc::SIGKILL), || std::process::exit(128 + libc::SIGHUP)] {
                thread::sleep(GRACE);
                if HAS_ENDED.load(Ordering::SeqCst) {
                    return; // what is done at the end has a limit of its own
                }
                end();
            }
        });
    }
}

/// Returns once nobody is at the other end of a terminal.
fn wait_until_gone(terminal: RawFd) {
    // macOS tells only who asks for it, and may never do so once a key was typed meanwhile. So
    // this asks anew all the time.
    const ANEW: Duration = Duration::from_secs(1);
    let mut polled = [wire::poll_for(terminal, libc::POLLHUP)];
    while polled[0].revents & (libc::POLLHUP | libc::POLLERR) == 0 {
        if polled[0].revents != 0 || wire::wait(&mut polled, Some(ANEW)).is_err() {
            return thread::park(); // it cannot be told here
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::{Read, Write};
    use std::mem::MaybeUninit;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::ptr::null_mut;
    use std::sync::mpsc::channel;

    use super::*;

    /// On some of them only, so there are several.
    #[test]
    fn a_closed_terminal_is_noticed_also_after_something_was_typed() {
        const TERMINALS: usize = 20;
        let (gone, noticed) = channel();
        let mut apps = Vec::new();
        for _ in 0..TERMINALS {
            let (mut app, mut terminal) = (-1, -1);
            let mut mode = MaybeUninit::<libc::termios>::uninit();
            // SAFETY: the out pointers are valid, the mode is filled before it is read, and both
            // descriptors are owned from here on.
            let (app, terminal) = unsafe {
                let made =
                    libc::openpty(&mut app, &mut terminal, null_mut(), null_mut(), null_mut());
                assert_eq!(made, 0);
                for fd in [app, terminal] {
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                }
                assert_eq!(libc::tcgetattr(terminal, mode.as_mut_ptr()), 0);
                libc::cfmakeraw(mode.as_mut_ptr());
                libc::tcsetattr(terminal, libc::TCSANOW, mode.as_ptr());
                (File::from_raw_fd(app), File::from_raw_fd(terminal))
            };
            let (mut keys, gone) = (terminal.try_clone().unwrap(), gone.clone());
            thread::spawn(move || while matches!(keys.read(&mut [0; 9]), Ok(1..)) {});
            thread::spawn(move || {
                wait_until_gone(terminal.as_raw_fd());
                gone.send(())
            });
            apps.push(app);
        }
        thread::sleep(Duration::from_millis(100));
        for app in &mut apps {
            app.write_all(b"x").unwrap();
        }
        assert!(noticed.recv_timeout(Duration::from_millis(100)).is_err(), "none is closed yet");
        drop(apps);
        for count in 0..TERMINALS {
            noticed.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|_| panic!("{count}"));
        }
    }
}

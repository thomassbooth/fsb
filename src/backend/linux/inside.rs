//! The part of fsb that is inside the sandbox: it makes ready what cannot be made from
//! outside, and then starts the commands that the keeper orders, so that each has all the
//! restrictions of the run. It ends when the keeper does, and the sandbox with it.
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::env;
use std::ffi::OsStr;
use std::io;
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use super::link;
use crate::core::Result;
use crate::processes::{self, Session};
use crate::wire::{Frame, Kind, News, Wire, unpack};

/// The commands that run, by their numbers. Each leads a session of its own.
#[derive(Clone, Default)]
struct Running(Arc<Mutex<BTreeMap<u32, i32>>>);

impl Running {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<u32, i32>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Takes `FOLDER ORDERS PORT...`, with the folder that `link` made and the descriptor at which
/// the keeper's orders come.
pub fn inside() -> Result<Infallible> {
    let mut args = env::args_os().skip(1);
    let folder = PathBuf::from(args.next().ok_or("no folder")?);
    let mut numbers = args.map(|number| number.to_str()?.parse::<i32>().ok());
    let orders = numbers.next().flatten().ok_or("no orders")?;
    let ports: Option<Vec<u16>> = numbers.map(|port| port?.try_into().ok()).collect();
    link::listen(&folder, &ports.ok_or("no port")?, orders)?;
    // SAFETY: bubblewrap left this open for us, and nothing else here has it.
    let stream = unsafe {
        libc::fcntl(orders, libc::F_SETFD, libc::FD_CLOEXEC);
        UnixStream::from_raw_fd(orders)
    };
    let says = Arc::new(stream.try_clone()?);
    let (wire, running) = (Wire::new(stream), Running::default());
    (&*says).write_all(&News::Ready.to_bytes())?;
    while let Some(frame) = wire.receive()? {
        let Some(number) = frame.number(0).map(|number| number as u32) else { continue };
        match frame.kind {
            Kind::Order => {
                let started = start(&frame).inspect(|child| {
                    running.lock().insert(number, child.id() as i32);
                });
                let (says, running) = (Arc::clone(&says), running.clone());
                match started {
                    Ok(child) => {
                        thread::spawn(move || {
                            let status = wait(child, number, &running);
                            (&*says).write_all(&News::Ended(number, status).to_bytes())
                        });
                    }
                    Err(error) => {
                        let error = error.raw_os_error().unwrap_or(libc::EINVAL);
                        (&*says).write_all(&News::Failed(number, error).to_bytes())?;
                    }
                }
            }
            // While the lock is held the command was not waited for, so its number is its own.
            Kind::Signal => {
                if let (Some(pid), Some(signal)) = (running.lock().get(&number), frame.number(1)) {
                    // SAFETY: kill takes plain values.
                    unsafe { libc::kill(-pid, signal) };
                }
            }
            Kind::End => {
                if let Some(pid) = running.lock().get(&number) {
                    processes::end(&[Session { id: *pid, is_ours: false }], None);
                }
            }
            _ => {}
        }
    }
    std::process::exit(0)
}

/// Starts a command in a session of its own, with the terminal if it gets one.
fn start(frame: &Frame) -> io::Result<Child> {
    let wrong = || io::Error::from_raw_os_error(libc::EINVAL);
    let words = unpack(frame.field(2)).ok_or_else(wrong)?;
    let env = unpack(frame.field(3)).ok_or_else(wrong)?;
    let (program, args) = words.split_first().ok_or_else(wrong)?;
    let [input, output, errors] = &frame.files[..] else { return Err(wrong()) };
    let terminal = frame.files.iter().position(|file| is_terminal(file.as_raw_fd()));
    let mut command = Command::new(OsStr::from_bytes(program));
    command.args(args.iter().map(|word| OsStr::from_bytes(word)));
    command.current_dir(OsStr::from_bytes(frame.field(1))).env_clear();
    for [name, value] in env.as_chunks().0 {
        command.env(OsStr::from_bytes(name), OsStr::from_bytes(value));
    }
    command.stdin(Stdio::from(input.try_clone()?));
    command.stdout(Stdio::from(output.try_clone()?)).stderr(Stdio::from(errors.try_clone()?));
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(move || {
            // The files are its standard streams by now, in the same order.
            if libc::setsid() < 0
                || terminal.is_some_and(|at| libc::ioctl(at as RawFd, libc::TIOCSCTTY as _, 0) < 0)
            {
                return Err(io::Error::last_os_error());
            }
            if terminal.is_some() {
                // The terminal is the command's own, so its keys have to reach it, also where
                // whoever started fsb ignores them, as a script does for what it leaves running.
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                libc::signal(libc::SIGQUIT, libc::SIG_DFL);
            }
            Ok(())
        });
    }
    command.spawn()
}

fn is_terminal(fd: RawFd) -> bool {
    // SAFETY: isatty takes a plain value.
    unsafe { libc::isatty(fd) == 1 }
}

/// Waits for a command, and ends what it left in its session.
fn wait(mut child: Child, number: u32, running: &Running) -> u8 {
    let pid = child.id();
    // First without taking its status, so that its number is not given to another meanwhile.
    loop {
        // SAFETY: all zeros is a valid value, and it is valid to write to.
        let waited = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED | libc::WNOWAIT)
        };
        if waited == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            break;
        }
    }
    processes::end(&[Session { id: pid as i32, is_ours: false }], None);
    let mut running = running.lock();
    running.remove(&number);
    let status = child.wait();
    status.map_or(u8::MAX, |status| {
        status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)) as u8
    })
}

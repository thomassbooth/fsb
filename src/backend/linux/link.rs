//! Leads from a sandbox without a network to fsb's proxy, over a socket that is a file.
use std::env;
use std::fs;
use std::io;
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::thread;

use crate::core::Result;

/// The end outside.
pub struct Link {
    pub socket: PathBuf,
}

impl Link {
    pub fn start(id: &str, port: u16) -> io::Result<Self> {
        // A socket's path has a limit of 108 bytes, which one in a home folder can pass.
        let dir = PathBuf::from(format!("/tmp/fsb-{id}"));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let link = Self { socket: dir.join("proxy") };
        let listener = UnixListener::bind(&link.socket)?;
        thread::spawn(move || {
            for inside in listener.incoming().flatten() {
                thread::spawn(move || {
                    TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                        .and_then(|proxy| join(proxy, inside))
                });
            }
        });
        Ok(link)
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.socket.parent().map(fs::remove_dir_all);
    }
}

/// The end inside: listens on the proxy's port, and becomes the command.
pub fn inside() -> Result<std::convert::Infallible> {
    let mut args = env::args_os().skip(1);
    let port: u16 = args.next().and_then(|p| p.to_str()?.parse().ok()).ok_or("no port")?;
    let socket = PathBuf::from(args.next().ok_or("no socket")?);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    // SAFETY: there is one thread, so the child may run ordinary code.
    match unsafe { libc::fork() } {
        -1 => Err(io::Error::last_os_error().into()),
        0 => {
            // SAFETY: it needs none of these, and holding them would keep pipes from ending.
            unsafe {
                libc::setsid();
                for fd in 0..3 {
                    libc::close(fd);
                }
            }
            for client in listener.incoming().flatten() {
                let socket = socket.clone();
                thread::spawn(move || {
                    UnixStream::connect(socket).and_then(|out| join(client, out))
                });
            }
            std::process::exit(0)
        }
        _ => {
            drop(listener);
            Err(Command::new(args.next().ok_or("no command")?).args(args).exec().into())
        }
    }
}

fn join(tcp: TcpStream, unix: UnixStream) -> io::Result<()> {
    let (mut from_tcp, mut to_unix) = (tcp.try_clone()?, unix.try_clone()?);
    let up = thread::spawn(move || {
        let _ = io::copy(&mut from_tcp, &mut to_unix);
        let _ = to_unix.shutdown(Shutdown::Write);
    });
    let (mut from_unix, mut to_tcp) = (unix, tcp);
    let _ = io::copy(&mut from_unix, &mut to_tcp);
    let _ = to_tcp.shutdown(Shutdown::Both);
    let _ = up.join();
    Ok(())
}

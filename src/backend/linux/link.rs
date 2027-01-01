//! Leads from a sandbox without a network to ports of this machine, over sockets that are
//! files: one for each port, with its number as the name.
use std::fs;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::fd::RawFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;

use crate::core::Result;

/// The end outside.
pub struct Link {
    pub folder: PathBuf,
    pub ports: Vec<u16>,
}

impl Link {
    pub fn start(id: &str, ports: Vec<u16>) -> io::Result<Self> {
        // A socket's path has a limit of 108 bytes, which one in a home folder can pass.
        let folder = PathBuf::from(format!("/tmp/fsb-{id}"));
        fs::DirBuilder::new().mode(0o700).create(&folder)?;
        let link = Self { folder, ports };
        for port in link.ports.iter().copied() {
            let listener = UnixListener::bind(link.folder.join(port.to_string()))?;
            thread::spawn(move || {
                for inside in listener.incoming().flatten() {
                    thread::spawn(move || connect(port).and_then(|server| join(server, inside)));
                }
            });
        }
        Ok(link)
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn connect(port: u16) -> io::Result<TcpStream> {
    let addresses: [SocketAddr; 2] =
        [(Ipv4Addr::LOCALHOST, port).into(), (Ipv6Addr::LOCALHOST, port).into()];
    TcpStream::connect(&addresses[..])
}

/// The end inside: listens on the same ports, in a process of its own. That closes `others`,
/// which is open here.
pub fn listen(folder: &Path, ports: &[u16], others: RawFd) -> Result<()> {
    let mut listeners = Vec::new();
    for port in ports {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, *port))
            .map_err(|error| format!("cannot open port {port} in the sandbox: {error}"))?;
        listeners.push((listener, folder.join(port.to_string())));
    }
    // SAFETY: there is one thread, so the child may run ordinary code.
    match unsafe { libc::fork() } {
        -1 => Err(io::Error::last_os_error().into()),
        0 => {
            // SAFETY: it needs none of these, and holding them would keep pipes from ending.
            unsafe {
                libc::setsid();
                for fd in [0, 1, 2, others] {
                    libc::close(fd);
                }
            }
            let serving = listeners
                .into_iter()
                .map(|(listener, socket)| thread::spawn(move || serve(&listener, &socket)));
            for thread in serving.collect::<Vec<_>>() {
                let _ = thread.join();
            }
            std::process::exit(0)
        }
        _ => Ok(()),
    }
}

fn serve(listener: &TcpListener, socket: &Path) {
    for client in listener.incoming().flatten() {
        let socket = socket.to_path_buf();
        thread::spawn(move || UnixStream::connect(socket).and_then(|out| join(client, out)));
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

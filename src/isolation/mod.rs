//! What a sandbox may do, and the part of each system that holds it to that.
//! Everything else in fsb is the same whichever system it runs on.
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Result;

#[cfg(target_os = "macos")]
#[path = "seatbelt.rs"]
mod system;

#[cfg(target_os = "linux")]
mod guard;
#[cfg(target_os = "linux")]
pub mod link;
#[cfg(target_os = "linux")]
#[path = "bubblewrap.rs"]
mod system;
#[cfg(target_os = "linux")]
pub use guard::Guard;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
compile_error!("a system needs a module here that applies Rules");

pub use system::{SHELL, add_tools, busy_ports, cache_dir, check, prepare};

/// Access to files beyond the system's own. Where two are about one path, the later counts.
#[derive(Clone)]
pub enum Access {
    Read(PathBuf),
    Write(PathBuf),
    /// No changes to this very file or folder: what is in a folder is not meant.
    Keep(PathBuf),
    /// No changes to this or to anything in it, also if it does not exist yet.
    KeepAll(PathBuf),
    /// Whether it is there and how large it is, not what is in it.
    #[cfg_attr(target_os = "linux", expect(dead_code, reason = "only macOS needs it"))]
    Inspect(PathBuf),
}

/// The servers on this machine that it may connect to.
#[derive(Clone)]
pub enum LocalServers {
    Only(Vec<u16>),
    All,
}

impl LocalServers {
    pub fn add(&mut self, port: &str) -> Result<()> {
        let port = port.parse().ok().filter(|port| *port != 0);
        let port = port.ok_or("--local needs a port from 1 to 65535")?;
        if let Self::Only(ports) = self {
            ports.push(port);
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub fn is_none(&self) -> bool {
        matches!(self, Self::Only(ports) if ports.is_empty())
    }
}

pub enum Network {
    /// Any address, but not on these ports: programs on this machine listen on them.
    Open { closed: Vec<u16> },
    /// Only fsb's proxy, and this machine's servers if they are allowed.
    Listed {
        proxy_port: u16,
        #[cfg_attr(target_os = "linux", expect(dead_code, reason = "only macOS needs it"))]
        local_servers: LocalServers,
        /// Leads to the proxy too, for a system where the sandbox has no network.
        #[cfg(target_os = "linux")]
        proxy_socket: PathBuf,
    },
}

/// All is denied but reading the system's tools and what is named here.
pub struct Rules<'a> {
    /// The user's home folder, for the toolchains in it.
    pub home: &'a Path,
    pub files: Vec<Access>,
    #[cfg_attr(target_os = "linux", expect(dead_code, reason = "only macOS needs it"))]
    pub terminal: Option<&'a Path>,
    pub network: Network,
}

impl Rules<'_> {
    pub fn command(&self, command: &[OsString]) -> Result<Command> {
        system::command(self, command)
    }
}

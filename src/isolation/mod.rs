//! Holds a run to its policy, with a part for each system.
use std::path::Path;
#[cfg(target_os = "macos")]
use std::path::PathBuf;

#[cfg(target_os = "macos")]
#[path = "seatbelt.rs"]
mod system;

#[cfg(target_os = "linux")]
mod guard;
#[cfg(target_os = "linux")]
pub mod link;
#[cfg(target_os = "linux")]
mod place;
#[cfg(target_os = "linux")]
#[path = "bubblewrap.rs"]
mod system;
#[cfg(target_os = "linux")]
pub use guard::Guard;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
compile_error!("a system needs a module here that applies Rules");

pub use system::{SHELL, busy_ports, cache_dir, check, command, prepare, system, tool_env};

/// The ways out of a sandbox that exist only once a run has begun.
pub struct Doors<'a> {
    #[cfg(target_os = "macos")]
    pub terminal: Option<&'a Path>,
    /// Files that standard streams go to: whether they are there and how large they are
    /// can be seen, not what is in them.
    #[cfg(target_os = "macos")]
    pub streams: Vec<PathBuf>,
    /// The port of fsb's proxy, if the network is limited to listed domains.
    pub proxy_port: Option<u16>,
    /// Leads to the proxy too, as the sandbox has no network then.
    #[cfg(target_os = "linux")]
    pub proxy_socket: Option<&'a Path>,
}

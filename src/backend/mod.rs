//! Holds a run to its policy, with a part for each system.
use std::convert::Infallible;
use std::ffi::OsString;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::core::{Policy, Result};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
pub use linux::Bubblewrap as Backend;
#[cfg(target_os = "macos")]
pub use macos::Seatbelt as Backend;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
compile_error!("a system needs a SandboxBackend here");

/// What a backend is told of a run beside its policy.
#[cfg_attr(target_os = "macos", expect(dead_code, reason = "only Linux needs the id"))]
#[cfg_attr(target_os = "linux", expect(dead_code, reason = "only macOS needs the folder"))]
pub struct Run<'a> {
    pub id: &'a str,
    /// The run's own folder.
    pub dir: &'a Path,
    /// The port of fsb's proxy, the only way out.
    pub proxy_port: u16,
}

/// What a command is in that only its own fsb can tell.
#[derive(Debug, Default, PartialEq)]
pub struct Place {
    pub terminal: Option<PathBuf>,
    /// The files that its standard streams go to.
    pub streams: Vec<PathBuf>,
}

/// A way to hold programs to a policy that this machine can enforce: `core::compare` has
/// seen to that. What it makes outside the sandbox goes when it is dropped.
pub trait SandboxBackend: Sized {
    /// Whether a run is one sandbox, in which a part of fsb starts each command: see `room`.
    /// Else each command locks itself in, in the same way: see `command`.
    const HAS_ROOM: bool;

    /// Makes what has to be there before anything runs in the sandbox.
    fn open(policy: &Policy, run: &Run) -> Result<Self>;

    /// Variables about what was made.
    fn env(&self) -> &[(&'static str, OsString)];

    /// The files that the standard streams of this process go to, if a command has to be let
    /// look at them.
    fn streams() -> Vec<PathBuf>;

    /// Starts the sandbox, with the part of fsb inside. That gets its orders at a descriptor,
    /// which has to stay open.
    fn room(&self, policy: &Policy, orders: RawFd) -> Result<Command>;

    /// A command that locks itself in, and only then becomes the one it is given. If it
    /// cannot lock itself in, it ends.
    fn command(&self, policy: &Policy, place: &Place, command: &[OsString]) -> Result<Command>;

    /// For when all in the sandbox has ended. Returns what the user should know.
    fn finish(&mut self) -> Vec<String>;
}

/// Runs as the part of fsb that is inside a sandbox, if this process is to be that. It
/// returns only if it failed.
pub fn inside() -> Option<Result<Infallible>> {
    #[cfg(target_os = "linux")]
    if std::env::args_os().next().is_some_and(|name| Path::new(&name).ends_with("fsb-inside")) {
        return Some(linux::inside::inside());
    }
    None
}

//! Holds a run to its policy, with a part for each system.
use std::convert::Infallible;
use std::ffi::OsString;
use std::path::Path;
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
    /// The port of fsb's proxy, if the network is limited to listed domains.
    pub proxy_port: Option<u16>,
}

/// A way to hold programs to a policy that this machine can enforce: `core::compare` has
/// seen to that. What it makes outside the sandbox goes when it is
/// dropped.
pub trait SandboxBackend: Sized {
    /// Whether the command takes the terminal once it is inside, as what starts first is
    /// another program. Else it is given the terminal as it starts.
    const TAKES_TERMINAL: bool = false;

    /// Makes what has to be there before anything runs in the sandbox.
    fn open(policy: &Policy, run: &Run) -> Result<Self>;

    /// Variables about what was made.
    fn env(&self) -> &[(&'static str, OsString)];

    /// A command that locks itself in, and only then becomes the one it is given. If it
    /// cannot lock itself in, it ends.
    fn command(
        &self,
        policy: &Policy,
        terminal: Option<&Path>,
        command: &[OsString],
    ) -> Result<Command>;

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

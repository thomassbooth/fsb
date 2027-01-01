//! macOS: Seatbelt, which the kernel applies to a process and all it starts.
use std::ffi::{CStr, OsStr, OsString};
use std::fs;
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::profile::profile;
use crate::backend::{Place, Run, SandboxBackend};
use crate::core::{Policy, Result};

pub struct Seatbelt {
    env: Vec<(&'static str, OsString)>,
    proxy_port: u16,
}

impl SandboxBackend for Seatbelt {
    const HAS_ROOM: bool = false;

    fn open(_: &Policy, run: &Run) -> Result<Self> {
        Ok(Self { env: add_certificates(run.dir)?, proxy_port: run.proxy_port })
    }

    fn env(&self) -> &[(&'static str, OsString)] {
        &self.env
    }

    fn streams() -> Vec<PathBuf> {
        redirected()
    }

    fn room(&self, _: &Policy, _: RawFd) -> Result<Command> {
        Err("on macOS each command locks itself in".into())
    }

    fn command(&self, policy: &Policy, place: &Place, command: &[OsString]) -> Result<Command> {
        let profile = profile(policy, place.terminal.as_deref(), &place.streams, self.proxy_port);
        let mut sandboxed = Command::new("/usr/bin/sandbox-exec");
        sandboxed.arg("-p").arg(profile).arg("--").args(command);
        Ok(sandboxed)
    }

    fn finish(&mut self) -> Vec<String> {
        Vec::new() // what may not be made cannot be made
    }
}

const CERTIFICATES: &str = "certificates.pem";

/// Puts the public root certificates in a sandbox's folder, as the keychains are out of
/// reach. They come from macOS's own list: /etc/ssl/cert.pem lacks some that it trusts.
/// Only for before the sandbox starts, which could put a link in the file's place.
/// Returns the variables that say where they are.
fn add_certificates(dir: &Path) -> Result<Vec<(&'static str, OsString)>> {
    let list = "/System/Library/Keychains/SystemRootCertificates.keychain";
    let output =
        Command::new("/usr/bin/security").args(["find-certificate", "-a", "-p", list]).output()?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err("could not read the root certificates of macOS".into());
    }
    let path = dir.join(CERTIFICATES);
    fs::write(&path, output.stdout)?;
    Ok(vec![("SSL_CERT_FILE", path.into())])
}

/// The files that standard streams go to. Some programs stop if they may not look at them.
fn redirected() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for fd in 0..3 {
        let mut path = [0 as libc::c_char; libc::PATH_MAX as usize];
        // SAFETY: F_GETPATH writes a terminated string of at most PATH_MAX bytes.
        let path = unsafe {
            if libc::isatty(fd) == 1 || libc::fcntl(fd, libc::F_GETPATH, path.as_mut_ptr()) != 0 {
                continue;
            }
            CStr::from_ptr(path.as_ptr())
        };
        let path = PathBuf::from(OsStr::from_bytes(path.to_bytes()));
        if path.is_absolute() && path.to_str().is_some() {
            paths.push(path);
        }
    }
    paths
}

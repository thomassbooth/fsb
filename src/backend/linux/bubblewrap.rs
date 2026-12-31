//! Linux: bubblewrap builds a file system of only what is allowed, and Landlock closes
//! the ports of servers on this machine.
use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::guard::Guard;
use super::landlock;
use super::link::Link;
use crate::backend::{Run, SandboxBackend};
use crate::core::{Access, LocalServers, Network, Policy, Result};

/// Where the sandbox has the program that leads to fsb's proxy.
const LINK: &str = "/fsb-link";

pub struct Bubblewrap {
    guard: Guard,
    link: Option<Link>,
    proxy_port: Option<u16>,
}

impl SandboxBackend for Bubblewrap {
    /// Says why a policy cannot be enforced here, or what to do if bubblewrap does not work.
    fn check(policy: &Policy) -> Result<()> {
        if let Network::Listed { local_servers, .. } = &policy.network
            && *local_servers != LocalServers::default()
        {
            return Err("--local does not go with --only-listed on Linux".into());
        }
        let trial = Command::new("bwrap")
            .args(["--unshare-pid", "--ro-bind", "/", "/", "--proc", "/proc", "true"])
            .output();
        match trial {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Err("bubblewrap is needed: install the package called bubblewrap".into())
        }
        Err(error) => Err(format!("bwrap: {error}").into()),
        Ok(output) if !output.status.success() => Err(format!(
            "bubblewrap does not work here: {}\nMany systems keep programs from making user namespaces. \
             On Ubuntu, an AppArmor profile for bwrap allows it that",
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into()),
        Ok(_) => Ok(()),
    }
    }

    fn open(policy: &Policy, run: &Run) -> Result<Self> {
        let link = run.proxy_port.map(|port| Link::start(run.id, port)).transpose()?;
        Ok(Self { guard: Guard::start(&policy.files)?, link, proxy_port: run.proxy_port })
    }

    fn env(&self) -> &[(&'static str, OsString)] {
        &[]
    }

    fn command(&self, policy: &Policy, _: Option<&Path>, command: &[OsString]) -> Result<Command> {
        let mut mounts = Mounts::default();
        for path in &policy.system {
            mounts.read(path);
        }
        for access in &policy.files {
            match access {
                Access::Read(path) => mounts.read(path),
                Access::Write(path) => mounts.write(path),
                Access::Keep(path) => mounts.keep(path, false)?,
                Access::KeepAll(path) => mounts.keep(path, true)?,
            }
        }

        let mut sandboxed = Command::new("bwrap");
        sandboxed.args([
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-cgroup-try",
            "--die-with-parent",
        ]);
        sandboxed.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]).args(mounts.args);
        let read_only = ["--remount-ro", "/"]; // or what is written elsewhere would just vanish
        match &policy.network {
            Network::Open { closed } => {
                let ports = landlock::open_ports(closed)?;
                // SAFETY: restrict makes only system calls.
                unsafe { sandboxed.pre_exec(move || landlock::restrict(&ports)) };
                sandboxed.args(read_only).arg("--");
            }
            Network::Listed { .. } => {
                let (Some(port), Some(link)) = (self.proxy_port, &self.link) else {
                    return Err("no way to the proxy".into());
                };
                let socket = &link.socket;
                // Without a network, a socket is the only way to the proxy.
                sandboxed.arg("--unshare-net");
                sandboxed.arg("--ro-bind").arg(env::current_exe()?).arg(LINK);
                sandboxed.arg("--bind").args([socket, socket]);
                sandboxed.args(read_only).args(["--", LINK, &port.to_string()]).arg(socket);
            }
        }
        sandboxed.args(command);
        Ok(sandboxed)
    }

    fn finish(&mut self) -> Vec<PathBuf> {
        self.guard.finish()
    }
}

#[derive(Default)]
struct Mounts {
    args: Vec<OsString>,
    /// A mount cannot be renamed or removed from inside.
    mounted: BTreeSet<PathBuf>,
    writable: Vec<PathBuf>,
}

impl Mounts {
    fn add(&mut self, kind: &str, path: &Path) {
        self.args.extend([kind.into(), path.into(), path.into()]);
        self.mounted.insert(path.to_path_buf());
    }

    fn read(&mut self, path: &Path) {
        // A program can look for its files from where a link to it leads.
        if let Ok(target) = fs::read_link(path) {
            self.args.extend(["--symlink".into(), target.into(), path.into()]);
        } else {
            self.add("--ro-bind-try", path);
        }
    }

    fn write(&mut self, path: &Path) {
        self.add("--bind", path);
        self.writable.push(path.to_path_buf());
    }

    fn keep(&mut self, path: &Path, all: bool) -> Result<()> {
        let Ok(found) = fs::symlink_metadata(path) else {
            return Ok(()); // a Guard sees to those that are made later
        };
        if found.is_symlink() {
            return Err(format!(
                "{} is a link, which cannot be kept as it is: use --clone",
                path.display()
            )
            .into());
        }
        // Else a folder on the way could be moved, and another put in its place.
        let root = self.writable.iter().rev().find(|root| path != **root && path.starts_with(root));
        if let Some(root) = root.cloned() {
            for folder in between(&root, path) {
                if !self.mounted.contains(&folder) {
                    self.add("--bind", &folder);
                }
            }
        }
        if all || !found.is_dir() {
            self.add("--ro-bind", path);
        } else if !self.mounted.contains(path) {
            self.add("--bind", path);
        }
        Ok(())
    }
}

/// The folders on the way from one to a path in it, without either.
fn between(root: &Path, path: &Path) -> Vec<PathBuf> {
    let inside = path.strip_prefix(root).ok().and_then(Path::parent).unwrap_or(Path::new(""));
    let mut folder = root.to_path_buf();
    let steps = inside.components().map(|part| {
        folder.push(part);
        folder.clone()
    });
    steps.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_climbs_out_of_the_root() {
        let between = |root: &str, path: &str| super::between(Path::new(root), Path::new(path));
        assert_eq!(between("/a/b", "/a/b/c/d/e"), [Path::new("/a/b/c"), Path::new("/a/b/c/d")]);
        for (root, path) in
            [("/a/b", "/a/b"), ("/a/b", "/a/b/c"), ("/a/b", "/a"), ("/a/b", "/x/y/z")]
        {
            assert!(between(root, path).is_empty(), "{root} {path}");
        }
    }
}

//! Linux: bubblewrap builds a file system of only what is allowed, and a network with
//! nothing in it but the links to fsb's proxy and to servers that were asked for.
use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::guard::Guard;
use super::link::Link;
use crate::backend::{Place, Run, SandboxBackend};
use crate::core::{Access, Policy, Result};

/// Where the sandbox has fsb itself, for its part inside.
const INSIDE: &str = "/fsb-inside";

pub struct Bubblewrap {
    guard: Guard,
    link: Link,
}

impl SandboxBackend for Bubblewrap {
    const HAS_ROOM: bool = true;

    fn open(policy: &Policy, run: &Run) -> Result<Self> {
        let ports = [&[run.proxy_port], &policy.network.servers[..]].concat();
        Ok(Self { guard: Guard::start(&policy.files)?, link: Link::start(run.id, ports)? })
    }

    fn env(&self) -> &[(&'static str, OsString)] {
        &[]
    }

    fn streams() -> Vec<PathBuf> {
        Vec::new() // an open file can be looked at, wherever it is
    }

    fn command(&self, _: &Policy, _: &Place, _: &[OsString]) -> Result<Command> {
        Err("on Linux the part of fsb inside starts each command".into())
    }

    fn room(&self, policy: &Policy, orders: RawFd) -> Result<Command> {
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

        // After the folders, or one of those could cover it. Read-only does not keep a program
        // from connecting, but it does from changing who else may.
        for path in &policy.sockets {
            mounts.add("--ro-bind", path);
        }

        let mut sandboxed = Command::new("bwrap");
        sandboxed.args([
            "--unshare-pid",
            "--unshare-net",
            "--unshare-ipc",
            "--unshare-cgroup-try",
            "--die-with-parent",
        ]);
        sandboxed.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]).args(mounts.args);
        sandboxed.arg("--ro-bind").arg(env::current_exe()?).arg(INSIDE);
        sandboxed.arg("--ro-bind").args([&self.link.folder, &self.link.folder]);
        // Or what is written elsewhere would just vanish.
        sandboxed.args(["--remount-ro", "/", "--", INSIDE]).arg(&self.link.folder);
        sandboxed.arg(orders.to_string()).args(self.link.ports.iter().map(u16::to_string));
        Ok(sandboxed)
    }

    fn finish(&mut self) -> Vec<String> {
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

//! What this Linux system can enforce.
use std::ffi::CString;
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::core::{Access, Capabilities, Policy, Support};

pub fn capabilities(policy: &Policy) -> Capabilities {
    Capabilities {
        isolation: isolation(),
        leftovers: Support::Full,     // they end with the PID namespace
        local_servers: Support::Full, // they are not in its network
        low_ports: Support::Missing(
            "on Linux, --local can only open ports from 1024: have the server listen on one".into(),
        ),
        other_sockets: Support::Limited(
            "a Unix socket in a folder that the sandbox can read can be connected to".into(),
        ),
        kept_files: kept_files(&policy.files),
        repository_place: repository_place(&policy.files),
    }
}

/// Whether bubblewrap works, and what to do if it does not.
fn isolation() -> Support {
    let trial = Command::new("bwrap")
        .args(["--unshare-pid", "--unshare-net", "--ro-bind", "/", "/", "--proc", "/proc", "true"])
        .output();
    match trial {
        Ok(output) if output.status.success() => Support::Full,
        Ok(output) => Support::Missing(format!(
            "bubblewrap does not work here: {}\nMany systems keep programs from making user \
             namespaces. On Ubuntu, an AppArmor profile for bwrap allows it that",
            String::from_utf8_lossy(&output.stderr).trim()
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Support::Missing("bubblewrap is needed: install the package called bubblewrap".into())
        }
        Err(error) => Support::Missing(format!("bwrap: {error}")),
    }
}

fn kept_files(files: &[Access]) -> Support {
    let missing = files.iter().filter_map(|access| match access {
        Access::Keep(path) | Access::KeepAll(path) => {
            fs::symlink_metadata(path).is_err().then(|| path.parent()).flatten()
        }
        _ => None,
    });
    let unwatched = match watch(missing) {
        Ok((_, unwatched)) => unwatched,
        Err(error) => return Support::Missing(format!("folders cannot be watched: {error}")),
    };
    match unwatched.first() {
        None => Support::Full,
        Some((folder, error)) => Support::Weaker(format!(
            "{} cannot be watched ({error}), so a file that the sandbox may not make there is \
             removed only when the run ends",
            folder.display()
        )),
    }
}

/// Watches folders for new files. Returns those that cannot be watched too, and why.
pub fn watch<'a>(
    folders: impl Iterator<Item = &'a Path>,
) -> io::Result<(File, Vec<(PathBuf, io::Error)>)> {
    // SAFETY: takes a plain value; the descriptor is owned from here on.
    let events = unsafe {
        let fd = libc::inotify_init1(libc::IN_CLOEXEC);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        File::from_raw_fd(fd)
    };
    let mut unwatched = Vec::new();
    for folder in folders {
        let path = CString::new(folder.as_os_str().as_bytes())?;
        let kinds = libc::IN_CREATE | libc::IN_MOVED_TO;
        // SAFETY: the path is a terminated string.
        if unsafe { libc::inotify_add_watch(events.as_raw_fd(), path.as_ptr(), kinds) } < 0 {
            let error = io::Error::last_os_error();
            // One that does not exist may not be made either, or has nothing to watch.
            if error.kind() != io::ErrorKind::NotFound {
                unwatched.push((folder.to_path_buf(), error));
            }
        }
    }
    Ok((events, unwatched))
}

fn repository_place(files: &[Access]) -> Support {
    let folder = files.iter().find_map(|access| match access {
        Access::KeepAll(path) if path.ends_with(".git") => {
            fs::symlink_metadata(path).is_err().then(|| path.parent()).flatten()
        }
        _ => None,
    });
    match folder {
        Some(folder) if can_be_opened_up(folder) => Support::Missing(format!(
            "{} is yours but not writable, so the sandbox could be the first to make a git \
             repository there: make it writable, or use --clone",
            folder.display()
        )),
        _ => Support::Full,
    }
}

/// Whether files cannot be made in a folder now, but its owner is free to change that, and
/// so is the sandbox.
pub fn can_be_opened_up(folder: &Path) -> bool {
    const WRITABLE: u32 = 0o300;
    // SAFETY: always succeeds.
    let user = unsafe { libc::geteuid() };
    user != 0
        && fs::metadata(folder)
            .is_ok_and(|found| found.uid() == user && found.mode() & WRITABLE != WRITABLE)
}

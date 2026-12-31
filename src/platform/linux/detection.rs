//! What this Linux system can enforce.
use std::collections::BTreeSet;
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
    let landlock = landlock_version();
    Capabilities {
        isolation: isolation(),
        leftovers: Support::Full, // they end with the PID namespace
        local_servers: if landlock >= 4 {
            Support::Full
        } else {
            Support::Missing(
                "this needs Landlock with network rules, which is in Linux 6.7 and later. \
                 Use --only-listed on an older one"
                    .into(),
            )
        },
        abstract_sockets: if landlock >= 6 {
            Support::Full
        } else {
            abstract_sockets(&reachable_sockets())
        },
        listed_and_local: Support::Missing(
            "--local does not go with --only-listed on Linux".into(),
        ),
        kept_files: kept_files(&policy.files),
        repository_place: repository_place(&policy.files),
    }
}

/// Whether bubblewrap works, and what to do if it does not.
fn isolation() -> Support {
    let trial = Command::new("bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "--proc", "/proc", "true"])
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

/// The version of Landlock, or less than 1 if there is none.
pub fn landlock_version() -> libc::c_long {
    const VERSION: libc::c_uint = 1;
    let none = std::ptr::null::<libc::c_void>();
    // SAFETY: with this flag the kernel only returns a number.
    unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, none, 0, VERSION) }
}

/// `reachable` are the sockets that lead out of a sandbox.
fn abstract_sockets(reachable: &[String]) -> Support {
    match reachable.first() {
        // Quoted, as any program can choose such a name.
        Some(name) => Support::Missing(format!(
            "the sandbox could reach your other programs, and so all that is yours, through a \
             socket without a file: {name:?}. Linux 6.12 and later can close those. On an \
             older one use --only-listed, or end that program"
        )),
        None => Support::Weaker(
            "before Linux 6.12, sockets without a file cannot be closed to the sandbox. None of \
             your programs has one now, but one that starts later could"
                .into(),
        ),
    }
}

/// The sockets without a file that belong to the user's programs or to the display.
fn reachable_sockets() -> Vec<String> {
    let table = fs::read_to_string("/proc/net/unix").unwrap_or_default();
    let own = own_sockets();
    let sockets = sockets_without_file(&table).into_iter();
    let leads_out = |(inode, name): &(u64, String)| {
        // The display can run as root, and still take orders from any program of the user's.
        own.contains(inode) || name.contains("X11-unix")
    };
    sockets.filter(leads_out).map(|(_, name)| name).collect()
}

/// The inode and name of each socket without a file that takes connections or messages.
fn sockets_without_file(table: &str) -> Vec<(u64, String)> {
    const LISTENS: u32 = 1 << 16;
    const DATAGRAM: &str = "0002";
    let socket = |line: &str| {
        let (fields, name) = line.split_once(" @")?;
        let fields: Vec<_> = fields.split_whitespace().collect();
        let [_, _, _, flags, kind, _, inode] = fields[..] else { return None };
        let listens = u32::from_str_radix(flags, 16).ok()? & LISTENS != 0;
        (listens || kind == DATAGRAM).then_some((inode.parse().ok()?, format!("@{name}")))
    };
    table.lines().skip(1).filter_map(socket).collect()
}

/// The inodes of the sockets that the user's programs have open: only of those can the
/// kernel's list be read.
fn own_sockets() -> BTreeSet<u64> {
    let folders = |path: PathBuf| fs::read_dir(path).into_iter().flatten().flatten();
    let files = folders("/proc".into()).flat_map(|process| folders(process.path().join("fd")));
    let inode = |file: fs::DirEntry| {
        let target = fs::read_link(file.path()).ok()?;
        target.to_str()?.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok()
    };
    files.filter_map(inode).collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_sockets_that_take_connections_or_messages() {
        let table = "Num       RefCount Protocol Flags    Type St Inode Path
0000000000000000: 00000002 00000000 00010000 0001 01 101 @/tmp/.X11-unix/X0
0000000000000000: 00000002 00000000 00010000 0001 01 102 /run/user/1000/bus
0000000000000000: 00000003 00000000 00000000 0001 03 103 @connected
0000000000000000: 00000003 00000000 00000000 0001 03 104
0000000000000000: 00000002 00000000 00000000 0002 01 105 @takes messages @all
";
        let expected = [(101, "@/tmp/.X11-unix/X0".into()), (105, "@takes messages @all".into())];
        assert_eq!(sockets_without_file(table), expected);
    }

    #[test]
    fn finds_a_socket_of_the_users_own() {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixListener};
        let name = format!("fsb-own-{}", std::process::id());
        let address = SocketAddr::from_abstract_name(&name).unwrap();
        assert!(!reachable_sockets().contains(&format!("@{name}")));
        let _listener = UnixListener::bind_addr(&address).unwrap();
        assert!(reachable_sockets().contains(&format!("@{name}")));
    }

    #[test]
    fn refuses_only_if_a_socket_leads_out() {
        assert!(matches!(abstract_sockets(&[]), Support::Weaker(_)));
        let Support::Missing(why) = abstract_sockets(&["@a\u{1b}b".into()]) else { panic!() };
        assert!(why.contains("--only-listed") && !why.contains('\u{1b}'), "{why}");
    }
}

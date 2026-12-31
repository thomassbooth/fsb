//! Closes the ports of servers on this machine, with Landlock.
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use crate::core::Result;
use crate::platform::landlock_version;

/// Holds this process, and all it starts, to a ruleset. It makes only system calls, so it
/// may be called between fork and exec.
pub fn restrict(ruleset: &OwnedFd) -> io::Result<()> {
    // SAFETY: both calls take plain values.
    unsafe {
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            || libc::syscall(libc::SYS_landlock_restrict_self, ruleset.as_raw_fd(), 0) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// A Landlock ruleset that lets TCP connect to all ports but the closed ones.
pub fn open_ports(closed: &[u16]) -> Result<OwnedFd> {
    const CONNECT_TCP: u64 = 1 << 1;
    const NET_PORT: libc::c_int = 2;
    const ABSTRACT_SOCKETS: u64 = 1;
    #[repr(C)]
    struct Ruleset {
        files: u64,
        net: u64,
        scoped: u64,
    }
    #[repr(C)]
    struct Port {
        access: u64,
        port: u64,
    }
    let version = landlock_version();
    // SAFETY: the structs are laid out as the kernel's, and it copies them.
    unsafe {
        // Before version 6 there is no closing sockets without a file: see abstract_sockets
        // in detection.rs. Before version 4 the kernel refuses this.
        let scoped = if version >= 6 { ABSTRACT_SOCKETS } else { 0 };
        let size = if version >= 6 { 24 } else { 16 };
        let ruleset = Ruleset { files: 0, net: CONNECT_TCP, scoped };
        let fd = libc::syscall(libc::SYS_landlock_create_ruleset, &ruleset, size, 0);
        if fd < 0 {
            return Err(io::Error::last_os_error().into());
        }
        let fd = OwnedFd::from_raw_fd(fd as i32);
        for port in (0..=u16::MAX).filter(|port| !closed.contains(port)) {
            let rule = Port { access: CONNECT_TCP, port: port.into() };
            if libc::syscall(libc::SYS_landlock_add_rule, fd.as_raw_fd(), NET_PORT, &rule, 0) != 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        Ok(fd)
    }
}

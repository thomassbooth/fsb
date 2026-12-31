//! Closes the ports of servers on this machine, with Landlock.
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use crate::core::Result;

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
    const VERSION: libc::c_uint = 1;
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
    // SAFETY: the structs are laid out as the kernel's, and it copies them.
    unsafe {
        let version = libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<Ruleset>(),
            0,
            VERSION,
        );
        if version < 4 {
            return Err(
                "this needs Landlock with network rules, which is in Linux 6.7 and later. \
                Use --only-listed on an older one"
                    .into(),
            );
        }
        // Sockets without a file, such as a desktop's, can be kept away since version 6.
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

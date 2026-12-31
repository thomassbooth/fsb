//! Linux: bubblewrap builds a file system of only what is allowed, and Landlock closes
//! the ports of servers on this machine.
use std::collections::BTreeSet;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use super::Doors;
use crate::Result;
use crate::policy::{Access, LocalServers, Network, Policy};

const READABLE: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib32",
    "/lib64",
    "/nix/store",
    "/nix/var/nix/profiles",
    "/home/linuxbrew/.linuxbrew",
    "/run/current-system",
    "/run/systemd/resolve",
];

/// What common tools read in /etc. The rest tells how this machine is set up.
const READABLE_IN_ETC: &[&str] = &[
    "alternatives",
    "bash.bashrc",
    "ca-certificates",
    "crypto-policies",
    "debian_version",
    "fonts",
    "gai.conf",
    "gitconfig",
    "group",
    "host.conf",
    "hosts",
    "inputrc",
    "java",
    "ld.so.cache",
    "ld.so.conf",
    "ld.so.conf.d",
    "localtime",
    "lsb-release",
    "mime.types",
    "nsswitch.conf",
    "os-release",
    "passwd",
    "perl",
    "pip.conf",
    "pki/ca-trust",
    "pki/tls/cert.pem",
    "pki/tls/certs",
    "pki/tls/openssl.cnf",
    "profile",
    "profile.d",
    "protocols",
    "resolv.conf",
    "services",
    "shells",
    "ssl/cert.pem",
    "ssl/certs",
    "ssl/openssl.cnf",
    "static", // where NixOS has its settings
    "terminfo",
    "timezone",
];

/// Settings of tools that have their version in the name, such as java-21-openjdk.
const READABLE_IN_ETC_BY_START: &[&str] = &["java-", "python3"];

/// Toolchains in the home folder. `.cargo` itself is left out: it holds credentials.
const READABLE_IN_HOME: &[&str] =
    &[".cargo/bin", ".rustup", ".nvm/versions", ".nix-profile", ".local/state/nix/profiles"];

/// Where the sandbox has the program that leads to fsb's proxy.
const LINK: &str = "/fsb-link";

pub fn cache_dir(home: &Path) -> PathBuf {
    home.join(".cache/fsb")
}

pub const SHELL: &str = "/bin/sh";

/// The system's tools and libraries, and toolchains.
pub fn system(home: &Path, path: &OsStr, program: &Path) -> Vec<PathBuf> {
    let etc = Path::new("/etc");
    let by_start = fs::read_dir(etc).into_iter().flatten().flatten().filter(|entry| {
        let name = entry.file_name();
        READABLE_IN_ETC_BY_START.iter().any(|start| name.as_bytes().starts_with(start.as_bytes()))
    });
    let mut system: Vec<_> = READABLE.iter().map(PathBuf::from).collect();
    system.extend(READABLE_IN_ETC.iter().map(|name| etc.join(name)));
    system.extend(by_start.map(|entry| entry.path()));
    system.extend(READABLE_IN_HOME.iter().map(|path| home.join(path)));
    // What is run or on the PATH is a tool. The rest of /opt is other apps.
    let tools = env::split_paths(path).chain([program.to_path_buf()]);
    let tools = tools.flat_map(|tool| [tool.canonicalize().ok(), Some(tool)]).flatten();
    let opt: BTreeSet<_> = tools.filter_map(|tool| app_in_opt(&tool)).collect();
    system.extend(opt);
    system
}

/// The app in /opt that a path is part of.
fn app_in_opt(path: &Path) -> Option<PathBuf> {
    match path.strip_prefix("/opt").ok()?.components().next()? {
        Component::Normal(app) => Some(Path::new("/opt").join(app)),
        _ => None,
    }
}

pub fn prepare(_: &Path) -> Result<Vec<(&'static str, OsString)>> {
    Ok(Vec::new()) // the certificates in /etc can be read
}

pub fn tool_env(_: &OsStr) -> Vec<(&'static str, OsString)> {
    Vec::new()
}

/// Says why a policy cannot be enforced here, or what to do if bubblewrap does not work.
pub fn check(policy: &Policy) -> Result<()> {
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

pub fn command(policy: &Policy, doors: &Doors, command: &[OsString]) -> Result<Command> {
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
    sandboxed.args(["--unshare-pid", "--unshare-ipc", "--unshare-cgroup-try", "--die-with-parent"]);
    sandboxed.args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"]).args(mounts.args);
    let read_only = ["--remount-ro", "/"]; // or what is written elsewhere would just vanish
    match &policy.network {
        Network::Open { closed } => {
            let ports = open_ports(closed)?;
            // SAFETY: only async-signal-safe calls between fork and exec.
            unsafe {
                sandboxed.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                        || libc::syscall(libc::SYS_landlock_restrict_self, ports.as_raw_fd(), 0)
                            != 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            sandboxed.args(read_only).arg("--");
        }
        Network::Listed { .. } => {
            let (Some(port), Some(socket)) = (doors.proxy_port, doors.proxy_socket) else {
                return Err("no way to the proxy".into());
            };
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

/// A Landlock ruleset that lets TCP connect to all ports but the closed ones.
fn open_ports(closed: &[u16]) -> Result<OwnedFd> {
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

/// The ports that programs on this machine listen on.
pub fn busy_ports() -> io::Result<Vec<u16>> {
    let mut ports = listening(&fs::read_to_string("/proc/net/tcp")?);
    // There is no such file without IPv6.
    ports.extend(listening(&fs::read_to_string("/proc/net/tcp6").unwrap_or_default()));
    ports.sort_unstable();
    ports.dedup();
    Ok(ports)
}

fn listening(table: &str) -> Vec<u16> {
    const LISTEN: &str = "0A";
    let port = |line: &str| {
        let fields: Vec<_> = line.split_whitespace().collect();
        let port = fields.get(1)?.rsplit(':').next()?;
        (fields.get(3) == Some(&LISTEN)).then(|| u16::from_str_radix(port, 16).ok()).flatten()
    };
    table.lines().skip(1).filter_map(port).collect()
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

    #[test]
    fn opens_one_app_in_opt_and_never_all_of_it() {
        let app = |path: &str| app_in_opt(Path::new(path));
        for path in ["/opt/node", "/opt/node/bin", "/opt//node/"] {
            assert_eq!(app(path), Some("/opt/node".into()), "{path}");
        }
        for path in ["/opt", "/opt/", "/opt/..", "/opt/../root", "/usr/opt/x", "opt/x", "/optional"]
        {
            assert_eq!(app(path), None, "{path}");
        }
    }

    #[test]
    fn finds_the_ports_in_use() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue
   0: 0100007F:1538 00000000:0000 0A 00000000:00000000
   1: 0100007F:C350 0100007F:1538 01 00000000:00000000
";
        assert_eq!(listening(table), [5432]);
    }
}

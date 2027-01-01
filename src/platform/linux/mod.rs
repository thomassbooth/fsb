//! What a Linux system has, and where.
use std::collections::BTreeSet;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

pub mod detection;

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
    "profiles", // of users with Nix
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

pub const SHELL: &str = "/bin/sh";

pub fn cache_dir(home: &Path) -> PathBuf {
    home.join(".cache/fsb")
}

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

pub fn tool_env(_: &OsStr) -> Vec<(&'static str, OsString)> {
    Vec::new()
}

/// The ports that programs on this machine listen on, without those below 1024: in a
/// sandbox's own network only root could listen on them, so none can lead to one.
pub fn busy_ports() -> io::Result<Vec<u16>> {
    let mut ports = listening(&fs::read_to_string("/proc/net/tcp")?);
    // There is no such file without IPv6.
    ports.extend(listening(&fs::read_to_string("/proc/net/tcp6").unwrap_or_default()));
    ports.retain(|port| *port >= 1024);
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

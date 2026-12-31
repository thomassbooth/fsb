//! macOS: a Seatbelt profile, which the kernel applies to a process and all it starts.
use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt::Write;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::Doors;
use crate::Result;
use crate::policy::{Access, LocalServers, Network, Policy};

/// Tools and libraries. Homebrew is listed by part because its `var` holds databases.
const READABLE: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/System",
    "/Library/Apple",
    "/Library/Developer",
    "/private/var/db/xcode_select_link",
    "/private/var/select",
    "/nix/store",
    "/private/var/run/current-system",
    "/nix/var/nix/profiles",
    "/opt/homebrew/bin",
    "/opt/homebrew/sbin",
    "/opt/homebrew/Cellar",
    "/opt/homebrew/Caskroom",
    "/opt/homebrew/opt",
    "/opt/homebrew/lib",
    "/opt/homebrew/libexec",
    "/opt/homebrew/share",
    "/opt/homebrew/include",
    "/opt/homebrew/etc/ca-certificates",
    "/opt/homebrew/etc/gitconfig",
];

/// What common tools read in /etc. The rest tells how this machine is set up. Files that
/// may be missing are here too: git, for one, stops if it may not look for its settings.
const READABLE_IN_ETC: &[&str] = &[
    "bash.bashrc",
    "bashrc",
    "bashrc_Apple_Terminal",
    "gitconfig",
    "group",
    "hosts",
    "localtime",
    "man.conf",
    "manpaths",
    "manpaths.d",
    "passwd",
    "paths",
    "paths.d",
    "profile",
    "profile.d",
    "protocols",
    "resolv.conf",
    "services",
    "shells",
    "ssl",
    "static", // where nix-darwin's settings are
    "terminfo",
    "zprofile",
    "zsh",
    "zshenv",
    "zshrc",
    "zshrc_Apple_Terminal",
];

/// Toolchains in the home folder. `.cargo` itself is left out: it holds credentials.
const READABLE_IN_HOME: &[&str] =
    &[".cargo/bin", ".rustup", ".nix-profile", ".local/state/nix/profiles"];

/// Homebrew is in /usr/local on Intel, where its `var` and `etc` are the user's own too.
const HOMEBREW_ON_INTEL: &str = r##"(deny file-read* (subpath "/usr/local/var") (subpath "/usr/local/etc"))
(allow file-read* (subpath "/usr/local/etc/ca-certificates") (literal "/usr/local/etc/gitconfig"))
(allow file-read* (regex #"^/usr/local/etc/openssl@[0-9.]+(/|$)"))
(allow file-read-metadata (literal "/usr/local/etc"))
"##;

/// Where the chosen Xcode or command line tools are. An Xcode can have any name.
fn developer_folder() -> Option<PathBuf> {
    fs::canonicalize("/var/db/xcode_select_link").ok()
}

/// The app that a developer folder is in, as its tools use more of it.
fn bundle(folder: PathBuf) -> PathBuf {
    let app = folder.ancestors().find(|path| path.extension().is_some_and(|e| e == "app"));
    app.map_or(folder.clone(), Path::to_path_buf)
}

fn quote(path: &Path) -> String {
    let text = path.to_str().expect("paths are checked to be UTF-8");
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn cache_dir(home: &Path) -> PathBuf {
    home.join("Library/Caches/fsb")
}

pub const SHELL: &str = "/bin/zsh";

/// The system's tools and libraries, and toolchains.
pub fn system(home: &Path, _: &OsStr, _: &Path) -> Vec<PathBuf> {
    let system = READABLE.iter().map(PathBuf::from).chain(developer_folder().map(bundle));
    let etc = READABLE_IN_ETC.iter().map(|name| Path::new("/private/etc").join(name));
    system.chain(etc).chain(READABLE_IN_HOME.iter().map(|path| home.join(path))).collect()
}

pub fn check(_: &Policy) -> Result<()> {
    Ok(()) // Seatbelt is part of macOS
}

pub fn command(policy: &Policy, doors: &Doors, command: &[OsString]) -> Result<Command> {
    let mut sandboxed = Command::new("/usr/bin/sandbox-exec");
    sandboxed.arg("-p").arg(profile(policy, doors)?).arg("--").args(command);
    Ok(sandboxed)
}

fn profile(policy: &Policy, doors: &Doors) -> Result<String> {
    // File watching shows only what may be read: macOS checks each folder that is watched.
    let mut out = String::from(
        r##"(version 1)
(deny default)
(import "system.sb")
(allow process-fork)
(allow process-exec)
(allow sysctl-read)
(allow process-info* (target same-sandbox))
(allow signal (target same-sandbox))
(allow mach-lookup (global-name "com.apple.trustd.agent") (global-name "com.apple.FSEvents"))
(allow file-read-metadata (literal "/tmp") (literal "/var") (literal "/etc") (literal "/run"))
(allow file-read* (literal "/") (literal "/dev"))
(allow file-read* (regex #"^/opt/homebrew/etc/openssl@[0-9.]+(/|$)"))
(allow file-read* file-write* file-ioctl (literal "/dev/tty"))
"##,
    );
    add_files(&mut out, policy.system.iter().cloned().map(Access::Read));
    out.push_str(HOMEBREW_ON_INTEL);
    add_files(&mut out, policy.files.iter().cloned());
    for path in &doors.streams {
        writeln!(out, "(allow file-read-metadata (literal {}))", quote(path)).unwrap();
    }
    if let Some(path) = doors.terminal {
        writeln!(out, "(allow file-read* file-write* file-ioctl (literal {}))", quote(path))
            .unwrap();
    }
    add_network(&mut out, &policy.network, doors)?;
    Ok(out)
}

fn add_files(out: &mut String, files: impl Iterator<Item = Access>) {
    for access in files {
        let (rule, path) = match &access {
            Access::Read(path) => ("allow file-read* (subpath", path),
            Access::Write(path) => ("allow file-read* file-write* (subpath", path),
            Access::Keep(path) => ("deny file-write* (literal", path),
            Access::KeepAll(path) => ("deny file-write* (subpath", path),
        };
        writeln!(out, "({rule} {}))", quote(path)).unwrap();
        if matches!(access, Access::Read(_) | Access::Write(_)) {
            show_parents(out, path);
        }
    }
}

fn add_network(out: &mut String, network: &Network, doors: &Doors) -> Result<()> {
    match network {
        Network::Open { closed } => {
            out.push_str(
                r#"(allow network-outbound (remote ip) (literal "/private/var/run/mDNSResponder"))
(allow network-bind network-inbound (local ip))
"#,
            );
            for port in closed {
                // On any machine: with more than one port, rules for "localhost" let
                // some connections to this one through.
                writeln!(out, "(deny network-outbound (remote ip \"*:{port}\"))").unwrap();
            }
        }
        Network::Listed { local_servers, .. } => {
            let proxy = doors.proxy_port.ok_or("no way to the proxy")?;
            out.push_str("(allow network-bind network-inbound (local ip \"localhost:*\"))\n");
            let ports = match local_servers {
                LocalServers::All => vec!["*".into()],
                LocalServers::Only(ports) => {
                    ports.iter().chain([&proxy]).map(u16::to_string).collect()
                }
            };
            for port in ports {
                writeln!(out, "(allow network-outbound (remote ip \"localhost:{port}\"))").unwrap();
            }
        }
    }
    Ok(())
}

/// Resolving a path needs metadata, but not contents, of each folder above it.
fn show_parents(out: &mut String, path: &Path) {
    for parent in path.ancestors().skip(1) {
        writeln!(out, "(allow file-read-metadata (literal {}))", quote(parent)).unwrap();
    }
}

const CERTIFICATES: &str = "certificates.pem";

/// Puts the public root certificates in a sandbox's folder, as the keychains are out of
/// reach. They come from macOS's own list: /etc/ssl/cert.pem lacks some that it trusts.
/// Only for before the sandbox starts, which could put a link in the file's place.
/// Returns the variables that say where they are.
pub fn prepare(dir: &Path) -> Result<Vec<(&'static str, OsString)>> {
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

/// Puts Apple's real tools ahead of the stubs in /usr/bin. The stubs share a cache
/// outside the sandbox and print an error on each run when they cannot write it.
pub fn tool_env(path: &OsStr) -> Vec<(&'static str, OsString)> {
    let root =
        developer_folder().unwrap_or_else(|| PathBuf::from("/Library/Developer/CommandLineTools"));
    let sdk = ["SDKs/MacOSX.sdk", "Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk"]
        .map(|path| root.join(path))
        .into_iter()
        .find(|path| path.is_dir());
    let Some(sdk) = sdk else {
        return Vec::new();
    };
    let tools = [root.join("usr/bin"), root.join("Toolchains/XcodeDefault.xctoolchain/usr/bin")];
    let mut entries: Vec<PathBuf> = env::split_paths(path).collect();
    let at = entries.iter().position(|p| p == Path::new("/usr/bin")).unwrap_or(entries.len());
    entries.splice(at..at, tools.into_iter().filter(|p| p.is_dir()));
    match env::join_paths(entries) {
        Ok(path) => vec![("PATH", path), ("SDKROOT", sdk.into())],
        Err(_) => Vec::new(),
    }
}

/// The ports that programs on this machine listen on.
pub fn busy_ports() -> io::Result<Vec<u16>> {
    let output = Command::new("/usr/sbin/netstat").args(["-an", "-p", "tcp"]).output()?;
    if !output.status.success() {
        return Err(io::Error::other("netstat failed"));
    }
    Ok(listening(&String::from_utf8_lossy(&output.stdout)))
}

fn listening(netstat: &str) -> Vec<u16> {
    let port = |line: &str| {
        let fields: Vec<_> = line.split_whitespace().collect();
        let listens = fields.last() == Some(&"LISTEN");
        listens.then(|| fields.get(3)?.rsplit('.').next()?.parse().ok()).flatten()
    };
    let mut ports: Vec<u16> = netstat.lines().filter_map(port).collect();
    ports.sort_unstable();
    ports.dedup();
    ports
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_ports_in_use() {
        let netstat = "Active Internet connections (including servers)
Proto Recv-Q Send-Q  Local Address          Foreign Address        (state)
tcp4       0      0  192.168.1.2.50000      1.2.3.4.443            ESTABLISHED
tcp4       0      0  127.0.0.1.5432         *.*                    LISTEN
tcp6       0      0  ::1.8080               *.*                    LISTEN
tcp46      0      0  *.5432                 *.*                    LISTEN
";
        assert_eq!(listening(netstat), [5432, 8080]);
    }
}

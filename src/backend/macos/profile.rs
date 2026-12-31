//! Writes a policy as a Seatbelt profile.
use std::fmt::Write;
use std::path::{Path, PathBuf};

use crate::core::{Access, LocalServers, Network, Policy, Result};

/// Homebrew is in /usr/local on Intel, where its `var` and `etc` are the user's own too.
const HOMEBREW_ON_INTEL: &str = r##"(deny file-read* (subpath "/usr/local/var") (subpath "/usr/local/etc"))
(allow file-read* (subpath "/usr/local/etc/ca-certificates") (literal "/usr/local/etc/gitconfig"))
(allow file-read* (regex #"^/usr/local/etc/openssl@[0-9.]+(/|$)"))
(allow file-read-metadata (literal "/usr/local/etc"))
"##;

/// `streams` are the files that standard streams go to: whether they are there and how
/// large they are can be seen, not what is in them.
pub fn profile(
    policy: &Policy,
    terminal: Option<&Path>,
    streams: &[PathBuf],
    proxy_port: Option<u16>,
) -> Result<String> {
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
    for path in streams {
        writeln!(out, "(allow file-read-metadata (literal {}))", quote(path)).unwrap();
    }
    if let Some(path) = terminal {
        writeln!(out, "(allow file-read* file-write* file-ioctl (literal {}))", quote(path))
            .unwrap();
    }
    add_network(&mut out, &policy.network, proxy_port)?;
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

fn add_network(out: &mut String, network: &Network, proxy_port: Option<u16>) -> Result<()> {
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
            let proxy = proxy_port.ok_or("no way to the proxy")?;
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

fn quote(path: &Path) -> String {
    let text = path.to_str().expect("paths are checked to be UTF-8");
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

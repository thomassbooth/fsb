//! What macOS has, and where.
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

pub mod detection;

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
    "profiles", // of users with Nix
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

pub const SHELL: &str = "/bin/zsh";

pub fn cache_dir(home: &Path) -> PathBuf {
    home.join("Library/Caches/fsb")
}

/// The system's tools and libraries, and toolchains.
pub fn system(home: &Path, _: &OsStr, _: &Path) -> Vec<PathBuf> {
    let system = READABLE.iter().map(PathBuf::from).chain(developer_folder().map(bundle));
    let etc = READABLE_IN_ETC.iter().map(|name| Path::new("/private/etc").join(name));
    system.chain(etc).chain(READABLE_IN_HOME.iter().map(|path| home.join(path))).collect()
}

/// Where the chosen Xcode or command line tools are. An Xcode can have any name.
fn developer_folder() -> Option<PathBuf> {
    fs::canonicalize("/var/db/xcode_select_link").ok()
}

/// The app that a developer folder is in, as its tools use more of it.
fn bundle(folder: PathBuf) -> PathBuf {
    let app = folder.ancestors().find(|path| path.extension().is_some_and(|e| e == "app"));
    app.map_or(folder.clone(), Path::to_path_buf)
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

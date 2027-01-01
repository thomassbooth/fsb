//! What was asked for, what is true, and what a run may do.
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

/// What the user asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub clone: bool,
    pub only_listed: bool,
    pub dry_run: bool,
    pub help: bool,
    pub local_servers: LocalServers,
    /// Domains to allow beside the usual ones.
    pub domains: Vec<String>,
    pub reads: Vec<PathBuf>,
    pub env: Vec<String>,
    /// Empty for a terminal.
    pub command: Vec<OsString>,
}

/// What is true of this machine and project. Found by looking, without judging.
#[derive(Default)]
pub struct Facts {
    pub home: PathBuf,
    /// Where fsb was started.
    pub start: PathBuf,
    /// The repository that is in, if it is in one.
    pub git: Option<Git>,
    /// What the command's name leads to on the PATH, or the shell.
    pub program: PathBuf,
    /// What must be readable to run that, if it is not one of the system's.
    pub installed: Vec<PathBuf>,
    /// The system's tools and libraries.
    pub system: Vec<PathBuf>,
    /// The paths of `Options::reads`, with links followed.
    pub reads: Vec<PathBuf>,
    pub rustup: Option<PathBuf>,
    pub shell: PathBuf,
    pub env: BTreeMap<OsString, OsString>,
    /// Variables that the system's tools need.
    pub tool_env: Vec<(&'static str, OsString)>,
    /// Ports of the servers that already run on this machine.
    pub busy_ports: Vec<u16>,
}

#[derive(Default)]
pub struct Git {
    /// The top folder of the repository, or of the worktree.
    pub root: PathBuf,
    pub dir: PathBuf,
    /// Differs from `dir` in a worktree.
    pub common_dir: PathBuf,
    /// What git's config leads to, such as files that it includes, hooks and programs, and
    /// the links on the way. Wherever they are, and also if they do not exist yet.
    pub leads: Vec<PathBuf>,
    /// The commit that is checked out, if there is one yet.
    pub head: Option<String>,
    /// The folder in the repository where fsb was started, if that commit has it.
    pub start_in_head: Option<PathBuf>,
    pub author_name: Option<String>,
    pub author_email: Option<String>,
}

/// All that a run may do. What is not in here is denied.
#[derive(Debug)]
pub struct Policy {
    pub command: Vec<OsString>,
    pub start: PathBuf,
    pub workspace: Workspace,
    /// The project's own home folder, not yours.
    pub home: PathBuf,
    /// What the user wants in each such home. It is out of the sandbox's reach.
    pub setup: PathBuf,
    /// What fsb remembers of the home, also out of reach.
    pub state: PathBuf,
    pub temp: PathBuf,
    /// The system's tools and libraries, which can be read where they exist.
    pub system: Vec<PathBuf>,
    /// Where two are about one path, the later counts.
    pub files: Vec<Access>,
    pub network: Network,
    pub env: BTreeMap<OsString, OsString>,
    /// What the user should know: where this allows more than they may expect.
    pub notes: Vec<String>,
}

#[cfg(test)]
impl Policy {
    /// One that is about no project, for tests of a network or files.
    pub fn example(network: Network, files: Vec<Access>) -> Self {
        Self {
            command: vec!["true".into()],
            start: "/app".into(),
            workspace: Workspace::Live { root: "/app".into() },
            home: "/home".into(),
            setup: "/setup".into(),
            state: "/state".into(),
            temp: "/tmp".into(),
            system: Vec::new(),
            files,
            network,
            env: BTreeMap::new(),
            notes: Vec::new(),
        }
    }
}

/// Where the command works.
#[derive(Clone, Debug, PartialEq)]
pub enum Workspace {
    /// The user's own folder.
    Live { root: PathBuf },
    /// A clone of a repository, whose new commits come back as a branch.
    Clone { repo: PathBuf, base: String, root: PathBuf },
    /// An empty folder, as there is no repository to clone.
    Empty { root: PathBuf },
}

impl Workspace {
    pub fn root(&self) -> &Path {
        match self {
            Self::Live { root } | Self::Clone { root, .. } | Self::Empty { root } => root,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Access {
    Read(PathBuf),
    Write(PathBuf),
    /// No changes to this very file or folder: what is in a folder is not meant.
    Keep(PathBuf),
    /// No changes to this or to anything in it, also if it does not exist yet.
    KeepAll(PathBuf),
}

/// Whether the sandbox can change a path, or make it.
pub fn writable(files: &[Access], path: &Path) -> bool {
    files.iter().fold(false, |can, access| match access {
        Access::Write(folder) if path.starts_with(folder) => true,
        Access::Keep(kept) if path == kept => false,
        Access::KeepAll(kept) if path.starts_with(kept) => false,
        _ => can,
    })
}

/// Whether the sandbox can change what is in a path, also if it cannot change the path itself.
pub fn open(files: &[Access], path: &Path) -> bool {
    files.iter().fold(false, |can, access| match access {
        Access::Write(folder) if path.starts_with(folder) => true,
        Access::KeepAll(kept) if path.starts_with(kept) => false,
        _ => can,
    })
}

/// What can be reached. All of it is through fsb: there is no direct way out.
#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    pub sites: Sites,
    /// Ports of this machine's servers that are open to the sandbox.
    pub servers: Vec<u16>,
    /// Those of the others that run now, for a system where all have to be named.
    pub closed: Vec<u16>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Sites {
    /// Any public address, on any port.
    Public,
    /// Only HTTPS to these domains.
    Listed(Vec<String>),
}

/// The servers on this machine that were asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum LocalServers {
    Only(Vec<u16>),
    /// All that run when fsb starts.
    All,
}

impl Default for LocalServers {
    fn default() -> Self {
        Self::Only(Vec::new())
    }
}

impl fmt::Display for Policy {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mut line = |name: &str, value: &dyn fmt::Display| writeln!(f, "{name:<9} {value}");
        let command: Vec<_> = self.command.iter().map(|word| word.to_string_lossy()).collect();
        line("command", &command.join(" "))?;
        line("start", &self.start.display())?;
        line("home", &self.home.display())?;
        line("setup", &format_args!("{}, copied to the home", self.setup.display()))?;
        for path in &self.system {
            line("system", &path.display())?;
        }
        for access in &self.files {
            match access {
                Access::Read(path) => line("read", &path.display())?,
                Access::Write(path) => line("write", &path.display())?,
                Access::Keep(path) => line("keep", &format_args!("{} itself", path.display()))?,
                Access::KeepAll(path) => line("keep", &path.display())?,
            }
        }
        match &self.network.sites {
            Sites::Public => line("network", &"any public address, through fsb's proxy")?,
            Sites::Listed(domains) => {
                for domain in domains {
                    line("network", &format_args!("{domain}, through fsb's proxy"))?;
                }
            }
        }
        for port in &self.network.servers {
            line("network", &format_args!("port {port} of this machine"))?;
        }
        // Only the names: a value can be a secret, and this is made to be shown.
        for name in self.env.keys() {
            line("env", &name.to_string_lossy())?;
        }
        for note in &self.notes {
            line("note", note)?;
        }
        Ok(())
    }
}

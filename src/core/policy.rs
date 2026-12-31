//! What was asked for, what is true, and what a run may do.
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use super::Login;

/// What the user asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub agent: Option<String>,
    pub clone: bool,
    pub only_listed: bool,
    pub dry_run: bool,
    pub local_servers: LocalServers,
    /// Domains to allow beside the usual ones.
    pub domains: Vec<String>,
    pub reads: Vec<PathBuf>,
    pub env: Vec<String>,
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
    /// What the command's name leads to on the PATH.
    pub program: PathBuf,
    /// What must be readable to run that, if it is not one of the system's.
    pub installed: Vec<PathBuf>,
    /// The system's tools and libraries.
    pub system: Vec<PathBuf>,
    /// The paths of `Options::reads`, with links followed.
    pub reads: Vec<PathBuf>,
    pub rustup: Option<PathBuf>,
    pub shell: &'static str,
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
    /// Where hooks are if the repository says so itself.
    pub hooks: Option<PathBuf>,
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
    /// The agent's home folder, not yours.
    pub home: PathBuf,
    /// What fsb puts in that home. None if it goes with the run.
    pub agent: Option<AgentFiles>,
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

/// Folders that fill an agent's home. They are out of the agent's own reach.
#[derive(Debug, PartialEq)]
pub struct AgentFiles {
    /// What the user wants in each home of the agent.
    pub setup: PathBuf,
    /// What fsb remembers of this home.
    pub state: PathBuf,
    /// Has the login that all homes of the agent share.
    pub shared: PathBuf,
    /// None if fsb does not know where the agent keeps it.
    pub login: Option<Login>,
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
            agent: None,
            temp: "/tmp".into(),
            system: Vec::new(),
            files,
            network,
            env: BTreeMap::new(),
            notes: Vec::new(),
        }
    }
}

/// Where the agent works.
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

#[derive(Debug, PartialEq)]
pub enum Network {
    /// Any address, but not on these ports: programs on this machine listen on them.
    Open { closed: Vec<u16> },
    /// Only HTTPS to these domains, and this machine's servers if they are allowed.
    Listed { domains: Vec<String>, local_servers: LocalServers },
}

/// The servers on this machine that it may connect to.
#[derive(Clone, Debug, PartialEq)]
pub enum LocalServers {
    Only(Vec<u16>),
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
        if let Some(agent) = &self.agent {
            line("setup", &format_args!("{}, copied to the home", agent.setup.display()))?;
            if agent.login.is_some() {
                let shared = agent.shared.display();
                line("login", &format_args!("{shared}, shared with the agent's other projects"))?;
            }
        }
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
        match &self.network {
            Network::Open { closed } => {
                line("network", &"any address")?;
                for port in closed {
                    line("closed", &format_args!("port {port}"))?;
                }
            }
            Network::Listed { domains, local_servers } => {
                for domain in domains {
                    line("network", domain)?;
                }
                match local_servers {
                    LocalServers::All => line("network", &"all servers on this machine")?,
                    LocalServers::Only(ports) => {
                        for port in ports {
                            line("network", &format_args!("port {port} of this machine"))?;
                        }
                    }
                }
            }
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

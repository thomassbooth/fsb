//! What was asked for, what is true, and what a run may do.
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

/// Where the user's own options are, in their home.
pub const OPTIONS_FILE: &str = ".fsb/options";

/// What the user asked for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub clone: bool,
    pub only_listed: bool,
    pub own_terminal: bool,
    pub dry_run: bool,
    pub help: bool,
    pub version: bool,
    /// What others can join the run by.
    pub name: Option<String>,
    /// The run in which the command is to start, instead of in one of its own.
    pub join: Option<String>,
    pub local_servers: LocalServers,
    /// Domains to allow beside the usual ones.
    pub domains: Vec<String>,
    pub reads: Vec<PathBuf>,
    pub sockets: Vec<PathBuf>,
    pub env: Vec<String>,
    /// What the environment can add, by the user's file.
    pub may: May,
    pub environment: Environment,
    /// Empty for a terminal.
    pub command: Vec<OsString>,
}

impl Options {
    /// Whether any of them decides what a run may do. The others are about one command.
    pub fn chooses(&self) -> bool {
        let others = Self {
            own_terminal: self.own_terminal,
            dry_run: self.dry_run,
            name: self.name.clone(),
            join: self.join.clone(),
            command: self.command.clone(),
            ..Default::default()
        };
        *self != others
    }
}

/// What allows more, and can still be added by the environment.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct May {
    /// Folders with sockets, as the file names them. A link in one is not followed, so a
    /// folder that is swapped for a link allows nothing.
    pub sockets: Vec<PathBuf>,
    /// Names of variables.
    pub env: Vec<String>,
}

/// What the environment added.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Environment {
    /// Apart from the user's own, as these have to be in a folder of `May::sockets`.
    pub sockets: Vec<PathBuf>,
    /// Each option as it was given, to show.
    pub lines: Vec<String>,
}

/// What is true of this machine and project. Found by looking, without judging.
#[derive(Default)]
pub struct Facts {
    pub home: PathBuf,
    /// Where fsb was started.
    pub start: PathBuf,
    /// The repository that is in, if it is in one.
    pub git: Option<Git>,
    /// Why what git would take for one is not.
    pub doubt: Option<String>,
    /// What the command's name leads to on the PATH, or the shell.
    pub program: PathBuf,
    /// What must be readable to run that, if it is not one of the system's.
    pub installed: Vec<PathBuf>,
    /// The system's tools and libraries.
    pub system: Vec<PathBuf>,
    /// The paths of `Options::reads`, with links followed.
    pub reads: Vec<PathBuf>,
    /// The sockets of `Options::sockets`.
    pub sockets: Vec<Followed>,
    /// Those of `Environment::sockets`.
    pub environment_sockets: Vec<Followed>,
    /// Where the user's options are, or would be.
    pub options: Followed,
    /// Where the sockets are on which runs let others join, with links followed.
    pub runs: PathBuf,
    pub rustup: Option<PathBuf>,
    pub shell: PathBuf,
    pub env: BTreeMap<OsString, OsString>,
    /// Variables that the system's tools need.
    pub tool_env: Vec<(&'static str, OsString)>,
    /// Ports of the servers that already run on this machine.
    pub busy_ports: Vec<u16>,
}

/// Something outside that a path led to.
#[derive(Clone, Default)]
pub struct Followed {
    /// Where it is, with links followed.
    pub path: PathBuf,
    /// Each link that was followed to get there.
    pub links: Vec<PathBuf>,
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
    /// What has the home of its own: see `build`.
    pub project: PathBuf,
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
    /// The Unix sockets outside that can be connected to.
    pub sockets: Vec<PathBuf>,
    pub env: BTreeMap<OsString, OsString>,
    /// Those of it whose value comes from outside, whether or not they have one. Each command
    /// in the run gets what its own fsb has there.
    pub passed: BTreeSet<OsString>,
    /// The command gets the very terminal that fsb is in, not one that fsb made for it.
    pub own_terminal: bool,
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
            project: "/app".into(),
            workspace: Workspace::Live { root: "/app".into() },
            home: "/home".into(),
            setup: "/setup".into(),
            state: "/state".into(),
            temp: "/tmp".into(),
            system: Vec::new(),
            files,
            network,
            sockets: Vec::new(),
            env: BTreeMap::new(),
            passed: BTreeSet::new(),
            own_terminal: false,
            notes: Vec::new(),
        }
    }
}

/// Where the command works.
#[derive(Clone, Debug, PartialEq)]
pub enum Workspace {
    /// The user's own folder.
    Live { root: PathBuf },
    /// A clone of a repository, whose new commits come back as a branch. `store` is its git
    /// folder, or the one that it shares with its worktrees.
    Clone { repo: PathBuf, store: PathBuf, base: String, root: PathBuf },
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

/// Text with nothing in it that ends a line or upsets a terminal. It can be turned back.
pub fn one_line(text: &str) -> String {
    let mut line = String::new();
    for c in text.chars() {
        // The last two end a line for some programs.
        if c.is_control() || matches!(c, '\\' | '\u{2028}' | '\u{2029}') {
            line.extend(c.escape_default());
        } else {
            line.push(c);
        }
    }
    line
}

/// Writes a line of `--dry-run`. The README promises what programs can rely on in it.
pub fn write_line(f: &mut fmt::Formatter, name: &str, value: &dyn fmt::Display) -> fmt::Result {
    writeln!(f, "{name:<9} {}", one_line(&value.to_string()))
}

impl fmt::Display for Policy {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let mut line = |name: &str, value: &dyn fmt::Display| write_line(f, name, value);
        let command: Vec<_> = self.command.iter().map(|word| word.to_string_lossy()).collect();
        line("command", &command.join(" "))?;
        line("start", &self.start.display())?;
        line("project", &self.project.display())?;
        line("root", &self.workspace.root().display())?;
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
        for path in &self.sockets {
            line("socket", &path.display())?;
        }
        // Only the names: a value can be a secret, and this is made to be shown.
        for name in self.env.keys() {
            line("env", &name.to_string_lossy())?;
        }
        if self.own_terminal {
            line("terminal", &"fsb's own. A run is refused if anything else uses that")?;
        }
        for note in &self.notes {
            line("note", note)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each text of up to four of the characters that matter.
    #[test]
    fn a_shown_value_is_one_line_and_no_two_look_the_same() {
        const CHARS: &[char] =
            &['\\', 'n', '\n', '\r', '\u{1b}', '\u{2028}', 'u', '{', '1', 'b', '}', 'é'];
        let mut texts = vec![String::new()];
        let mut shown = std::collections::BTreeSet::new();
        let mut count = 0;
        for _ in 0..4 {
            texts =
                texts.iter().flat_map(|t| CHARS.iter().map(move |c| format!("{t}{c}"))).collect();
            for text in &texts {
                let line = one_line(text);
                assert!(!line.contains(|c: char| c.is_control() || c == '\u{2028}'), "{text:?}");
                count += 1;
                assert!(shown.insert(line), "{text:?}");
            }
        }
        assert!(count > 20_000);
    }
}

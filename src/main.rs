mod cli;
mod discover;
mod isolation;
mod policy;
mod proxy;
mod session;
mod terminal;
mod workspace;

use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, ExitCode, ExitStatus, Output, Stdio};

use isolation::Doors;
use policy::{Network, Policy, Workspace};
use session::Watchdog;
use terminal::Terminal;
use workspace::{RunDir, git};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Sandbox {
    id: String,
    dir: RunDir,
    policy: Policy,
    /// Variables about what was made for this run.
    env: Vec<(&'static str, OsString)>,
    /// None if the internet is open.
    proxy_port: Option<u16>,
    #[cfg(target_os = "linux")]
    link: Option<isolation::link::Link>,
    watchdog: Watchdog,
}

impl Sandbox {
    fn command(
        &self,
        cwd: &Path,
        command: &[OsString],
        terminal: Option<&Terminal>,
    ) -> Result<Command> {
        let doors = Doors {
            #[cfg(target_os = "macos")]
            terminal: terminal.map(|t| t.path.as_path()),
            #[cfg(target_os = "macos")]
            streams: terminal::redirected(),
            proxy_port: self.proxy_port,
            #[cfg(target_os = "linux")]
            proxy_socket: self.link.as_ref().map(|link| link.socket.as_path()),
        };
        let mut child = isolation::command(&self.policy, &doors, command)?;
        child.current_dir(cwd).env_clear().envs(&self.policy.env).envs(self.env.iter().cloned());
        if let Some(port) = self.proxy_port {
            for name in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
                child.env(name, format!("http://127.0.0.1:{port}"));
            }
            for name in ["NO_PROXY", "no_proxy"] {
                child.env(name, "localhost,127.0.0.1,::1");
            }
            child.env("NODE_USE_ENV_PROXY", "1");
        }
        child.env(session::MARKER, &self.id);
        let slave = terminal.map(Terminal::slave_fd);
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            child.pre_exec(move || {
                // A new session drops the real controlling terminal.
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                if let Some(fd) = slave
                    && libc::ioctl(fd, libc::TIOCSCTTY as _, 0) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(child)
    }

    fn run(&self) -> Result<ExitStatus> {
        let terminal = Terminal::open()?;
        let mut command =
            self.command(&self.policy.start, &self.policy.command, terminal.as_ref())?;
        if let Some(terminal) = &terminal {
            terminal.attach(&mut command)?;
        }
        let mut child = command.spawn()?;
        self.watchdog.begin(child.id() as i32)?;
        // Drop our copies of the slave, or the relay never sees the end of output.
        drop(command);
        let relay = terminal.map(Terminal::relay).transpose()?;
        let status = child.wait()?;
        self.watchdog.end()?;
        drop(relay);
        Ok(status)
    }

    /// Runs git on the clone inside the sandbox: its hooks and config are untrusted.
    fn sandboxed_git(&self, args: &[&str]) -> Result<String> {
        let command: Vec<OsString> = ["git"].iter().chain(args).map(OsString::from).collect();
        let output = self.output(&command)?;
        if !output.status.success() {
            return Err(format!(
                "git {}: {}",
                args[0],
                String::from_utf8_lossy(&output.stderr).trim()
            )
            .into());
        }
        Ok(String::from_utf8(output.stdout)?.trim_end().to_string())
    }

    fn output(&self, command: &[OsString]) -> Result<Output> {
        let child = self
            .command(self.policy.workspace.root(), command, None)?
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        self.watchdog.begin(child.id() as i32)?;
        let output = child.wait_with_output();
        self.watchdog.end()?;
        Ok(output?)
    }

    /// Brings the clone's commits back as a branch. None if nothing changed.
    fn import(&self, repo: &Path, base: &str) -> Result<Option<String>> {
        if !self.sandboxed_git(&["status", "--porcelain"])?.is_empty() {
            self.sandboxed_git(&["add", "-A"])?;
            self.sandboxed_git(&["commit", "--no-verify", "-qm", "Uncommitted work from sandbox"])?;
        }
        if self.sandboxed_git(&["rev-parse", "HEAD"])? == base {
            return Ok(None);
        }
        let bundle = self.dir.path().join("work.bundle");
        let bundle_text = bundle.to_str().ok_or("sandbox path is not UTF-8")?;
        self.sandboxed_git(&["bundle", "create", "-q", bundle_text, "HEAD", &format!("^{base}")])?;
        if !fs::symlink_metadata(&bundle)?.file_type().is_file() {
            return Err("the sandbox replaced its bundle".into());
        }
        let branch = format!("fsb/{}", self.id);
        git(
            repo,
            &[
                "-c",
                "fetch.fsckObjects=true",
                "fetch",
                "-q",
                "--no-tags",
                "--no-write-fetch-head",
                bundle_text,
                &format!("HEAD:refs/heads/{branch}"),
            ],
        )?;
        Ok(Some(branch))
    }
}

fn close_inherited_files() {
    // SAFETY: plain descriptor calls.
    unsafe {
        // Files our caller left open must not reach the sandbox.
        for fd in 3..1024 {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
}

fn run() -> Result<ExitCode> {
    let options = cli::parse(env::args_os().skip(1))?;
    close_inherited_files();
    let facts = discover::discover(&options)?;
    let mut random = [0u8; 4];
    io::Read::read_exact(&mut fs::File::open("/dev/urandom")?, &mut random)?;
    let id = format!("{:08x}", u32::from_ne_bytes(random));
    let repo = facts.git.as_ref().map(|git| git.root.as_path());
    let dir = RunDir::make(&isolation::cache_dir(&facts.home), repo, &id)?;
    let policy = policy::build(&options, &facts, dir.path())?;
    isolation::check(&policy)?;
    if options.dry_run {
        print!("{policy}");
        return Ok(ExitCode::SUCCESS);
    }
    supervise(id, dir, policy)
}

fn supervise(id: String, dir: RunDir, policy: Policy) -> Result<ExitCode> {
    // It forks, so it comes before anything that starts a thread.
    let watchdog = Watchdog::start(&id)?;
    session::forward_signals();
    workspace::prepare(&policy)?;
    let env = isolation::prepare(dir.path())?;
    let repositories = match &policy.workspace {
        Workspace::Live { root } => workspace::repositories(root),
        _ => Default::default(),
    };
    for note in &policy.notes {
        eprintln!("fsb: {note}");
    }
    let (proxy_port, refused) = match &policy.network {
        Network::Open { .. } => Default::default(),
        Network::Listed { domains, .. } => {
            let (port, refused) = proxy::start(domains.clone())?;
            (Some(port), refused)
        }
    };
    #[cfg(target_os = "linux")]
    let link = proxy_port.map(|port| isolation::link::Link::start(&id, port)).transpose()?;
    let mut sandbox = Sandbox {
        id,
        dir,
        policy,
        env,
        proxy_port,
        #[cfg(target_os = "linux")]
        link,
        watchdog,
    };

    #[cfg(target_os = "linux")]
    let guard = isolation::Guard::start(&sandbox.policy.files)?;
    let status = sandbox.run();
    #[cfg(target_os = "linux")]
    for path in guard.finish() {
        eprintln!("fsb: removed {}, which the agent may not make", path.display());
    }
    for (domain, error) in refused.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        match error {
            None => eprintln!("fsb: blocked {domain} (to allow it: --allow {domain})"),
            Some(error) => eprintln!("fsb: could not reach {domain}: {error}"),
        }
    }
    let keep = match &sandbox.policy.workspace {
        Workspace::Live { root } => {
            for made in workspace::repositories(root).difference(&repositories) {
                // Quoted, as the agent chose the name and this is a terminal.
                eprintln!(
                    "fsb: the agent made a git repository in {:?}: look at .git/config and \
                     .git/hooks there before you use git in it",
                    made.strip_prefix(root).unwrap_or(made)
                );
            }
            false
        }
        Workspace::Empty { root } => {
            fs::read_dir(root).map_or(true, |mut files| files.next().is_some())
        }
        Workspace::Clone { repo, base, .. } => match sandbox.import(repo, base) {
            Ok(Some(branch)) => {
                eprintln!("fsb: changes are on branch {branch}");
                false
            }
            Ok(None) => false,
            Err(error) => {
                eprintln!("fsb: could not bring the changes back: {error}");
                true
            }
        },
    };
    if keep {
        eprintln!("fsb: files kept in {}", sandbox.policy.workspace.root().display());
        sandbox.dir.keep();
    }
    let status = status?;
    Ok(ExitCode::from(status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)) as u8))
}

fn main() -> ExitCode {
    #[cfg(target_os = "linux")]
    if env::args_os().next().is_some_and(|name| Path::new(&name).ends_with("fsb-link")) {
        let Err(error) = isolation::link::inside();
        eprintln!("fsb: {error}");
        return ExitCode::from(125);
    }
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("fsb: {error}");
            ExitCode::from(125)
        }
    }
}

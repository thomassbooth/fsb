//! Starts a run, waits for it, and cleans up after it.
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, ExitCode, ExitStatus, Output, Stdio};

use super::home;
use super::proxy;
use super::terminal::{OwnTerminal, Terminal};
use super::watchdog::{self, Watchdog};
use super::workspace::{self, RunDir};
use crate::backend::{Run, SandboxBackend};
use crate::core::{Policy, Result, Workspace, one_line};
use crate::foreground;
use crate::git::git;

/// The terminal that a command gets.
enum Screen<'a> {
    None,
    Relayed(&'a Terminal),
    Own(&'a OwnTerminal),
}

struct Sandbox<B> {
    id: String,
    backend: B,
    dir: RunDir,
    policy: Policy,
    proxy_port: u16,
    watchdog: Watchdog,
}

impl<B: SandboxBackend> Sandbox<B> {
    fn command(&self, cwd: &Path, command: &[OsString], screen: Screen) -> Result<Command> {
        let path = match screen {
            Screen::None => None,
            Screen::Relayed(terminal) => Some(terminal.path.as_path()),
            Screen::Own(terminal) => Some(terminal.path.as_path()),
        };
        let mut child = self.backend.command(&self.policy, path, command)?;
        child
            .current_dir(cwd)
            .env_clear()
            .envs(&self.policy.env)
            .envs(self.backend.env().iter().cloned());
        for name in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
            child.env(name, format!("http://127.0.0.1:{}", self.proxy_port));
        }
        for name in ["NO_PROXY", "no_proxy"] {
            child.env(name, "localhost,127.0.0.1,::1");
        }
        child.env("NODE_USE_ENV_PROXY", "1");
        child.env(watchdog::MARKER, &self.id);
        let own = matches!(screen, Screen::Own(_));
        let fd = match screen {
            _ if B::TAKES_TERMINAL => None,
            Screen::None => None,
            Screen::Relayed(terminal) => Some(terminal.slave_fd()),
            Screen::Own(terminal) => Some(terminal.fd),
        };
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            child.pre_exec(move || {
                if own {
                    return match fd {
                        Some(fd) => foreground::take(fd),
                        // Out of the way of Ctrl-C, which is for the command inside.
                        None if libc::setpgid(0, 0) < 0 => Err(io::Error::last_os_error()),
                        None => Ok(()),
                    };
                }
                // A new session drops the real controlling terminal.
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                if let Some(fd) = fd
                    && libc::ioctl(fd, libc::TIOCSCTTY as _, 0) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(child)
    }

    fn run(&self, own: Option<OwnTerminal>) -> Result<ExitStatus> {
        if let Some(terminal) = own {
            return self.run_in(&terminal);
        }
        let terminal = Terminal::open()?;
        let screen = terminal.as_ref().map_or(Screen::None, Screen::Relayed);
        let mut command = self.command(&self.policy.start, &self.policy.command, screen)?;
        if let Some(terminal) = &terminal {
            terminal.attach(&mut command)?;
        }
        let mut child = command.spawn()?;
        self.begin(&child)?;
        // Drop our copies of the slave, or the relay never sees the end of output.
        drop(command);
        let relay = terminal.map(Terminal::relay).transpose()?;
        let status = child.wait()?;
        self.watchdog.end()?;
        drop(relay);
        Ok(status)
    }

    /// Runs the command in fsb's own session, in front of its terminal.
    fn run_in(&self, terminal: &OwnTerminal) -> Result<ExitStatus> {
        let screen = Screen::Own(terminal);
        let mut command = self.command(&self.policy.start, &self.policy.command, screen)?;
        self.watchdog.begin(std::process::id() as i32)?;
        let mut child = command.spawn()?;
        watchdog::forward_to(child.id() as i32);
        let status = match B::TAKES_TERMINAL {
            true => child.wait(),
            false => foreground::wait(&child, terminal.fd),
        };
        self.watchdog.end()?;
        Ok(status?)
    }

    /// For a command with a session of its own.
    fn begin(&self, child: &Child) -> io::Result<()> {
        let session = child.id() as i32;
        watchdog::forward_to(session);
        self.watchdog.begin(session)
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
            .command(self.policy.workspace.root(), command, Screen::None)?
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        self.begin(&child)?;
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

/// `dir` was made for this run, and goes with it. With a `terminal`, the command gets that one.
pub fn supervise<B: SandboxBackend>(
    id: String,
    dir: RunDir,
    policy: Policy,
    terminal: Option<OwnTerminal>,
) -> Result<ExitCode> {
    // It forks, so it comes before anything that starts a thread.
    let watchdog = Watchdog::start(&id)?;
    watchdog::forward_signals();
    workspace::prepare(&policy)?;
    home::set_up(&policy)?;
    let repositories = match &policy.workspace {
        Workspace::Live { root } => workspace::repositories(root),
        _ => Default::default(),
    };
    for note in &policy.notes {
        eprintln!("fsb: {}", one_line(note));
    }
    let (proxy_port, refused) = proxy::start(policy.network.sites.clone())?;
    let backend = B::open(&policy, &Run { id: &id, dir: dir.path(), proxy_port })?;
    let mut sandbox = Sandbox { id, backend, dir, policy, proxy_port, watchdog };

    let status = sandbox.run(terminal);
    for note in sandbox.backend.finish() {
        eprintln!("fsb: {note}");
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
                // Quoted, as the sandbox chose the name and this is a terminal.
                eprintln!(
                    "fsb: a git repository was made in {:?}: look at .git/config and \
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

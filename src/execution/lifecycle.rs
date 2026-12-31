//! Starts a run, waits for it, and cleans up after it.
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, ExitCode, ExitStatus, Output, Stdio};

use super::home::{self, SharedLogin};
use super::proxy;
use super::terminal::Terminal;
use super::watchdog::{self, Watchdog};
use super::workspace::{self, RunDir};
use crate::backend::{Run, SandboxBackend};
use crate::core::{Network, Policy, Result, Workspace};
use crate::git::git;

struct Sandbox<B> {
    id: String,
    backend: B,
    dir: RunDir,
    policy: Policy,
    /// None if the internet is open.
    proxy_port: Option<u16>,
    watchdog: Watchdog,
}

impl<B: SandboxBackend> Sandbox<B> {
    fn command(
        &self,
        cwd: &Path,
        command: &[OsString],
        terminal: Option<&Terminal>,
    ) -> Result<Command> {
        let path = terminal.map(|terminal| terminal.path.as_path());
        let mut child = self.backend.command(&self.policy, path, command)?;
        child
            .current_dir(cwd)
            .env_clear()
            .envs(&self.policy.env)
            .envs(self.backend.env().iter().cloned());
        if let Some(port) = self.proxy_port {
            for name in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
                child.env(name, format!("http://127.0.0.1:{port}"));
            }
            for name in ["NO_PROXY", "no_proxy"] {
                child.env(name, "localhost,127.0.0.1,::1");
            }
            child.env("NODE_USE_ENV_PROXY", "1");
        }
        child.env(watchdog::MARKER, &self.id);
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

/// `dir` was made for this run, and goes with it.
pub fn supervise<B: SandboxBackend>(id: String, dir: RunDir, policy: Policy) -> Result<ExitCode> {
    // It forks, so it comes before anything that starts a thread.
    let watchdog = Watchdog::start(&id)?;
    watchdog::forward_signals();
    workspace::prepare(&policy)?;
    let login = match &policy.agent {
        Some(files) => {
            home::set_up(&policy.home, files)?;
            SharedLogin::start(&policy.home, files)?
        }
        None => None,
    };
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
    let backend = B::open(&policy, &Run { id: &id, dir: dir.path(), proxy_port })?;
    let mut sandbox = Sandbox { id, backend, dir, policy, proxy_port, watchdog };

    let status = sandbox.run();
    if let Some(note) = login.and_then(SharedLogin::finish) {
        eprintln!("fsb: {note}");
    }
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

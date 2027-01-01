//! Prepares a run, and cleans up after it.
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use super::home;
use super::proxy::{self, Refused};
use super::room::{Order, Room};
use super::watchdog::{self, Watchdog};
use super::workspace::{self, RunDir};
use crate::backend::{Place, Run, SandboxBackend};
use crate::core::{Policy, Result, Workspace, one_line};
use crate::git::git;
use crate::processes::Session;
use crate::wire::{self, News};

/// How much of what git says in the sandbox is read.
const MAX_OUTPUT: u64 = 1024 * 1024;

/// A run without what it has to do with names, or with who asked for it.
pub struct Sandbox<B> {
    id: String,
    backend: B,
    dir: RunDir,
    pub policy: Policy,
    proxy_port: u16,
    refused: Refused,
    /// The repositories that were in the project before the run.
    repositories: BTreeSet<PathBuf>,
    pub watchdog: Watchdog,
}

impl<B: SandboxBackend> Sandbox<B> {
    /// `dir` was made for this run, and goes with it.
    pub fn prepare(id: String, dir: RunDir, policy: Policy, watchdog: Watchdog) -> Result<Self> {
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
        Ok(Self { id, backend, dir, policy, proxy_port, refused, repositories, watchdog })
    }

    /// The environment of a command that an fsb with the environment `given` asks for. Which
    /// variables are let in is the run's to say, and only their values come from there.
    pub fn env_for(&self, given: &[(OsString, OsString)]) -> Vec<(OsString, OsString)> {
        let passed = |name: &OsString| self.policy.passed.contains(name);
        let mut env = self.policy.env.clone();
        env.retain(|name, _| !passed(name));
        env.extend(given.iter().filter(|(name, _)| passed(name)).cloned());
        self.complete(env)
    }

    fn env(&self) -> Vec<(OsString, OsString)> {
        self.complete(self.policy.env.clone())
    }

    fn complete(&self, mut env: BTreeMap<OsString, OsString>) -> Vec<(OsString, OsString)> {
        env.extend(self.backend.env().iter().map(|(name, value)| (name.into(), value.clone())));
        for name in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
            env.insert(name.into(), format!("http://127.0.0.1:{}", self.proxy_port).into());
        }
        for name in ["NO_PROXY", "no_proxy"] {
            env.insert(name.into(), "localhost,127.0.0.1,::1".into());
        }
        env.insert("NODE_USE_ENV_PROXY".into(), "1".into());
        env.insert(watchdog::MARKER.into(), (&self.id).into());
        env.into_iter().collect()
    }

    /// The program and arguments with which a command locks itself in.
    pub fn locked(&self, place: &Place, command: &[OsString]) -> Result<Vec<OsString>> {
        let locked = self.backend.command(&self.policy, place, command)?;
        Ok([locked.get_program()].into_iter().chain(locked.get_args()).map(Into::into).collect())
    }

    /// Starts the sandbox in which a part of fsb starts the commands.
    pub fn room(&mut self) -> Result<Room> {
        let room = Room::open(|orders| {
            let mut command = self.backend.room(&self.policy, orders)?;
            command.current_dir(&self.policy.start).env_clear().envs(self.env());
            Ok(command)
        })?;
        self.watchdog.begin(Session { id: room.session(), is_ours: false })?;
        Ok(room)
    }

    /// Runs git on the clone inside the sandbox: its hooks and config are untrusted.
    fn sandboxed_git(&mut self, args: &[&str]) -> Result<String> {
        let command: Vec<OsString> = ["git"].iter().chain(args).map(OsString::from).collect();
        let ended = match B::HAS_ROOM {
            true => self.output_inside(&command),
            false => self.output(&command),
        };
        // Nothing of it may be left when the next one starts, or when the files are read.
        self.watchdog.end_all()?;
        let (succeeded, output, errors) = ended?;
        if !succeeded {
            // The sandbox can have a say in it, and this is for a terminal.
            let errors = one_line(String::from_utf8_lossy(&errors).trim());
            return Err(format!("git {}: {errors}", args[0]).into());
        }
        Ok(String::from_utf8(output)?.trim_end().to_string())
    }

    fn output(&mut self, command: &[OsString]) -> Result<(bool, Vec<u8>, Vec<u8>)> {
        let locked = self.locked(&Place::default(), command)?;
        let mut command = Command::new(&locked[0]);
        command.args(&locked[1..]).current_dir(self.policy.workspace.root());
        command.env_clear().envs(self.env());
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // SAFETY: only an async-signal-safe call between fork and exec.
        unsafe {
            command.pre_exec(|| match libc::setsid() {
                -1 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            })
        };
        let mut child = command.spawn()?;
        self.watchdog.begin(Session { id: child.id() as i32, is_ours: false })?;
        let (output, errors) = (child.stdout.take(), child.stderr.take());
        let (output, errors) = read_both(output, errors);
        Ok((child.wait()?.success(), output, errors))
    }

    fn output_inside(&mut self, command: &[OsString]) -> Result<(bool, Vec<u8>, Vec<u8>)> {
        let mut room = self.room()?;
        let (output, out) = io::pipe()?;
        let (errors, err) = io::pipe()?;
        let nothing = fs::File::open("/dev/null")?;
        let order = Order { command, env: &self.env(), start: self.policy.workspace.root() };
        room.start(0, &order, [nothing.as_raw_fd(), out.as_raw_fd(), err.as_raw_fd()])?;
        drop((out, err));
        let (output, errors) = read_both(Some(output), Some(errors));
        loop {
            wire::wait(&mut [wire::poll_for(room.fd(), libc::POLLIN)], None)?;
            match room.news()? {
                Some(News::Ended(0, status)) => return Ok((status == 0, output, errors)),
                Some(News::Failed(0, error)) => {
                    return Err(io::Error::from_raw_os_error(error).into());
                }
                _ => {}
            }
        }
    }

    /// Brings the clone's commits back as a branch. None if nothing changed.
    fn import(&mut self, repo: &Path, base: &str) -> Result<Option<String>> {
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

    /// Cleans up, once nothing runs in it any more. Returns what the user should know.
    pub fn finish(mut self) -> Vec<String> {
        let mut notes = self.backend.finish();
        for (domain, error) in self.refused.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            notes.push(match error {
                None => format!("blocked {domain} (to allow it: --allow {domain})"),
                Some(error) => format!("could not reach {domain}: {error}"),
            });
        }
        let keep = match self.policy.workspace.clone() {
            Workspace::Live { root } => {
                for made in workspace::repositories(&root).difference(&self.repositories) {
                    // Quoted, as the sandbox chose the name and this is for a terminal.
                    notes.push(format!(
                        "a git repository was made in {:?}: look at .git/config and .git/hooks \
                         there before you use git in it",
                        made.strip_prefix(&root).unwrap_or(made)
                    ));
                }
                false
            }
            Workspace::Empty { root } => {
                fs::read_dir(root).map_or(true, |mut files| files.next().is_some())
            }
            Workspace::Clone { repo, base, .. } => match self.import(&repo, &base) {
                Ok(Some(branch)) => {
                    notes.push(format!("changes are on branch {branch}"));
                    false
                }
                Ok(None) => false,
                Err(error) => {
                    notes.push(format!("could not bring the changes back: {error}"));
                    true
                }
            },
        };
        if keep {
            notes.push(format!("files kept in {}", self.policy.workspace.root().display()));
            self.dir.keep();
        }
        self.watchdog.dismiss();
        notes.extend(self.dir.remove());
        notes
    }
}

/// Reads two streams to their end, and keeps the beginning of each.
fn read_both(
    output: Option<impl Read + Send>,
    errors: Option<impl Read + Send>,
) -> (Vec<u8>, Vec<u8>) {
    thread::scope(|scope| {
        let errors = scope.spawn(|| read_most(errors));
        (read_most(output), errors.join().unwrap_or_default())
    })
}

fn read_most(stream: Option<impl Read>) -> Vec<u8> {
    let mut kept = Vec::new();
    if let Some(mut stream) = stream {
        let _ = stream.by_ref().take(MAX_OUTPUT).read_to_end(&mut kept);
        let _ = io::copy(&mut stream, &mut io::sink());
    }
    kept
}

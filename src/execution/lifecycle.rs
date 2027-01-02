//! Prepares a run, and cleans up after it.
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::home;
use super::proxy::{self, Refused};
use super::room::{Order, Room};
use super::waiting::Waiting;
use super::watchdog::{self, Watchdog};
use super::workspace::{self, RunDir};
use crate::backend::{Place, Run, SandboxBackend};
use crate::core::{Policy, Result, Workspace, one_line};
use crate::git;
use crate::processes::Session;
use crate::say::say;
use crate::wire::News;

/// Whether a command succeeded, and what it wrote to its two outputs.
type Output = (bool, [Vec<u8>; 2]);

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
            say(one_line(note));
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
    fn sandboxed_git(&mut self, waiting: &mut Waiting, args: &[&str]) -> Result<String> {
        let command: Vec<OsString> = ["git"].iter().chain(args).map(OsString::from).collect();
        let ended = match B::HAS_ROOM {
            true => self.output_inside(waiting, &command),
            false => self.output(waiting, &command),
        };
        // Nothing of it may be left when the next one starts, or when the files are read.
        self.watchdog.end_all()?;
        let (succeeded, [output, errors]) =
            ended.map_err(|why| format!("git {}: {why}", args[0]))?;
        if !succeeded {
            // The sandbox can have a say in it, and this is for a terminal.
            let errors = one_line(String::from_utf8_lossy(&errors).trim());
            return Err(format!("git {}: {errors}", args[0]).into());
        }
        Ok(String::from_utf8(output)?.trim_end().to_string())
    }

    fn output(&mut self, waiting: &mut Waiting, command: &[OsString]) -> Result<Output> {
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
        let (status, output) = waiting.output(&mut child)?;
        Ok((status.success(), output))
    }

    fn output_inside(&mut self, waiting: &mut Waiting, command: &[OsString]) -> Result<Output> {
        let mut room = self.room()?;
        let (output, out) = io::pipe()?;
        let (errors, err) = io::pipe()?;
        let nothing = fs::File::open("/dev/null")?;
        let order = Order { command, env: &self.env(), start: self.policy.workspace.root() };
        room.start(0, &order, [nothing.as_raw_fd(), out.as_raw_fd(), err.as_raw_fd()])?;
        drop((out, err));
        let output = waiting.read([output.into(), errors.into()])?;
        loop {
            if waiting.wait(&[room.fd()], None)? != [true] {
                continue;
            }
            match room.news()? {
                Some(News::Ended(0, status)) => return Ok((status == 0, output)),
                Some(News::Failed(0, error)) => {
                    return Err(io::Error::from_raw_os_error(error).into());
                }
                _ => {}
            }
        }
    }

    /// Brings the clone's commits back as a branch. None if nothing changed.
    fn import(&mut self, waiting: &mut Waiting, repo: &Path, base: &str) -> Result<Option<String>> {
        if !self.sandboxed_git(waiting, &["status", "--porcelain"])?.is_empty() {
            self.sandboxed_git(waiting, &["add", "-A"])?;
            self.sandboxed_git(
                waiting,
                &["commit", "--no-verify", "-qm", "Uncommitted work from sandbox"],
            )?;
        }
        let head = self.sandboxed_git(waiting, &["rev-parse", "HEAD"])?;
        if head == base {
            return Ok(None);
        }
        let bundle = self.dir.path().join("work.bundle");
        let bundle_text = bundle.to_str().ok_or("sandbox path is not UTF-8")?;
        self.sandboxed_git(
            waiting,
            &["bundle", "create", "-q", bundle_text, "HEAD", &format!("^{base}")],
        )?;
        if !fs::symlink_metadata(&bundle)?.file_type().is_file() {
            return Err("the sandbox replaced its bundle".into());
        }
        let branch = format!("fsb/{}", self.id);
        // Not with a fetch, which goes on to the repositories in this one, and runs programs that
        // their config names.
        let strictly = ["index-pack", "--stdin", "--fix-thin", "--strict"];
        git_outside(waiting, repo, &strictly, pack_of(&bundle)?.into())?;
        if head.is_empty() || !head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("the sandbox names no commit".into());
        }
        // Your hooks would run with what the sandbox made, and there can be some of its own.
        let (no_hooks, made) = ("core.hooksPath=/dev/null", format!("refs/heads/{branch}"));
        git_outside(
            waiting,
            repo,
            &["-c", no_hooks, "update-ref", &made, &head, ""],
            Stdio::null(),
        )?;
        Ok(Some(branch))
    }

    /// Cleans up, once nothing runs in it any more. Returns what the user should know.
    pub fn finish(mut self, waiting: &mut Waiting) -> Vec<String> {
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
            Workspace::Clone { repo, base, .. } => match self.import(waiting, &repo, &base) {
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

/// The pack in a bundle, which comes after some lines of text and an empty one.
fn pack_of(bundle: &Path) -> Result<fs::File> {
    const MOST_TEXT: u64 = 1 << 20;
    let mut file = fs::File::open(bundle)?;
    let (mut text, mut line) = (BufReader::new((&file).take(MOST_TEXT)), Vec::new());
    let mut length = 0;
    while line != b"\n" {
        line.clear();
        match text.read_until(b'\n', &mut line)? {
            0 => return Err("the sandbox made no bundle".into()),
            read => length += read as u64,
        }
    }
    file.seek(SeekFrom::Start(length))?;
    Ok(file)
}

/// Runs git as you on your own repository, which the sandbox has not changed. What it gets
/// from the sandbox can still keep it busy.
fn git_outside(waiting: &mut Waiting, repo: &Path, args: &[&str], input: Stdio) -> Result<()> {
    let mut command = git::command(repo, args);
    command.stdin(input).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    let mut child = command.spawn()?;
    match waiting.output(&mut child) {
        Ok((status, _)) if status.success() => Ok(()),
        Ok((_, [_, errors])) => {
            Err(format!("git: {}", one_line(String::from_utf8_lossy(&errors).trim())).into())
        }
        Err(why) => {
            stop(&mut child);
            Err(format!("git: {why}").into())
        }
    }
}

/// Ends git with all that it has started, but first lets it take its locks away.
fn stop(child: &mut Child) {
    let group = child.id() as i32;
    let start = Instant::now();
    // SAFETY: kill takes plain values, and the child was not waited for yet.
    unsafe { libc::kill(-group, libc::SIGTERM) };
    while matches!(child.try_wait(), Ok(None)) {
        if start.elapsed() > Duration::from_secs(1) {
            // SAFETY: as above.
            unsafe { libc::kill(-group, libc::SIGKILL) };
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

//! Makes the folders of a run, and the clone if the sandbox works in one.
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::core::{Policy, Result, Workspace, project_name};
use crate::git::{NO_FETCHING, command, forget_repository, git, git_in_own, output};
use crate::say::say;

/// A run's own folder, which goes when the run ends.
pub struct RunDir {
    path: PathBuf,
    keep: bool,
}

impl RunDir {
    pub fn make(root: &Path, repo: Option<&Path>, id: &str) -> Result<Self> {
        Ok(Self { path: make_dir(root, repo, id)?, keep: false })
    }

    /// The folder that a run would get if it began now.
    pub fn next(root: &Path, repo: Option<&Path>, id: &str) -> PathBuf {
        let mut names = names(repo, id).map(|name| root.join(name));
        names.find(|path| fs::symlink_metadata(path).is_err()).unwrap_or_else(|| root.join(id))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Leaves it to another process, which has this too.
    pub fn leave(mut self) {
        self.keep = true;
    }

    pub fn keep(&mut self) {
        self.keep = true;
    }

    /// Removes it, if it is not to be kept. Returns what went wrong.
    pub fn remove(&mut self) -> Option<String> {
        if std::mem::replace(&mut self.keep, true) {
            return None;
        }
        let error = fs::remove_dir_all(&self.path).err()?;
        Some(format!("could not delete {}: {error}", self.path.display()))
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        if let Some(error) = self.remove() {
            say(error);
        }
    }
}

/// Makes the folders that a policy names.
pub fn prepare(policy: &Policy) -> Result<()> {
    fs::create_dir(&policy.temp)?;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&policy.home)?;
    match &policy.workspace {
        Workspace::Live { .. } => Ok(()),
        Workspace::Empty { root } => Ok(fs::create_dir(root)?),
        Workspace::Clone { repo, root, .. } => clone(repo, root),
    }
}

/// The git repositories in folders of a project, without its own. It looks only a few
/// folders down, where project generators make them, so that it takes no time.
pub fn repositories(root: &Path) -> BTreeSet<PathBuf> {
    const DEPTH: usize = 3;
    let mut found = BTreeSet::new();
    let mut folders = vec![root.to_path_buf()];
    for _ in 0..=DEPTH {
        let entries = folders.iter().filter_map(|folder| fs::read_dir(folder).ok()).flatten();
        let mut next = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.eq_ignore_ascii_case(".git") {
                found.extend(entry.path().parent().map(Path::to_path_buf));
            } else if name != "node_modules" && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                next.push(entry.path());
            }
        }
        folders = next;
    }
    found.remove(root);
    found
}

fn clone(repo: &Path, root: &Path) -> Result<()> {
    let mut command = Command::new("git");
    forget_repository(&mut command);
    // The part that reads your repository goes by its config. Git has the shell start it.
    let [one, other] = NO_FETCHING.map(|(name, value)| format!("{name}={value}"));
    let status = command
        .args(["clone", "-q", "--no-hardlinks", "--upload-pack"])
        .arg(format!("{one} {other} git-upload-pack"))
        .arg("--")
        .args([repo, root])
        .status()?;
    if !status.success() {
        return Err("git clone failed".into());
    }
    // If it cannot tell, there may be some.
    if !is_clean(repo, root).unwrap_or(false) {
        say("uncommitted changes here are not in the sandbox");
    }
    git_in_own(root, &["remote", "remove", "origin"])?;
    git_in_own(root, &["config", "user.name", "fsb sandbox"])?;
    git_in_own(root, &["config", "user.email", "fsb@localhost"])?;
    Ok(())
}

/// Whether all in a repository is in its new clone. To compare files git runs the filters that
/// its config names, and it asks the repositories in it in the same way. So this goes by the
/// config of the clone, and asks none of those.
fn is_clean(repo: &Path, clone: &Path) -> Result<bool> {
    let place = |name| git(repo, &["rev-parse", "--git-path", name]).map(|path| repo.join(path));
    let (index, exclude) = (place("index")?, place("info/exclude")?);
    let look = |args: &[&str]| {
        let mut command = command(repo, &["-c", "core.fsmonitor="]);
        command.arg("--git-dir").arg(clone.join(".git")).arg("--work-tree").arg(repo).args(args);
        command.env("GIT_INDEX_FILE", &index).env("GIT_OPTIONAL_LOCKS", "0");
        if args[0] == "ls-files" && exclude.is_file() {
            command.arg("--exclude-from").arg(&exclude);
        }
        output(command, args[0])
    };
    let changed =
        ["--porcelain", "--untracked-files=no", "--no-renames", "--ignore-submodules=dirty"];
    if !look(&[&["status"], &changed[..]].concat())?.is_empty() {
        return Ok(false);
    }
    if git(repo, &["config", "status.showUntrackedFiles"]).is_ok_and(|show| show == "no") {
        return Ok(true);
    }
    let new = ["ls-files", "--others", "--exclude-standard", "--directory", "--no-empty-directory"];
    Ok(look(&new)?.is_empty())
}

fn make_dir(root: &Path, repo: Option<&Path>, id: &str) -> Result<PathBuf> {
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700).recursive(true).create(root)?;
    builder.recursive(false);
    for path in names(repo, id).map(|name| root.join(name)) {
        match builder.create(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(format!("too many sandboxes in {}", root.display()).into())
}

/// The names a run's folder can have. A repository gets the same few each time, as programs
/// remember by its path that you trust a folder, and its conversations.
fn names(repo: Option<&Path>, id: &str) -> impl Iterator<Item = String> {
    let stem = repo.map(project_name);
    let last = if stem.is_some() { 999 } else { 1 };
    let id = id.to_string();
    (1..=last).map(move |number| match &stem {
        Some(stem) => format!("{stem}-{number}"),
        None => id.clone(),
    })
}

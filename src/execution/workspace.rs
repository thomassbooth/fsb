//! Makes the folders of a run, and the clone if the agent works in one.
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::core::{Policy, Result, Workspace};
use crate::git::git;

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

    pub fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for RunDir {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        if let Err(error) = fs::remove_dir_all(&self.path) {
            eprintln!("fsb: could not delete {}: {error}", self.path.display());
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
    if !git(repo, &["status", "--porcelain"])?.is_empty() {
        eprintln!("fsb: uncommitted changes here are not in the sandbox");
    }
    let status = Command::new("git")
        .args(["clone", "-q", "--no-hardlinks", "--"])
        .args([repo, root])
        .status()?;
    if !status.success() {
        return Err("git clone failed".into());
    }
    git(root, &["remote", "remove", "origin"])?;
    git(root, &["config", "user.name", "fsb sandbox"])?;
    git(root, &["config", "user.email", "fsb@localhost"])?;
    Ok(())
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

/// The names a run's folder can have. A repository gets the same few each time, as agents
/// remember by its path that you trust a folder, and its conversations.
fn names(repo: Option<&Path>, id: &str) -> impl Iterator<Item = String> {
    let stem = repo.map(|repo| {
        let name = repo.file_name().unwrap_or_default().to_string_lossy();
        let plain = |c: &char| c.is_ascii_alphanumeric() || *c == '-' || *c == '_';
        let name: String = name.chars().filter(plain).take(24).collect();
        // FNV-1a, to tell apart repositories of one name.
        let bytes = repo.as_os_str().as_encoded_bytes().iter();
        let hash = bytes.fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
        });
        format!("{name}-{hash:08x}")
    });
    let last = if stem.is_some() { 999 } else { 1 };
    let id = id.to_string();
    (1..=last).map(move |number| match &stem {
        Some(stem) => format!("{stem}-{number}"),
        None => id.clone(),
    })
}

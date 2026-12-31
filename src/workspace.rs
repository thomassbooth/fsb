//! Makes the folders of a run, and the clone if the agent works in one.
use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Result;
use crate::policy::{Policy, Workspace};

/// A run's own folder, which goes when the run ends.
pub struct RunDir {
    path: PathBuf,
    keep: bool,
}

impl RunDir {
    pub fn make(root: &Path, repo: Option<&Path>, id: &str) -> Result<Self> {
        Ok(Self { path: make_dir(root, repo, id)?, keep: false })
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

pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    if !output.status.success() {
        return Err(
            format!("git {}: {}", args[0], String::from_utf8_lossy(&output.stderr).trim()).into()
        );
    }
    Ok(String::from_utf8(output.stdout)?.trim_end().to_string())
}

/// Makes the sandbox's folder. A repository gets the same few names each time, as
/// agents remember by its path that you trust a folder, and its conversations.
fn make_dir(root: &Path, repo: Option<&Path>, id: &str) -> Result<PathBuf> {
    let builder = || {
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder
    };
    builder().recursive(true).create(root)?;
    let Some(repo) = repo else {
        let dir = root.join(id);
        builder().create(&dir)?;
        return Ok(dir);
    };
    let name: String = repo
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    // FNV-1a, to tell apart repositories of one name.
    let hash =
        repo.as_os_str().as_encoded_bytes().iter().fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
        });
    for number in 1..1000 {
        let dir = root.join(format!("{name}-{hash:08x}-{number}"));
        match builder().create(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(format!("too many sandboxes in {}", root.display()).into())
}

//! Where the agent works: a clone, an empty folder, or the user's own folder.
use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::isolation::Access;
use crate::{Result, git};

pub enum Workspace {
    Clone { repo: PathBuf, base: String, root: PathBuf, start: PathBuf },
    Empty { root: PathBuf },
    Here { root: PathBuf, start: PathBuf, access: Vec<Access>, env: Vec<(&'static str, String)> },
}

/// Files in a project that programs outside the sandbox run or take orders from.
const KEPT: &[&str] = &[
    ".mcp.json",
    ".envrc",
    ".vscode",
    ".idea",
    ".codex",
    ".cursor",
    ".gemini",
    ".claude/settings.json",
    ".claude/settings.local.json",
    ".claude/hooks",
];

impl Workspace {
    pub fn copy(here: &Path, repo: Option<&Path>, dir: &Path) -> Result<Self> {
        let root = dir.join("work");
        let Some(repo) = repo else {
            fs::create_dir(&root)?;
            return Ok(Self::Empty { root });
        };
        let base = git(repo, &["rev-parse", "--verify", "HEAD"])
            .map_err(|_| "this repository has no commits to clone yet")?;
        if !git(repo, &["status", "--porcelain"])?.is_empty() {
            eprintln!("fsb: uncommitted changes here are not in the sandbox");
        }
        let status = Command::new("git")
            .args(["clone", "-q", "--no-hardlinks", "--"])
            .args([repo, &root])
            .status()?;
        if !status.success() {
            return Err("git clone failed".into());
        }
        git(&root, &["remote", "remove", "origin"])?;
        git(&root, &["config", "user.name", "fsb sandbox"])?;
        git(&root, &["config", "user.email", "fsb@localhost"])?;
        let start = here.strip_prefix(repo).map(|inside| root.join(inside)).ok();
        let start = start.filter(|start| start.is_dir()).unwrap_or_else(|| root.clone());
        Ok(Self::Clone { repo: repo.to_path_buf(), base, root, start })
    }

    pub fn here(here: &Path, repo: Option<&Path>, home: &Path) -> Result<Self> {
        let start = here.canonicalize()?;
        let root = repo.unwrap_or(&start).canonicalize()?;
        if home.starts_with(&root) {
            return Err(format!(
                "this would open up all of {}: go to a project's folder first, or use --clone",
                root.display()
            )
            .into());
        }
        let mut access = vec![Access::Write(root.clone())];
        let mut env = Vec::new();
        if repo.is_some() {
            access.extend(git_access(&root)?);
            for (key, names) in [
                ("user.name", ["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"]),
                ("user.email", ["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"]),
            ] {
                // Your git settings are out of reach, and the commits are to be yours.
                if let Ok(value) = git(&root, &["config", key]) {
                    env.extend(names.map(|name| (name, value.clone())));
                }
            }
        }
        // Without the folder itself, one made elsewhere could be moved into its place.
        access.push(Access::Keep(root.join(".claude")));
        access.extend(KEPT.iter().map(|path| Access::KeepAll(root.join(path))));
        Ok(Self::Here { root, start, access, env })
    }

    pub fn root(&self) -> &Path {
        match self {
            Self::Clone { root, .. } | Self::Empty { root } | Self::Here { root, .. } => root,
        }
    }

    pub fn start(&self) -> &Path {
        match self {
            Self::Clone { start, .. } | Self::Here { start, .. } => start,
            Self::Empty { root } => root,
        }
    }

    pub fn access(&self) -> Vec<Access> {
        match self {
            Self::Here { access, .. } => access.clone(),
            _ => Vec::new(), // it is in the sandbox's own folder
        }
    }

    pub fn env(&self) -> Vec<(&'static str, String)> {
        match self {
            Self::Here { env, .. } => env.clone(),
            _ => Vec::new(),
        }
    }
}

/// Lets the agent commit, but not change what git runs or where it looks for that:
/// your own git reads it too, outside the sandbox.
fn git_access(root: &Path) -> Result<Vec<Access>> {
    let path = |what: &str| -> Result<PathBuf> {
        let path = git(root, &["rev-parse", "--path-format=absolute", what])?;
        Ok(PathBuf::from(path).canonicalize()?)
    };
    let (own, common) = (path("--git-dir")?, path("--git-common-dir")?);
    let mut access = vec![Access::Write(common.clone()), Access::Keep(common.clone())];
    // In a worktree this is a file that says where the rest is.
    access.push(Access::Keep(root.join(".git")));
    for name in ["hooks", "config", "config.worktree", "commondir", "modules", "worktrees"] {
        access.push(Access::KeepAll(common.join(name)));
    }
    if own != common {
        access.push(Access::Write(own.clone()));
        access.push(Access::Keep(own.clone()));
        for name in ["hooks", "config", "config.worktree", "commondir", "gitdir", "modules"] {
            access.push(Access::KeepAll(own.join(name)));
        }
    }
    // Hooks can be among the project's files, as husky's are.
    if let Ok(hooks) = git(root, &["config", "--type=path", "core.hooksPath"]) {
        access.push(Access::KeepAll(root.join(hooks)));
    }
    Ok(access)
}

/// Makes the sandbox's folder. A repository gets the same few names each time, as
/// agents remember by its path that you trust a folder, and its conversations.
pub fn make_dir(root: &Path, repo: Option<&Path>, id: &str) -> Result<PathBuf> {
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

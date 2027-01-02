//! What stays as it is in a project: programs outside the sandbox run it or take orders
//! from it.
use std::path::Path;

use super::policy::{open, writable};
use super::{Access, Git, Result};

const SETTINGS: &[&str] = &[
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

/// Settings of editors and coding agents, which run outside too.
pub fn settings(root: &Path) -> Vec<Access> {
    // Without the folder itself, one made elsewhere could be moved into its place.
    let folder = Access::Keep(root.join(".claude"));
    let settings = SETTINGS.iter().map(|path| Access::KeepAll(root.join(path)));
    [folder].into_iter().chain(settings).collect()
}

/// Keeps a repository from being made where there is none: its config could name a
/// program that your own git would run.
pub fn no_git(root: &Path) -> Access {
    Access::KeepAll(root.join(".git"))
}

/// Lets the sandbox commit, but not change what git runs or where it looks for that:
/// your own git reads it too, outside the sandbox.
pub fn git(root: &Path, git: &Git) -> Vec<Access> {
    let (own, common) = (&git.dir, &git.common_dir);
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
    access
}

/// Keeps what git's config leads to, where the sandbox could change it: included config can
/// be among the project's files, and so can hooks, as husky's are.
pub fn leads(files: &mut Vec<Access>, git: &Git) -> Result<()> {
    for path in &git.leads {
        // The rest is out of reach, and to name it here could open it.
        if !open(files, path) {
            continue;
        }
        let opened = |path: &Path| files.iter().any(|a| matches!(a, Access::Write(p) if p == path));
        if opened(path) {
            return Err(format!(
                "git's config names {} itself for its hooks or settings, so it cannot be kept \
                 as it is: use --clone",
                path.display()
            )
            .into());
        }
        // Or a folder on the way could be moved, and another put in its place.
        let way: Vec<_> = path.ancestors().skip(1).take_while(|path| !opened(path)).collect();
        for folder in way.into_iter().rev() {
            if writable(files, folder) {
                files.push(Access::Keep(folder.to_path_buf()));
            }
        }
        files.push(Access::KeepAll(path.clone()));
    }
    Ok(())
}

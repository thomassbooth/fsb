//! Finds the repository of a folder, and whether its git folder really is its own. What is in a
//! project can be a sandbox's work, and git goes wherever that says.
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::core::Result;
use crate::git::git;

#[derive(PartialEq)]
pub struct Found {
    pub root: PathBuf,
    pub dir: PathBuf,
    pub common_dir: PathBuf,
}

pub enum Repository {
    None,
    Found(Found),
    /// Git would take one, but it could open a folder that is not of this project.
    Doubtful(String),
}

pub fn find(start: &Path) -> Result<Repository> {
    // Who sets this has said which one it is.
    let is_told = env::var_os("GIT_DIR").is_some();
    let mut own_one = None;
    for root in start.ancestors().filter(|_| !is_told) {
        let Ok(link) = fs::symlink_metadata(root.join(".git")) else { continue };
        let Some(found) = leads_to(root) else { continue };
        if is_own(&found) {
            // Git goes on upwards if this is an empty folder.
            if found.dir.join("HEAD").symlink_metadata().is_ok() {
                own_one = Some(found);
                break;
            }
        } else if !link.is_dir() {
            // Git could write to where it leads, so it is not even asked.
            return Ok(Repository::Doubtful(doubt(&found)));
        }
    }
    let Ok(root) = git(start, &["rev-parse", "--show-toplevel"]) else {
        return Ok(Repository::None);
    };
    // Asked from the same place: the folder of the files can have a repository of its own.
    let folder = |what: &str| -> Result<PathBuf> {
        let path = git(start, &["rev-parse", "--path-format=absolute", what])?;
        Ok(PathBuf::from(path).canonicalize()?)
    };
    let found = Found {
        root: PathBuf::from(root).canonicalize()?,
        dir: folder("--git-dir")?,
        common_dir: folder("--git-common-dir")?,
    };
    Ok(if is_told || own_one.as_ref() == Some(&found) {
        Repository::Found(found)
    } else {
        Repository::Doubtful(doubt(&found))
    })
}

fn doubt(found: &Found) -> String {
    // Quoted, as a sandbox can have chosen the names.
    format!(
        "this is taken for a plain folder. Git would use the files in {:?} with the git folder \
         {:?}, but nothing there shows that they belong together, and a sandbox could have made it \
         so. If you did, set GIT_WORK_TREE and GIT_DIR to these two",
        found.root, found.dir
    )
}

/// Where the `.git` of a folder leads, read as git does.
fn leads_to(root: &Path) -> Option<Found> {
    let link = root.join(".git");
    let dir =
        if link.is_dir() { link.canonicalize().ok()? } else { path_in(&link, b"gitdir: ", root)? };
    let common_dir = match dir.join("commondir") {
        file if file.symlink_metadata().is_ok() => path_in(&file, b"", &dir)?,
        _ => dir.clone(),
    };
    Some(Found { root: root.into(), dir, common_dir })
}

/// Only what is in the git folder counts if that is somewhere else: a sandbox could not write
/// it there.
fn is_own(found: &Found) -> bool {
    let Found { root, dir, common_dir } = found;
    if dir != common_dir {
        // A worktree, which its repository has a list of.
        return dir.parent() == Some(&common_dir.join("worktrees"))
            && path_in(&dir.join("gitdir"), b"", dir) == Some(root.join(".git"));
    }
    // A submodule has it in the repository that it is a part of, with the way back.
    dir.starts_with(root)
        || ["config", "config.worktree"].iter().any(|name| {
            let file = dir.join(name);
            let Some(file) = file.to_str().filter(|_| file.is_file()) else { return false };
            let args = ["config", "--file", file, "--get", "core.worktree"];
            let back = git(Path::new("/"), &args).ok();
            back.and_then(|back| dir.join(back).canonicalize().ok()).as_ref() == Some(root)
        })
}

/// The path that is all there is in a file, after some first word.
fn path_in(file: &Path, word: &[u8], folder: &Path) -> Option<PathBuf> {
    if !file.is_file() {
        return None; // a pipe would hold fsb up
    }
    let text = fs::read(file).ok()?;
    let path = text.strip_prefix(word)?.trim_ascii_end();
    folder.join(OsStr::from_bytes(path)).canonicalize().ok()
}

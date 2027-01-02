//! Finds the files that git takes orders from, by following its config.
use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::core::Result;
use crate::core::gitconfig::{Lead, lead, settings};
use crate::git::git;

/// More links than a system follows.
const MOST_LINKS: usize = 64;

/// All that the config of a repository leads to, and the links on the way there. That
/// includes what does not exist yet, and what is included only on some condition: the
/// sandbox could make the one, and meet the other by changing the branch.
pub fn leads(root: &Path, dir: &Path, common_dir: &Path) -> Result<Vec<PathBuf>> {
    let mut search = Search { root, files: Vec::new(), found: BTreeSet::new() };
    search.folder(&common_dir.join("hooks"))?;
    // What git obeys now. It names those of the system too, wherever they are.
    let list = git(root, &["config", "--list", "--show-origin", "-z"])?;
    let mut fields = list.split('\0');
    while let (Some(origin), Some(setting)) = (fields.next(), fields.next()) {
        match origin.strip_prefix("file:") {
            Some(file) => search.files.push(root.join(file)),
            // From a variable, which only says something for this one run of git.
            None => search.follow(root, setting)?,
        }
    }
    // Those that are missing or empty are not in that list.
    search.files.extend(of_user());
    search.files.extend([common_dir.join("config"), common_dir.join("config.worktree")]);
    search.files.push(dir.join("config.worktree"));
    let worktrees = fs::read_dir(common_dir.join("worktrees")).into_iter().flatten().flatten();
    search.files.extend(worktrees.map(|worktree| worktree.path().join("config.worktree")));

    let mut read = BTreeSet::new();
    while let Some(file) = search.files.pop() {
        if !read.insert(file.clone()) {
            continue;
        }
        search.found.extend(places(&file)?);
        if file.is_file() {
            let path = utf8(&file)?;
            let list = git(root, &["config", "--file", path, "--no-includes", "--list", "-z"])?;
            // Git goes by the folder of the path it was given, also if that is a link.
            let folder = file.parent().unwrap_or(root);
            for setting in list.split('\0') {
                search.follow(folder, setting)?;
            }
        }
    }
    for path in &search.found {
        utf8(path)?;
    }
    Ok(search.found.into_iter().collect())
}

struct Search<'a> {
    root: &'a Path,
    /// Config that is still to be read.
    files: Vec<PathBuf>,
    found: BTreeSet<PathBuf>,
}

impl Search<'_> {
    /// Goes where a setting leads, from a file of config in `folder`.
    fn follow(&mut self, folder: &Path, setting: &str) -> Result<()> {
        let leads = settings(setting).filter_map(|(name, value)| lead(name, value));
        for lead in leads.collect::<Vec<_>>() {
            match lead {
                Lead::Config(path) => {
                    self.files.extend(self.expand(&path).map(|path| folder.join(path)));
                }
                Lead::Folder(path) => {
                    if let Some(path) = self.expand(&path) {
                        self.folder(&self.root.join(path))?;
                    }
                }
                Lead::Command(words) => {
                    for (number, word) in words.iter().enumerate() {
                        // A program without a "/" is looked for on the PATH.
                        let program = number == 0;
                        if program && !word.contains('/') {
                            continue;
                        }
                        let Some(path) = self.expand(word).map(|path| self.root.join(path)) else {
                            continue;
                        };
                        // The sandbox could make a program that is missing. Of other words
                        // nobody knows if they are files until there is one.
                        let is_file = match fs::symlink_metadata(&path) {
                            Ok(_) => !path.is_dir(),
                            Err(_) => program,
                        };
                        if is_file {
                            self.found.extend(places(&path)?);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// A folder of hooks, or a template with one in it. Hooks are often links to scripts
    /// among the project's files.
    fn folder(&mut self, folder: &Path) -> Result<()> {
        self.found.extend(places(folder)?);
        for folder in [folder.to_path_buf(), folder.join("hooks")] {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                if entry.path().is_symlink() {
                    self.found.extend(places(&entry.path())?);
                }
            }
        }
        Ok(())
    }

    /// A path as git reads it. None if it can make nothing of it.
    fn expand(&self, path: &str) -> Option<PathBuf> {
        if !path.starts_with('~') && !path.starts_with("%(prefix)/") {
            return Some(path.into());
        }
        let args = ["config", "--type=path", "--default", path, "--get", "fsb.none"];
        git(self.root, &args).ok().map(PathBuf::from)
    }
}

/// The user's own config. It can be among the files of a project that holds such settings.
fn of_user() -> Vec<PathBuf> {
    let var = |name| env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    if let Some(file) = var("GIT_CONFIG_GLOBAL") {
        return vec![file];
    }
    let home = var("HOME").unwrap_or_default();
    let config = var("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    vec![config.join("git/config"), home.join(".gitconfig")]
}

/// Where a path leads, and each link on the way: who can change one of those decides what
/// is there. What does not exist is taken as it is written.
fn places(path: &Path) -> io::Result<Vec<PathBuf>> {
    let parts = |path: &Path| -> Vec<OsString> {
        let parts = path.components().rev().filter(|part| *part != Component::RootDir);
        parts.map(|part| part.as_os_str().to_os_string()).collect()
    };
    let (mut found, mut here) = (Vec::new(), PathBuf::from("/"));
    let mut ahead = parts(path);
    while let Some(part) = ahead.pop() {
        if part == ".." {
            here.pop();
            continue;
        }
        let next = here.join(&part);
        let Ok(target) = fs::read_link(&next) else {
            // With the name that it has: a system can take others for the same.
            here = next.canonicalize().unwrap_or(next);
            continue;
        };
        if found.len() == MOST_LINKS {
            return Err(io::Error::other(format!("{}: too many links", path.display())));
        }
        found.push(next);
        if target.is_absolute() {
            here = PathBuf::from("/");
        }
        ahead.extend(parts(&target));
    }
    found.push(here);
    Ok(found)
}

fn utf8(path: &Path) -> Result<&str> {
    Ok(path.to_str().ok_or_else(|| format!("{}: this path is not UTF-8", path.display()))?)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    /// Each pair of files, folders and links, and each path through them: the system itself
    /// says where it leads, and which links it goes by.
    #[test]
    fn finds_what_the_system_finds() {
        let top = env::temp_dir().join(format!("fsb-places-{}", std::process::id()));
        fs::create_dir(&top).unwrap();
        let top = top.canonicalize().unwrap();
        let root = top.join("r");
        let absolute = root.join("b").to_str().unwrap().to_string();
        let kinds = ["missing", "file", "folder", "a", "b", "a/c", "b/c", "../r/b", &absolute];
        let paths = ["a", "b", "a/c", "b/c", "a/d", "b/../a", "a/../b", "./a//c", "A", "a/C"];
        let (mut led, mut linked) = (0, 0);
        for (a, b) in kinds.iter().flat_map(|a| kinds.iter().map(move |b| (*a, *b))) {
            fs::create_dir(&root).unwrap();
            for (name, kind) in [("a", a), ("b", b)] {
                let at = root.join(name);
                match kind {
                    "missing" => {}
                    "file" => fs::write(at, "").unwrap(),
                    "folder" => {
                        fs::create_dir(&at).unwrap();
                        fs::write(at.join("c"), "").unwrap();
                    }
                    target => symlink(target, at).unwrap(),
                }
            }
            for path in paths {
                let case = format!("{path} where a is {a} and b is {b}");
                let found = places(&root.join(path));
                let was_missing = fs::metadata(root.join(path)).is_err();
                // Made now if it was missing, as the sandbox would.
                let opened = fs::OpenOptions::new().append(true).create(true).open(root.join(path));
                if let Ok(real) = root.join(path).canonicalize() {
                    let found = found.unwrap();
                    let (last, links) = found.split_last().unwrap();
                    // One that was missing has the name that it was asked for by.
                    assert_eq!(last.canonicalize().unwrap(), real, "{case}");
                    assert!(*last == real || path.contains(['A', 'C']), "{case}: {last:?}");
                    for link in [root.join("a"), root.join("b")].iter().filter(|l| l.is_symlink()) {
                        let target = fs::read_link(link).unwrap();
                        fs::remove_file(link).unwrap();
                        let needed = root.join(path).canonicalize().is_err();
                        symlink(target, link).unwrap();
                        let named = links.iter().any(|l| {
                            l.to_str().unwrap().eq_ignore_ascii_case(link.to_str().unwrap())
                        });
                        assert_eq!(named, needed, "{case}: {link:?}");
                        linked += usize::from(needed);
                    }
                    led += 1;
                    if was_missing && opened.is_ok() {
                        fs::remove_file(real).unwrap();
                    }
                }
            }
            fs::remove_dir_all(&root).unwrap();
        }
        fs::remove_dir_all(&top).unwrap();
        assert!(led > 150 && linked > 30, "{led} {linked}");
    }
}

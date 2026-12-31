//! Fills a project's home before a run with what the user wants in all of them.
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::hash::{DefaultHasher, Hasher};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use super::folder::Folder;
use crate::core::{Policy, Result};

const COPIED: &str = "copied";
const NO_LIMIT: u64 = u64::MAX - 1;

/// Copies into a home what is new or changed in the user's setup since the last run, and
/// removes what is no longer in it. What did not change is left as it is in the home:
/// programs keep choices in the same files, such as the folders that you trust.
pub fn set_up(policy: &Policy) -> Result<()> {
    let home = &policy.home;
    let wrong = |path: &Path, error: io::Error| {
        format!(
            "could not set up {}: {error}. If something in the sandbox broke its home, delete {}",
            path.display(),
            home.display()
        )
    };
    let state = own_folder(&policy.state)?;
    state.lock()?;
    let mut setup = BTreeMap::new();
    for path in files_in(&policy.setup)? {
        let from = policy.setup.join(&path);
        let read = fs::read(&from).and_then(|bytes| Ok((bytes, fs::metadata(&from)?.mode())));
        let file = read.map_err(|error| format!("could not read {}: {error}", from.display()))?;
        setup.insert(path, file);
    }
    let before = state.read(Path::new(COPIED), NO_LIMIT)?.unwrap_or_default();
    let before: BTreeMap<PathBuf, &[u8]> = before
        .split(|byte| *byte == 0)
        .filter_map(|entry| entry.split_at_checked(MARK))
        .map(|(mark, path)| (OsStr::from_bytes(path).into(), mark))
        .collect();
    let remember = |marks: &BTreeMap<&PathBuf, &[u8]>| {
        let entry =
            |(path, mark): (&&PathBuf, &&[u8])| [*mark, path.as_os_str().as_bytes()].concat();
        let entries: Vec<_> = marks.iter().map(entry).collect();
        state.write(Path::new(COPIED), &entries.join(&0), 0o600)
    };
    let marks: BTreeMap<_, _> =
        setup.iter().map(|(path, (bytes, _))| (path, mark(bytes))).collect();
    // Before it copies any, so that none is forgotten if fsb is killed. The new ones have no
    // mark yet, so the next run copies them again then.
    let mut all: BTreeMap<_, _> = marks.keys().map(|path| (*path, &[b'-'; MARK][..])).collect();
    all.extend(before.iter().map(|(path, mark)| (path, *mark)));
    remember(&all)?;
    let folder = Folder::open(home).map_err(|error| wrong(home, error))?;
    for path in before.keys().filter(|path| !setup.contains_key(*path)) {
        folder.remove(path).map_err(|error| wrong(&home.join(path), error))?;
    }
    for (path, (bytes, mode)) in &setup {
        let is_there = || matches!(folder.read(path, NO_LIMIT), Ok(Some(_)));
        if before.get(path) != Some(&&marks[path][..]) || !is_there() {
            let written = folder.write(path, bytes, mode & 0o777 | 0o600);
            written.map_err(|error| wrong(&home.join(path), error))?;
        }
    }
    remember(&marks.iter().map(|(path, mark)| (*path, &mark[..])).collect())?;
    // Without one, zsh asks its questions for new users each time.
    let zshrc = Path::new(".zshrc");
    let is_zsh = policy.command.first().is_some_and(|program| Path::new(program).ends_with("zsh"));
    if is_zsh && matches!(folder.read(zshrc, NO_LIMIT), Ok(None)) {
        let text = b"# To have your own in each project, put it in ~/.fsb/setup, outside.\n";
        folder.write(zshrc, text, 0o600).map_err(|error| wrong(&home.join(zshrc), error))?;
    }
    Ok(())
}

const MARK: usize = 16;

/// Tells if a file of the user's has changed.
fn mark(bytes: &[u8]) -> [u8; MARK] {
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    let mut mark = [0; MARK];
    mark.copy_from_slice(format!("{:016x}", hasher.finish()).as_bytes());
    mark
}

/// The files in a folder of the user's, by their path from there. It follows links, as
/// users link their setup together.
fn files_in(root: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    list(root, Path::new(""), &mut Vec::new(), &mut found)
        .map_err(|error| format!("could not read {}: {error}", root.display()))?;
    Ok(found)
}

fn list(
    root: &Path,
    path: &Path,
    around: &mut Vec<(u64, u64)>,
    found: &mut Vec<PathBuf>,
) -> io::Result<()> {
    let is = match fs::metadata(root.join(path)) {
        // There is no setup, or a link leads nowhere.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        is => is?,
    };
    if is.is_file() {
        found.push(path.into());
    }
    // Not back into a folder that it is in already.
    if !is.is_dir() || around.contains(&(is.dev(), is.ino())) {
        return Ok(());
    }
    around.push((is.dev(), is.ino()));
    for entry in fs::read_dir(root.join(path))? {
        list(root, &path.join(entry?.file_name()), around, found)?;
    }
    around.pop();
    Ok(())
}

/// A folder of fsb's own, which no sandbox can reach.
fn own_folder(path: &Path) -> io::Result<Folder> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    Folder::open(path)
}

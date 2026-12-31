//! Linux can keep a file as it is, but not keep one from being made. So files that must
//! not be made are taken away as soon as they are, and once more when all has ended. The
//! place of a repository is held instead, so that there is no moment when it is there.
use std::ffi::{CString, OsStr};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use super::place::Place;
use crate::core::Access;
use crate::platform::watch;

pub struct Guard {
    root: PathBuf,
    missing: Vec<PathBuf>,
    taken: Arc<Mutex<Vec<PathBuf>>>,
    _places: Vec<Place>,
}

impl Guard {
    pub fn start(files: &[Access]) -> io::Result<Self> {
        let mut places = Vec::new();
        for access in files {
            if let Access::KeepAll(path) = access
                && path.ends_with(".git")
            {
                places.extend(Place::hold(path)?);
            }
        }
        let missing = files.iter().filter_map(|access| match access {
            Access::Keep(path) | Access::KeepAll(path) => {
                fs::symlink_metadata(path).is_err().then(|| path.clone())
            }
            _ => None,
        });
        let guard = Self {
            root: PathBuf::from("/"),
            missing: missing.collect(),
            taken: Arc::default(),
            _places: places,
        };
        guard.watch()?;
        Ok(guard)
    }

    fn watch(&self) -> io::Result<()> {
        // The user has been told of the folders that cannot be watched: see kept_files in
        // detection.rs. Those are looked at when all has ended.
        let (mut events, _) = watch(self.missing.iter().filter_map(|path| path.parent()))?;
        let (root, missing, taken) =
            (self.root.clone(), self.missing.clone(), Arc::clone(&self.taken));
        thread::spawn(move || {
            let mut buffer = [0; 4096];
            while events.read(&mut buffer).is_ok_and(|count| count > 0) {
                sweep(&root, &missing, &taken);
            }
        });
        Ok(())
    }

    /// Looks a last time, and says what was taken away and what could not be.
    pub fn finish(&self) -> Vec<String> {
        let stuck = sweep(&self.root, &self.missing, &self.taken);
        let mut taken = self.taken.lock().unwrap_or_else(|e| e.into_inner()).clone();
        taken.sort();
        taken.dedup();
        let taken = taken
            .iter()
            .map(|path| format!("removed {}, which the sandbox may not make", path.display()));
        let stuck = stuck.iter().map(|(path, error)| {
            format!(
                "WARNING: {} could not be removed ({error}). The sandbox may not make it, and \
                 your own programs could obey it: remove it before you go on",
                path.display()
            )
        });
        taken.chain(stuck).collect()
    }
}

/// Takes away what is there, and returns what could not be.
fn sweep(
    root: &Path,
    missing: &[PathBuf],
    taken: &Mutex<Vec<PathBuf>>,
) -> Vec<(PathBuf, io::Error)> {
    let mut stuck = Vec::new();
    for path in missing {
        match remove(root, path) {
            Ok(()) => taken.lock().unwrap_or_else(|e| e.into_inner()).push(path.clone()),
            // It, or a folder on the way to it, is not there.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => stuck.push((path.clone(), error)),
        }
    }
    stuck
}

/// Removes a path without following links on the way: the sandbox could put one there
/// that leads to a file of the user's. The sandbox can also have locked a folder.
fn remove(root: &Path, path: &Path) -> io::Result<()> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let mut folder = open(root)?;
    for part in parent.components() {
        if let Component::Normal(part) = part {
            folder = unlocked(&folder, || open(&within(&folder, part)))?;
        }
    }
    let path = within(&folder, name);
    let is_folder = unlocked(&folder, || fs::symlink_metadata(&path))?.is_dir();
    let removed = unlocked(&folder, || match is_folder {
        true => fs::remove_dir_all(&path),
        false => fs::remove_file(&path),
    });
    match removed {
        // Something in it is locked. To unlock all of that, while the sandbox can still put
        // links in it, would not be safe. Under another name nothing obeys it.
        Err(error) if is_folder && error.kind() != io::ErrorKind::NotFound => {
            set_aside(&folder, name).map_err(|_| error)
        }
        removed => removed,
    }
}

/// Opens a folder only to go on from it, which needs no permission to read it.
fn open(path: &Path) -> io::Result<File> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let flags = libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // Not with OpenOptions: it leaves out O_PATH with musl.
    // SAFETY: the path is a terminated string; the descriptor is owned from here on.
    unsafe {
        let fd = libc::open(path.as_ptr(), flags);
        if fd < 0 { Err(io::Error::last_os_error()) } else { Ok(File::from_raw_fd(fd)) }
    }
}

fn within(folder: &File, name: &OsStr) -> PathBuf {
    itself(folder).join(name)
}

/// A path to an open folder that nobody can put another folder in the place of.
fn itself(folder: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", folder.as_raw_fd()))
}

/// Does something in a folder. If that is not permitted, it does it again once the
/// folder's owner, who is the user, may do all in it.
fn unlocked<T>(folder: &File, act: impl Fn() -> io::Result<T>) -> io::Result<T> {
    match act() {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            let path = itself(folder);
            let mode = fs::metadata(&path)?.mode();
            fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777 | 0o700))
                .map_err(|_| error)?;
            act()
        }
        done => done,
    }
}

fn set_aside(folder: &File, name: &OsStr) -> io::Result<()> {
    let from = within(folder, name);
    let mut result = Ok(());
    for number in 0..100 {
        let mut aside = name.to_os_string();
        aside.push(format!(".removed-by-fsb-{}-{number}", std::process::id()));
        // Fails if there is a folder of that name with something in it.
        result = fs::rename(&from, within(folder, &aside));
        if result.is_ok() {
            break;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each way to lock the folder, what is made in it, and what is in that.
    #[test]
    fn takes_away_whatever_the_locks() {
        let root = std::env::temp_dir().join(format!("fsb-guard-{}", std::process::id()));
        let lock = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        const MODES: [u32; 5] = [0, 0o300, 0o400, 0o500, 0o700];
        for (outer, made, inner) in MODES
            .into_iter()
            .flat_map(|a| MODES.into_iter().flat_map(move |b| MODES.map(|c| (a, b, c))))
        {
            let folder = root.join("project/.claude");
            let path = folder.join("hooks");
            fs::create_dir_all(path.join("in")).unwrap();
            fs::write(path.join("in/file"), "").unwrap();
            lock(&path.join("in"), inner);
            lock(&path, made);
            lock(&folder, outer);
            let taken = Mutex::default();
            let stuck = sweep(Path::new("/"), std::slice::from_ref(&path), &taken);
            assert!(stuck.is_empty(), "{outer:o} {made:o} {inner:o}: {stuck:?}");
            assert_eq!(taken.lock().unwrap().len(), 1, "{outer:o} {made:o} {inner:o}");
            lock(&folder, 0o700);
            assert!(fs::symlink_metadata(&path).is_err(), "{outer:o} {made:o} {inner:o}");
            let unlock =
                std::process::Command::new("chmod").args(["-R", "700"]).arg(&root).status();
            assert!(unlock.unwrap().success());
            fs::remove_dir_all(&root).unwrap();
        }
    }

    #[test]
    fn follows_no_link_to_what_is_the_users() {
        let root = std::env::temp_dir().join(format!("fsb-guard-link-{}", std::process::id()));
        fs::create_dir_all(root.join("mine")).unwrap();
        fs::create_dir(root.join("project")).unwrap();
        fs::write(root.join("mine/hooks"), "").unwrap();
        fs::set_permissions(root.join("mine"), fs::Permissions::from_mode(0o500)).unwrap();
        std::os::unix::fs::symlink(root.join("mine"), root.join("project/.claude")).unwrap();
        let taken = Mutex::default();
        let stuck = sweep(Path::new("/"), &[root.join("project/.claude/hooks")], &taken);
        assert!(taken.lock().unwrap().is_empty() && stuck.len() == 1, "{stuck:?}");
        assert!(root.join("mine/hooks").exists());
        assert_eq!(fs::metadata(root.join("mine")).unwrap().mode() & 0o777, 0o500);
        fs::set_permissions(root.join("mine"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }
}

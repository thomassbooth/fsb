//! Linux can keep a file as it is, but not keep one from being made. So files that must
//! not be made are taken away as soon as they are, and once more when all has ended. The
//! place of a repository is held instead, so that there is no moment when it is there.
use std::ffi::{CString, OsStr};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use super::place::Place;
use crate::policy::Access;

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
        // SAFETY: takes a plain value; the descriptor is owned from here on.
        let mut events = unsafe {
            let fd = libc::inotify_init1(libc::IN_CLOEXEC);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            File::from_raw_fd(fd)
        };
        for folder in self.missing.iter().filter_map(|path| path.parent()) {
            let folder = CString::new(folder.as_os_str().as_bytes())?;
            // SAFETY: the path is a terminated string. A missing folder is not watched.
            unsafe {
                libc::inotify_add_watch(
                    events.as_raw_fd(),
                    folder.as_ptr(),
                    libc::IN_CREATE | libc::IN_MOVED_TO,
                );
            }
        }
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

    /// Looks a last time, and returns what was taken away.
    pub fn finish(&self) -> Vec<PathBuf> {
        sweep(&self.root, &self.missing, &self.taken);
        let mut taken = self.taken.lock().unwrap_or_else(|e| e.into_inner()).clone();
        taken.sort();
        taken.dedup();
        taken
    }
}

fn sweep(root: &Path, missing: &[PathBuf], taken: &Mutex<Vec<PathBuf>>) {
    for path in missing {
        if fs::symlink_metadata(path).is_ok() && remove(root, path).is_ok() {
            taken.lock().unwrap_or_else(|e| e.into_inner()).push(path.clone());
        }
    }
}

/// Removes a path without following links on the way: the sandbox could put one there
/// that leads to a file of the user's.
fn remove(root: &Path, path: &Path) -> io::Result<()> {
    let open = |path: &Path| {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)
    };
    let within = |folder: &File, name: &OsStr| {
        PathBuf::from(format!("/proc/self/fd/{}", folder.as_raw_fd())).join(name)
    };
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    let mut folder = open(root)?;
    for part in parent.components() {
        if let Component::Normal(part) = part {
            folder = open(&within(&folder, part))?;
        }
    }
    let path = within(&folder, name);
    if fs::symlink_metadata(&path)?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

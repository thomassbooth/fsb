//! Holds the place of a folder that must not be made, with an empty one that the sandbox
//! gets read-only. Several runs can hold the same one, and the last removes it.
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::platform::can_be_opened_up;

pub struct Place {
    path: PathBuf,
    /// Has a lock that runs share while they need the folder, and that the kernel lets go
    /// of if fsb is killed. A folder that is left then goes with the next run.
    folder: File,
}

impl Place {
    /// None if there is something in that place already, or none can be made there.
    pub fn hold(path: &Path) -> io::Result<Option<Self>> {
        loop {
            match fs::create_dir(path) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    let is_folder = fs::symlink_metadata(path).is_ok_and(|found| found.is_dir());
                    if !is_folder && fs::symlink_metadata(path).is_ok() {
                        return Ok(None);
                    }
                }
                Err(error)
                    if [io::ErrorKind::PermissionDenied, io::ErrorKind::ReadOnlyFilesystem]
                        .contains(&error.kind()) =>
                {
                    // The sandbox could make the folder writable, and then a repository.
                    return match path.parent() {
                        Some(folder) if can_be_opened_up(folder) => Err(error),
                        _ => Ok(None),
                    };
                }
                made => made?,
            }
            let flags = libc::O_DIRECTORY | libc::O_NOFOLLOW;
            let folder = match OpenOptions::new().read(true).custom_flags(flags).open(path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                folder => folder?,
            };
            lock(&folder, libc::LOCK_SH)?;
            // The last run may have removed it before the lock was ours.
            let (locked, now) = (folder.metadata()?, fs::symlink_metadata(path));
            if now.is_ok_and(|now| (now.dev(), now.ino()) == (locked.dev(), locked.ino())) {
                return Ok(Some(Self { path: path.to_path_buf(), folder }));
            }
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        // Fails while another run holds it, whose sandbox would be open without it.
        if lock(&self.folder, libc::LOCK_EX | libc::LOCK_NB).is_ok() {
            // Only if it is empty: the user can have made a repository in it by now.
            let _ = fs::remove_dir(&self.path);
        }
    }
}

fn lock(folder: &File, how: libc::c_int) -> io::Result<()> {
    loop {
        // SAFETY: takes plain values.
        if unsafe { libc::flock(folder.as_raw_fd(), how) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three runs begin and end, and the user makes a repository at some point or never,
    /// in every order.
    #[test]
    fn lasts_as_long_as_a_run_needs_it_and_never_takes_a_repository() {
        let dir = std::env::temp_dir().join(format!("fsb-place-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join(".git");
        let mut orders = 0;
        // Each digit is a run, whose second turn is its end, or 3 for the user.
        for code in 0..4usize.pow(7) {
            let order: Vec<_> = (0..7).map(|i| code / 4usize.pow(i) % 4).collect();
            let count = |who| order.iter().filter(|turn| **turn == who).count();
            if (0..3).any(|run| count(run) != 2) {
                continue;
            }
            orders += 1;
            for user in [true, false] {
                let mut runs = [None, None, None];
                let mut repository = false;
                for turn in &order {
                    match runs.get_mut(*turn) {
                        Some(run @ None) => *run = Some(Place::hold(&path).unwrap().unwrap()),
                        Some(run) => *run = None,
                        None if user => {
                            let _ = fs::create_dir(&path);
                            fs::write(path.join("HEAD"), "").unwrap();
                            repository = true;
                        }
                        None => {}
                    }
                    let held = runs.iter().any(Option::is_some);
                    assert_eq!(path.exists(), held || repository, "{order:?}");
                    assert_eq!(path.join("HEAD").exists(), repository, "{order:?}");
                }
                let _ = fs::remove_dir_all(&path);
            }
        }
        assert_eq!(orders, 630);
        fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn leaves_what_is_there() {
        let path = std::env::temp_dir().join(format!("fsb-place-link-{}", std::process::id()));
        std::os::unix::fs::symlink("/", &path).unwrap();
        assert!(Place::hold(&path).unwrap().is_none());
        fs::remove_file(&path).unwrap();
    }
}

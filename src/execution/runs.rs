//! The names of runs. Each that is up has a folder of its name, with the socket on which its
//! keeper lets others join. No sandbox can read that folder: see `core::build`.
use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use crate::core::Result;

const SOCKET: &str = "socket";

/// A name that is taken, for as long as this is there. If the keeper is killed, the system
/// lets go of the lock, and the next run of that name takes over the folder.
pub struct Name {
    path: PathBuf,
    /// Has the lock, which goes when this is closed.
    _folder: File,
}

impl Name {
    /// From here on others can connect. They wait until the keeper listens to them.
    pub fn take(runs: &Path, name: &str) -> Result<(Self, UnixListener)> {
        own_folder(runs)?;
        let path = runs.join(name);
        let taken = loop {
            match DirBuilder::new().mode(0o700).create(&path) {
                Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error.into()),
                _ => {}
            }
            let folder = match open(&path) {
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                folder => folder?,
            };
            if !lock(&folder)? {
                return Err(format!(
                    "a run with the name {name} is up already. To start the command in it, use \
                     --join {name}"
                )
                .into());
            }
            // The last run may have removed it before the lock was ours.
            let (locked, now) = (folder.metadata()?, fs::symlink_metadata(&path));
            if now.is_ok_and(|now| (now.dev(), now.ino()) == (locked.dev(), locked.ino())) {
                break Self { path, _folder: folder };
            }
        };
        let listener = within(&taken.path, || {
            match fs::remove_file(SOCKET) {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            UnixListener::bind(SOCKET)
        })?;
        Ok((taken, listener))
    }
}

impl Drop for Name {
    fn drop(&mut self) {
        // While the lock is ours. Nothing is left to do where it fails: the next run of the
        // name can take the folder as it is.
        let _ = fs::remove_file(self.path.join(SOCKET));
        let _ = fs::remove_dir(&self.path);
    }
}

/// Connects to the keeper of a run.
pub fn find(runs: &Path, name: &str) -> Result<UnixStream> {
    within(&runs.join(name), || UnixStream::connect(SOCKET)).map_err(|error| {
        match error.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
                format!("no run with the name {name} is up. To start one, use --name {name}")
            }
            _ => format!("could not join {name}: {error}"),
        }
        .into()
    })
}

/// Does something in a folder, as the path of a socket has a limit of about 100 bytes, which
/// one in a home folder can pass. Only for while there is one thread.
fn within<T>(folder: &Path, act: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let back = open(Path::new("."))?;
    env::set_current_dir(folder)?;
    let done = act();
    // SAFETY: an open descriptor.
    if unsafe { libc::fchdir(back.as_raw_fd()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    done
}

/// Makes a folder that only its owner can look into, and sees to it that it is one.
fn own_folder(path: &Path) -> Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    let folder = open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let found = folder.metadata()?;
    // SAFETY: always succeeds.
    if found.uid() != unsafe { libc::geteuid() } || found.mode() & 0o077 != 0 {
        return Err(format!(
            "{} has to be yours, and closed to others, as who can open it can run commands in \
             your sandboxes: chmod 700 it",
            path.display()
        )
        .into());
    }
    Ok(())
}

fn open(path: &Path) -> io::Result<File> {
    let flags = libc::O_DIRECTORY | libc::O_NOFOLLOW;
    OpenOptions::new().read(true).custom_flags(flags).open(path)
}

/// False if another has it.
fn lock(folder: &File) -> io::Result<bool> {
    loop {
        // SAFETY: takes plain values.
        if unsafe { libc::flock(folder.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        match error.kind() {
            ErrorKind::Interrupted => {}
            ErrorKind::WouldBlock => return Ok(false),
            _ => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// The folder that a process is in is the same for all its threads.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    /// Whether it comes to be so. Other tests start programs meanwhile, and until such a one
    /// begins it holds what is open here, as if a keeper that was killed lived on.
    fn soon(is_so: impl Fn() -> bool) -> bool {
        (0..200).any(|_| {
            is_so() || {
                std::thread::sleep(std::time::Duration::from_millis(5));
                false
            }
        })
    }

    /// Two runs of one name begin, and end or are killed, in every order.
    #[test]
    fn a_name_is_of_one_run_at_a_time_and_free_once_that_is_over() {
        #[derive(Clone, Copy, Debug)]
        enum Turn {
            Begin(usize),
            End(usize),
            Killed(usize),
        }
        use Turn::*;
        const TURNS: [Turn; 6] = [Begin(0), Begin(1), End(0), End(1), Killed(0), Killed(1)];
        let _turn = ONE_AT_A_TIME.lock();
        let runs = env::temp_dir().join(format!("fsb-runs-{}", std::process::id()));
        for code in 0..TURNS.len().pow(4) {
            let order: Vec<_> = (0..4).map(|i| TURNS[code / 6usize.pow(i) % 6]).collect();
            let mut up = [None, None];
            for turn in &order {
                match *turn {
                    Begin(run) => {
                        if up.iter().any(Option::is_some) {
                            assert!(Name::take(&runs, "a").is_err(), "{order:?}");
                            continue;
                        }
                        let taken = std::cell::RefCell::new(None);
                        let take = || {
                            *taken.borrow_mut() = Name::take(&runs, "a").ok();
                            taken.borrow().is_some()
                        };
                        assert!(soon(take), "{order:?}");
                        up[run] = taken.into_inner();
                    }
                    End(run) => up[run] = None,
                    // The system closes what it had, and nothing is removed.
                    Killed(run) => {
                        if let Some((name, _listener)) = up[run].take() {
                            // SAFETY: the descriptor is open, and forgotten just after.
                            unsafe { libc::close(name._folder.as_raw_fd()) };
                            std::mem::forget(name);
                        }
                    }
                }
                let is_up = up.iter().any(Option::is_some);
                assert!(soon(|| find(&runs, "a").is_ok() == is_up), "{order:?}");
            }
            drop(up);
            let _ = fs::remove_dir_all(&runs);
        }
    }

    #[test]
    fn only_a_folder_that_is_closed_to_others_will_do() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let _turn = ONE_AT_A_TIME.lock();
        let root = env::temp_dir().join(format!("fsb-runs-own-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let (open, link) = (root.join("open"), root.join("link"));
        fs::create_dir(&open).unwrap();
        fs::set_permissions(&open, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(Name::take(&open, "a").is_err());
        fs::set_permissions(&open, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&open, &link).unwrap();
        assert!(Name::take(&link, "a").is_err());
        assert!(Name::take(&open, "a").is_ok());
        fs::remove_dir_all(&root).unwrap();
    }
}

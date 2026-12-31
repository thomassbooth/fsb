//! A folder that the sandbox can write to, used from outside its sandbox. The sandbox could put
//! a link there that leads to your own files, so nothing here ever follows one.
use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path};

const FOLDER: libc::c_int = libc::O_RDONLY | libc::O_DIRECTORY;

pub struct Folder(File);

impl Folder {
    /// The folders on the way to this one must be out of the sandbox's reach.
    pub fn open(path: &Path) -> io::Result<Self> {
        let mut options = File::options();
        options.read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
        Ok(Self(options.open(path)?))
    }

    /// The folder that a file is in, by the file's path from here, and the file's name.
    pub fn parent<'a>(&self, path: &'a Path, make: bool) -> io::Result<(Self, &'a OsStr)> {
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let mut folder = Self(self.0.try_clone()?);
        for part in path.parent().into_iter().flat_map(Path::components) {
            let Component::Normal(part) = part else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            if make {
                folder.make(part)?;
            }
            folder = Self(folder.at(part, FOLDER, 0)?);
        }
        Ok((folder, name))
    }

    /// Waits until no other run has it locked. The lock goes when this is dropped.
    pub fn lock(&self) -> io::Result<()> {
        self.0.lock()
    }

    /// None if there is no such file. An error if it is anything but a plain file, or is
    /// larger than any that fsb has a use for.
    pub fn read(&self, path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
        let read = || {
            let (folder, name) = self.parent(path, false)?;
            // Without waiting, as it could be a pipe that nobody writes to.
            let file = folder.at(name, libc::O_RDONLY | libc::O_NONBLOCK, 0)?;
            if !file.metadata()?.is_file() {
                return Err(io::Error::other("it is not a plain file"));
            }
            let mut bytes = Vec::new();
            file.take(limit + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > limit {
                return Err(io::Error::other("it is too large"));
            }
            Ok(bytes)
        };
        match read() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            read => read.map(Some),
        }
    }

    /// Puts a new file in the place of the old one, so that nobody sees half of it, and a
    /// link that was there is gone and not written through.
    pub fn write(&self, path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
        let (folder, name) = self.parent(path, true)?;
        let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
        let mut number = 0;
        let (new, mut file) = loop {
            let new = format!(".fsb-{}-{number}", std::process::id());
            match folder.at(new.as_ref(), flags, mode) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists && number < 100 => {
                    number += 1;
                }
                file => break (new, file?),
            }
        };
        let written = file.write_all(bytes).and_then(|()| {
            let (from, to) = (CString::new(new.as_str())?, CString::new(name.as_bytes())?);
            let fd = folder.0.as_raw_fd();
            // SAFETY: both are terminated strings, and the descriptor is open.
            done(unsafe { libc::renameat(fd, from.as_ptr(), fd, to.as_ptr()) })
        });
        if written.is_err() {
            let _ = folder.unlink(new.as_ref(), 0);
        }
        written
    }

    /// Removes a file, and the folders on the way to it that are then empty.
    pub fn remove(&self, path: &Path) -> io::Result<()> {
        let gone = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
        match self.parent(path, false).and_then(|(folder, name)| folder.unlink(name, 0)) {
            Err(error) if !gone(&error) => return Err(error),
            _ => {}
        }
        for path in path.ancestors().skip(1).filter(|path| path.file_name().is_some()) {
            let removed = self
                .parent(path, false)
                .and_then(|(folder, name)| folder.unlink(name, libc::AT_REMOVEDIR));
            // It has something else in it, and so do those around it.
            if removed.is_err_and(|error| !gone(&error)) {
                break;
            }
        }
        Ok(())
    }

    fn make(&self, name: &OsStr) -> io::Result<()> {
        let name = CString::new(name.as_bytes())?;
        // SAFETY: a terminated string and an open descriptor.
        match done(unsafe { libc::mkdirat(self.0.as_raw_fd(), name.as_ptr(), 0o700) }) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            made => made,
        }
    }

    fn at(&self, name: &OsStr, flags: libc::c_int, mode: u32) -> io::Result<File> {
        let name = CString::new(name.as_bytes())?;
        let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: a terminated string and an open descriptor; the new one is owned from
        // here on.
        unsafe {
            let fd = libc::openat(self.0.as_raw_fd(), name.as_ptr(), flags, mode as libc::c_uint);
            if fd < 0 { Err(io::Error::last_os_error()) } else { Ok(File::from_raw_fd(fd)) }
        }
    }

    fn unlink(&self, name: &OsStr, flags: libc::c_int) -> io::Result<()> {
        let name = CString::new(name.as_bytes())?;
        // SAFETY: a terminated string and an open descriptor.
        done(unsafe { libc::unlinkat(self.0.as_raw_fd(), name.as_ptr(), flags) })
    }
}

fn done(result: libc::c_int) -> io::Result<()> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    /// A link in each place of a path, to a file or folder of the user's, or to nothing.
    #[test]
    fn no_link_leads_out() {
        let root = std::env::temp_dir().join(format!("fsb-folder-{}", std::process::id()));
        for place in ["a", "a/b", "a/b/file"] {
            for target in ["mine", "mine/b", "mine/file", "mine/nothing"] {
                let home = root.join("home");
                fs::create_dir_all(root.join("mine/b")).unwrap();
                for file in ["mine/file", "mine/b/file"] {
                    fs::write(root.join(file), "mine").unwrap();
                }
                fs::create_dir_all(home.join(place).parent().unwrap()).unwrap();
                symlink(root.join(target), home.join(place)).unwrap();
                let (folder, path) = (Folder::open(&home).unwrap(), Path::new("a/b/file"));
                let case = format!("{place} to {target}");
                assert!(folder.read(path, 9).is_err(), "{case}");
                let written = folder.write(path, b"new", 0o600).is_ok();
                assert_eq!(written, place == "a/b/file", "{case}");
                let _ = folder.remove(path);
                let mine = |file: &str| fs::read_to_string(root.join(file)).unwrap();
                assert_eq!(
                    (mine("mine/file"), mine("mine/b/file")),
                    ("mine".into(), "mine".into())
                );
                assert_eq!(fs::read_dir(root.join("mine")).unwrap().count(), 2, "{case}");
                assert_eq!(fs::read_dir(root.join("mine/b")).unwrap().count(), 1, "{case}");
                fs::remove_dir_all(&root).unwrap();
            }
        }
    }

    #[test]
    fn reads_only_plain_files_of_a_sensible_size() {
        let root = std::env::temp_dir().join(format!("fsb-plain-{}", std::process::id()));
        fs::create_dir_all(root.join("folder")).unwrap();
        let pipe = CString::new(root.join("pipe").as_os_str().as_bytes()).unwrap();
        // SAFETY: a terminated string.
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        let folder = Folder::open(&root).unwrap();
        folder.write(Path::new("file"), b"1234", 0o600).unwrap();
        let read = |name: &str, limit| folder.read(Path::new(name), limit);
        assert_eq!(read("file", 4).unwrap().unwrap(), b"1234");
        assert!(read("nothing", 4).unwrap().is_none());
        assert!(read("file", 3).is_err() && read("pipe", 4).is_err() && read("folder", 4).is_err());
        fs::remove_dir_all(&root).unwrap();
    }
}

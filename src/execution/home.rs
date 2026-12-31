//! Fills an agent's home before a run, and shares its login with the agent's other homes.
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::folder::Folder;
use crate::core::{AgentFiles, Login, Result, Sync, sync};

const LOGIN: &str = "login.json";
const COPIED: &str = "copied";

/// Copies the user's setup into a home. What is in the setup counts at every run, and what
/// the user has taken out of it since the last run goes from the home too.
pub fn set_up(home: &Path, files: &AgentFiles) -> Result<()> {
    let wrong = |path: &Path, error: io::Error| {
        format!(
            "could not set up {}: {error}. If the agent broke its home, delete {}",
            path.display(),
            home.display()
        )
    };
    let state = own_folder(&files.state)?;
    state.lock()?;
    let mut setup = Vec::new();
    if files.setup.exists() {
        list(&files.setup, Path::new(""), &mut Vec::new(), &mut setup)
            .map_err(|error| format!("could not read {}: {error}", files.setup.display()))?;
    }
    // An old login there would replace the one that is shared.
    setup.retain(|path| files.login.is_none_or(|login| *path != login.path()));
    let before = state.read(Path::new(COPIED), u64::MAX - 1)?.unwrap_or_default();
    let before = before.split(|byte| *byte == 0).filter(|path| !path.is_empty());
    let gone: Vec<_> = before
        .map(|path| PathBuf::from(OsStr::from_bytes(path)))
        .filter(|path| !setup.contains(path))
        .collect();
    let remember = |paths: &[&PathBuf]| {
        let paths: Vec<_> = paths.iter().map(|path| path.as_os_str().as_bytes()).collect();
        state.write(Path::new(COPIED), &paths.join(&0), 0o600)
    };
    // Before it copies any, so that none is forgotten if fsb is killed.
    remember(&setup.iter().chain(&gone).collect::<Vec<_>>())?;
    let folder = Folder::open(home).map_err(|error| wrong(home, error))?;
    for path in &gone {
        folder.remove(path).map_err(|error| wrong(&home.join(path), error))?;
    }
    for path in &setup {
        let from = files.setup.join(path);
        let read = fs::read(&from).and_then(|bytes| Ok((bytes, fs::metadata(&from)?.mode())));
        let (bytes, mode) =
            read.map_err(|error| format!("could not read {}: {error}", from.display()))?;
        folder
            .write(path, &bytes, mode & 0o777 | 0o600)
            .map_err(|error| wrong(&home.join(path), error))?;
    }
    remember(&setup.iter().collect::<Vec<_>>())?;
    Ok(())
}

/// The files in a folder of the user's, by their path from there. It follows links, as
/// users link their setup together, but not back into a folder that it is in already.
fn list(
    root: &Path,
    inside: &Path,
    around: &mut Vec<(u64, u64)>,
    found: &mut Vec<PathBuf>,
) -> io::Result<()> {
    let is = fs::metadata(root.join(inside))?;
    if around.contains(&(is.dev(), is.ino())) {
        return Ok(());
    }
    around.push((is.dev(), is.ino()));
    for entry in fs::read_dir(root.join(inside))? {
        let path = inside.join(entry?.file_name());
        match fs::metadata(root.join(&path)) {
            Ok(is) if is.is_dir() => list(root, &path, around, found)?,
            Ok(is) if is.is_file() => found.push(path),
            // A link that leads nowhere, or something like a socket.
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    around.pop();
    Ok(())
}

/// Keeps the login in a home and the shared one the same while a run lasts.
pub struct SharedLogin {
    files: LoginFiles,
    stop: Sender<()>,
    thread: JoinHandle<io::Result<()>>,
}

#[derive(Clone)]
struct LoginFiles {
    login: Login,
    home: PathBuf,
    /// Has the login that the home and the shared one had when they were last the same.
    state: PathBuf,
    shared: PathBuf,
}

impl SharedLogin {
    /// None if fsb does not know where this agent keeps its login.
    pub fn start(home: &Path, files: &AgentFiles) -> Result<Option<Self>> {
        let Some(login) = files.login else { return Ok(None) };
        own_folder(&files.shared)?;
        let files = LoginFiles {
            login,
            home: home.into(),
            state: files.state.clone(),
            shared: files.shared.clone(),
        };
        if let Err(error) = files.sync(true) {
            eprintln!("fsb: {}", unshared(&error));
        }
        let (stop, stopped) = mpsc::channel();
        let copy = files.clone();
        let thread = thread::spawn(move || {
            let mut result = Ok(());
            while stopped.recv_timeout(Duration::from_secs(1)) == Err(RecvTimeoutError::Timeout) {
                result = copy.sync(false);
            }
            result
        });
        Ok(Some(Self { files, stop, thread }))
    }

    /// Looks a last time, and says if the login could not be shared.
    pub fn finish(self) -> Option<String> {
        drop(self.stop);
        let _ = self.thread.join();
        self.files.sync(false).err().map(|error| unshared(&error))
    }
}

fn unshared(error: &io::Error) -> String {
    format!("the login is not shared with the agent's other projects: {error}")
}

impl LoginFiles {
    /// The last login is written after the others: if fsb is killed in between, the next look
    /// finds the two the same.
    fn sync(&self, first: bool) -> io::Result<()> {
        const LIMIT: u64 = 1 << 20;
        let own = Path::new(LOGIN);
        let read = |folder: &Folder, path: &Path| -> io::Result<String> {
            let bytes = folder.read(path, LIMIT)?.unwrap_or_default();
            Ok(String::from_utf8(bytes).unwrap_or_default())
        };
        let (home, state) = (Folder::open(&self.home)?, Folder::open(&self.state)?);
        let shared = Folder::open(&self.shared)?;
        shared.lock()?;
        let texts = (read(&state, own)?, read(&home, &self.login.path())?, read(&shared, own)?);
        let [last, here, there] = [&texts.0, &texts.1, &texts.2].map(|text| self.login.read(text));
        // A new run starts signed in, also if the agent was signed out in the last one.
        let last = last.filter(|_| !(first && here.is_none()));
        let save = |folder: &Folder, login: &str| {
            folder.write(own, self.login.write("", login).as_bytes(), 0o600)
        };
        let same = match (sync(last, here, there), here, there) {
            (Sync::Share, Some(here), _) => {
                save(&shared, here)?;
                here
            }
            (Sync::Take, _, Some(there)) => {
                let text = self.login.write(&texts.1, there);
                home.write(&self.login.path(), text.as_bytes(), 0o600)?;
                let (path, text) = self.login.welcomed;
                if first && home.read(Path::new(path), u64::MAX - 1)?.is_none() {
                    home.write(Path::new(path), text.as_bytes(), 0o600)?;
                }
                there
            }
            (_, Some(here), Some(there)) if here == there && last != Some(here) => here,
            _ => return Ok(()),
        };
        save(&state, same)
    }
}

/// A folder of fsb's own, which no sandbox can reach.
fn own_folder(path: &Path) -> io::Result<Folder> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    Folder::open(path)
}

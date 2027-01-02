//! A repository of fsb's own that writes to the objects and branches of another. Git goes by
//! the config and hooks of the one it is started in, and a sandbox can have made the other.
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::core::Result;
use crate::git::{command, forget_repository, git, git_in_own};

pub struct Borrowed {
    dir: PathBuf,
    objects: PathBuf,
    settings: Vec<String>,
}

impl Borrowed {
    /// Makes it at `dir`, which must be out of reach of every sandbox. `store` is the git folder
    /// that all worktrees of the other share, and `commit` is the name of one in it.
    pub fn make(dir: PathBuf, store: &Path, commit: &str) -> Result<Self> {
        let mut settings = vec!["core.hooksPath=/dev/null".to_string()];
        // They name no program, and say how the other is written to.
        for name in ["core.sharedRepository", "core.logAllRefUpdates"] {
            if let Ok(value) = git(store, &["config", "--get", name]) {
                settings.push(format!("{name}={value}"));
            }
        }
        let made = Self { dir, objects: store.join("objects"), settings };
        let in_tables = store.join("reftable").is_dir();
        let mut init = vec!["init", "-q", "--bare", "--template="];
        // Older versions of git know neither, and no such repositories.
        init.extend((commit.len() == 64).then_some("--object-format=sha256"));
        init.extend(in_tables.then_some("--ref-format=reftable"));
        let dir = made.dir.to_str().ok_or("the path of your home is not UTF-8")?;
        init.push(dir);
        git_in_own(Path::new("/"), &init)?;
        let branches: &[_] =
            if in_tables { &["reftable"] } else { &["refs", "packed-refs", "logs"] };
        for name in branches {
            let own = made.dir.join(name);
            if own.is_dir() {
                fs::remove_dir_all(&own)?;
            }
            symlink(store.join(name), own)?;
        }
        Ok(made)
    }

    pub fn git(&self, args: &[&str]) -> Command {
        let mut all: Vec<OsString> = vec!["--git-dir".into(), self.dir.clone().into()];
        all.extend(self.settings.iter().flat_map(|setting| ["-c".into(), setting.into()]));
        all.extend(args.iter().map(OsString::from));
        let all: Vec<&OsStr> = all.iter().map(OsString::as_os_str).collect();
        let mut command = command(&self.dir, &all);
        forget_repository(&mut command);
        command.env("GIT_OBJECT_DIRECTORY", &self.objects);
        command
    }
}

impl Drop for Borrowed {
    fn drop(&mut self) {
        // It does not follow the links.
        let _ = fs::remove_dir_all(&self.dir);
    }
}

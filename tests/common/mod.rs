//! Runs the real program in a project made for the test.
#![allow(dead_code, reason = "each file of tests uses some of it")]
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A repository, with a home folder beside it for the user who runs fsb there.
pub struct Repo(pub PathBuf);

impl Repo {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("fsb-test-{}-{name}", std::process::id()));
        Self::at(&dir)
    }

    pub fn at(dir: &Path) -> Self {
        fs::create_dir(dir).unwrap();
        let repo = Self(fs::canonicalize(dir).unwrap());
        fs::create_dir(repo.home()).unwrap();
        repo.git(&["init", "-q"]);
        let author = ["-c", "user.name=t", "-c", "user.email=t@localhost"];
        repo.git(&[&author[..], &["commit", "-q", "--allow-empty", "-m", "init"]].concat());
        repo
    }

    pub fn home(&self) -> PathBuf {
        self.0.with_extension("home")
    }

    pub fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(&self.0).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    /// Not with your own home: your setup would be in each test, and the tests in your ~/.fsb.
    pub fn fsb(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_fsb"));
        command.current_dir(&self.0).env("HOME", self.home()).env_remove("FSB_OPTIONS");
        command
    }

    pub fn sh(&self, script: &str) -> Output {
        self.sh_with(&["--clone", "--only-listed"], script)
    }

    pub fn sh_with(&self, options: &[&str], script: &str) -> Output {
        self.fsb()
            .args(options)
            .args(["--", "sh", "-c", script])
            .env("FSB_TEST_SECRET", "leaked")
            .output()
            .unwrap()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
        let _ = fs::remove_dir_all(self.home());
    }
}

/// What fsb keeps for a project, in the home folder of the user who runs it.
pub fn project_folder(home: &Path, project: &Path) -> PathBuf {
    let name = project.file_name().unwrap().to_str().unwrap();
    let name: String = name.chars().take(24).collect();
    let bytes = project.as_os_str().as_encoded_bytes().iter();
    let hash = bytes
        .fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193));
    home.join(".fsb/projects").join(format!("{name}-{hash:08x}"))
}

pub fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

/// A folder that is not in a repository.
pub fn plain(name: &str) -> Repo {
    let folder = Repo::new(name);
    fs::remove_dir_all(folder.0.join(".git")).unwrap();
    folder
}

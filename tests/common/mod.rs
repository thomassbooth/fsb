//! Runs the real program in a project made for the test.
#![allow(dead_code, reason = "each file of tests uses some of it")]
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

pub struct Repo(pub PathBuf);

impl Repo {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("fsb-test-{}-{name}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let repo = Self(fs::canonicalize(dir).unwrap());
        repo.git(&["init", "-q"]);
        repo.git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@localhost",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "init",
        ]);
        repo
    }

    pub fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(&self.0).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    pub fn sh(&self, script: &str) -> Output {
        self.sh_with(&["--clone", "--only-listed"], script)
    }

    pub fn sh_with(&self, options: &[&str], script: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_fsb"))
            .args(options)
            .args(["--", "sh", "-c", script])
            .current_dir(&self.0)
            .env("FSB_TEST_SECRET", "leaked")
            .output()
            .unwrap()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let _ = fs::remove_dir_all(project_folder(&home, &self.0));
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

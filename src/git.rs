//! Runs git as you, outside the sandbox. A sandbox can have left what it reads: in a project,
//! all but the config and hooks, and in a repository that it made in a folder of one, those too.
//! So in those git is only asked questions, and runs no program that either of them names. What
//! writes, or compares files, runs in a repository of fsb's own: `execution/borrowed.rs`, and
//! the clone.
use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

use crate::core::Result;

/// Git fetches an object that is missing, with a program that the config can name. Only newer
/// versions know the first, and to allow no way of fetching stops the older ones.
pub const NO_FETCHING: [(&str, &str); 2] =
    [("GIT_NO_LAZY_FETCH", "1"), ("GIT_ALLOW_PROTOCOL", "none")];

/// What git can be asked anywhere. It runs no hooks or filters, and looks at no files.
const QUESTIONS: &[&str] = &["rev-parse", "config", "cat-file"];

pub fn command(dir: &Path, args: &[impl AsRef<OsStr>]) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir).args(args).envs(NO_FETCHING);
    command
}

pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    if !QUESTIONS.contains(&args[0]) {
        return Err(format!("git {} could run what a sandbox left", args[0]).into());
    }
    output(command(dir, args), args[0])
}

/// Runs git in a repository that fsb has just made, also if variables name another one.
pub fn git_in_own(dir: &Path, args: &[&str]) -> Result<String> {
    let mut command = command(dir, args);
    forget_repository(&mut command);
    output(command, args[0])
}

pub fn forget_repository(command: &mut Command) {
    for name in ["GIT_DIR", "GIT_COMMON_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        command.env_remove(name);
    }
}

pub fn output(mut command: Command, what: &str) -> Result<String> {
    let output = command.output()?;
    if !output.status.success() {
        return Err(
            format!("git {what}: {}", String::from_utf8_lossy(&output.stderr).trim()).into()
        );
    }
    Ok(String::from_utf8(output.stdout)?.trim_end().to_string())
}

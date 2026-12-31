//! Runs git as you, outside the sandbox: only for repositories the sandbox has not changed.
use std::path::Path;
use std::process::Command;

use crate::core::Result;

pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    if !output.status.success() {
        return Err(
            format!("git {}: {}", args[0], String::from_utf8_lossy(&output.stderr).trim()).into()
        );
    }
    Ok(String::from_utf8(output.stdout)?.trim_end().to_string())
}

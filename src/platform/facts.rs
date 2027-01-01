//! Finds the facts that a policy is built from.
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use super::{gitconfig, system};
use crate::core::{Facts, Git, LocalServers, Options, Result, program};
use crate::git::git;

pub fn discover(options: &Options) -> Result<Facts> {
    let home = fs::canonicalize(env::var_os("HOME").ok_or("HOME is not set")?)?;
    let path = env::var_os("PATH").unwrap_or_default();
    let shell = env::var_os("SHELL").map(PathBuf::from);
    let program = match options.command.first() {
        Some(name) => on_path(name.as_ref())
            .ok_or_else(|| format!("{}: command not found", name.to_string_lossy()))?,
        None => shell.clone().unwrap_or_default(),
    };
    let tools = system::system(&home, &path, &program);
    // Yours, if the sandbox can read it.
    let shell = shell.filter(|shell| {
        let real = shell.canonicalize();
        real.is_ok_and(|real| tools.iter().any(|tool| real.starts_with(tool)))
    });
    let shell = shell.unwrap_or_else(|| system::SHELL.into());
    let program = if options.command.is_empty() { shell.clone() } else { program };
    let installed = match program.canonicalize() {
        Ok(real) => program::needs(&program, &real, &home),
        Err(_) => Vec::new(),
    };
    let mut reads = Vec::new();
    for path in &options.reads {
        let real = fs::canonicalize(path);
        reads.push(real.map_err(|error| format!("--read {}: {error}", path.display()))?);
    }
    let here = env::current_dir()?;
    let start = here.canonicalize()?;
    if [&home, &program, &start].into_iter().chain(&reads).any(|path| path.to_str().is_none()) {
        return Err("a path is not UTF-8".into());
    }
    let busy_ports = if options.only_listed && options.local_servers != LocalServers::All {
        Vec::new() // no rule is about them
    } else {
        system::busy_ports()?
    };
    Ok(Facts {
        git: repository(&start, options.clone)?,
        start,
        program,
        installed,
        system: tools,
        reads,
        rustup: Some(home.join(".rustup")).filter(|path| path.is_dir()),
        shell,
        env: env::vars_os().collect(),
        tool_env: system::tool_env(&path),
        busy_ports,
        home,
    })
}

fn on_path(program: &Path) -> Option<PathBuf> {
    if program.components().count() > 1 {
        return Some(program.to_path_buf());
    }
    env::split_paths(&env::var_os("PATH")?).map(|dir| dir.join(program)).find(|path| path.is_file())
}

fn repository(start: &Path, clone: bool) -> Result<Option<Git>> {
    let Ok(root) = git(start, &["rev-parse", "--show-toplevel"]) else {
        return Ok(None);
    };
    let root = PathBuf::from(root).canonicalize()?;
    let folder = |what: &str| -> Result<PathBuf> {
        let path = git(&root, &["rev-parse", "--path-format=absolute", what])?;
        Ok(PathBuf::from(path).canonicalize()?)
    };
    let setting = |args: &[&str]| git(&root, &[&["config"], args].concat()).ok();
    let in_head = |inside: &&Path| {
        let path = format!("HEAD:{}", inside.display());
        git(&root, &["cat-file", "-t", &path]).is_ok_and(|kind| kind == "tree")
    };
    let (dir, common_dir) = (folder("--git-dir")?, folder("--git-common-dir")?);
    // No rule is about them for a clone, which cannot reach the project.
    let leads = if clone { Vec::new() } else { gitconfig::leads(&root, &dir, &common_dir)? };
    Ok(Some(Git {
        dir,
        common_dir,
        leads,
        head: git(&root, &["rev-parse", "--verify", "HEAD"]).ok(),
        start_in_head: start.strip_prefix(&root).ok().filter(in_head).map(Path::to_path_buf),
        author_name: setting(&["user.name"]),
        author_email: setting(&["user.email"]),
        root,
    }))
}

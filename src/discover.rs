//! Looks at this machine and project. It reads, and changes nothing.
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::policy::{Facts, Git, LocalServers, Options, agents};
use crate::workspace::git;
use crate::{Result, isolation};

pub fn discover(options: &Options) -> Result<Facts> {
    let home = fs::canonicalize(env::var_os("HOME").ok_or("HOME is not set")?)?;
    let program = on_path(options.command[0].as_ref())
        .ok_or_else(|| format!("{}: command not found", options.command[0].to_string_lossy()))?;
    let mut installed = match program.canonicalize() {
        Ok(real) => agents::install_paths(&program, &real, &home),
        Err(_) => Vec::new(),
    };
    if let Some(agent) = agents::chosen(options) {
        let folders = agents::install_folders(agent, &home);
        installed.extend(folders.into_iter().filter(|folder| folder.is_dir()));
    }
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
    let busy_ports = if options.only_listed || options.local_servers == LocalServers::All {
        Vec::new() // no rule is about them
    } else {
        isolation::busy_ports()?
    };
    let path = env::var_os("PATH").unwrap_or_default();
    let system = isolation::system(&home, &path, &program);
    Ok(Facts {
        git: repository(&start)?,
        start,
        program,
        installed,
        system,
        reads,
        rustup: Some(home.join(".rustup")).filter(|path| path.is_dir()),
        shell: isolation::SHELL,
        env: env::vars_os().collect(),
        tool_env: isolation::tool_env(&path),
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

fn repository(start: &Path) -> Result<Option<Git>> {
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
    Ok(Some(Git {
        dir: folder("--git-dir")?,
        common_dir: folder("--git-common-dir")?,
        hooks: setting(&["--type=path", "core.hooksPath"]).map(PathBuf::from),
        head: git(&root, &["rev-parse", "--verify", "HEAD"]).ok(),
        start_in_head: start.strip_prefix(&root).ok().filter(in_head).map(Path::to_path_buf),
        author_name: setting(&["user.name"]),
        author_email: setting(&["user.email"]),
        root,
    }))
}

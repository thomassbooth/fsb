//! Finds the facts that a policy is built from.
use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::FileTypeExt;
use std::path::{Component, Path, PathBuf};

use super::gitfolder::{self, Found, Repository};
use super::{gitconfig, system};
use crate::core::{Facts, Followed, Git, LocalServers, OPTIONS_FILE, Options, Result, program};
use crate::git::git;

pub fn home() -> Result<PathBuf> {
    Ok(fs::canonicalize(env::var_os("HOME").ok_or("HOME is not set")?)?)
}

/// The text of the user's own options, which is empty if there are none.
pub fn options(home: &Path) -> Result<String> {
    match fs::read_to_string(home.join(OPTIONS_FILE)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        text => Ok(text.map_err(|error| format!("could not read ~/{OPTIONS_FILE}: {error}"))?),
    }
}

/// Where the user's options are. If there are none, where a sandbox could make them.
fn options_place(home: &Path) -> Result<Followed> {
    let file = home.join(OPTIONS_FILE);
    if fs::symlink_metadata(&file).is_ok() {
        let place = follow(&file);
        return Ok(place.map_err(|error| format!("could not read ~/{OPTIONS_FILE}: {error}"))?);
    }
    let folder = file.parent().and_then(|folder| follow(folder).ok());
    let name = Path::new(OPTIONS_FILE).file_name().unwrap_or_default();
    Ok(match folder {
        Some(Followed { path, links }) => Followed { path: path.join(name), links },
        None => Followed { path: file, links: Vec::new() },
    })
}

/// Where the sockets are on which runs let others join. It may not be there yet.
pub fn runs(home: &Path) -> PathBuf {
    let own = home.join(".fsb");
    fs::canonicalize(&own).unwrap_or(own).join("runs")
}

pub fn discover(options: &Options) -> Result<Facts> {
    let home = home()?;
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
    let all = |paths: &[PathBuf]| -> Result<Vec<_>> {
        let named = |path: &PathBuf| {
            socket(path).map_err(|error| format!("--socket {}: {error}", path.display()).into())
        };
        paths.iter().map(named).collect()
    };
    let (sockets, environment_sockets) =
        (all(&options.sockets)?, all(&options.environment.sockets)?);
    let here = env::current_dir()?;
    let start = here.canonicalize()?;
    if [&home, &program, &start]
        .into_iter()
        .chain(&reads)
        .chain(sockets.iter().chain(&environment_sockets).map(|s| &s.path))
        .any(|path| path.to_str().is_none())
    {
        return Err("a path is not UTF-8".into());
    }
    let busy_ports = if options.only_listed && options.local_servers != LocalServers::All {
        Vec::new() // no rule is about them
    } else {
        system::busy_ports()?
    };
    let (git, doubt) = repository(&start, options.clone)?;
    Ok(Facts {
        git,
        doubt,
        start,
        program,
        installed,
        system: tools,
        reads,
        sockets,
        environment_sockets,
        options: options_place(&home)?,
        runs: runs(&home),
        rustup: Some(home.join(".rustup")).filter(|path| path.is_dir()),
        shell,
        env: env::vars_os().collect(),
        tool_env: system::tool_env(&path),
        busy_ports,
        home,
    })
}

fn socket(path: &Path) -> Result<Followed> {
    let socket = follow(path)?;
    // On Linux a file or folder would be opened to the sandbox as a socket is.
    if !fs::symlink_metadata(&socket.path)?.file_type().is_socket() {
        return Err("this is not a socket".into());
    }
    Ok(socket)
}

/// Goes along a path as the system does, and remembers the links on the way.
fn follow(path: &Path) -> io::Result<Followed> {
    const MOST_LINKS: usize = 40; // as on Linux, which also ends a circle
    let (mut at, mut left, mut links) = (env::current_dir()?, path.to_path_buf(), Vec::new());
    loop {
        let mut parts = left.components();
        let Some(part) = parts.next() else { break };
        let mut after = parts.as_path().to_path_buf();
        match part {
            Component::RootDir => at = "/".into(),
            Component::ParentDir => {
                at.pop();
            }
            Component::Normal(name) => match fs::read_link(at.join(name)) {
                Ok(_) if links.len() == MOST_LINKS => {
                    return Err(io::Error::other("too many links"));
                }
                Ok(target) => {
                    // By the folder's real name, as macOS takes "App" for "app".
                    links.push(at.canonicalize()?.join(name));
                    after = target.join(after);
                }
                Err(_) => at.push(name),
            },
            Component::CurDir | Component::Prefix(_) => {}
        }
        left = after;
    }
    Ok(Followed { path: at.canonicalize()?, links })
}

fn on_path(program: &Path) -> Option<PathBuf> {
    if program.components().count() > 1 {
        return Some(program.to_path_buf());
    }
    env::split_paths(&env::var_os("PATH")?).map(|dir| dir.join(program)).find(|path| path.is_file())
}

/// The repository, or why what is there is not taken for one.
fn repository(start: &Path, clone: bool) -> Result<(Option<Git>, Option<String>)> {
    let Found { root, dir, common_dir } = match gitfolder::find(start)? {
        Repository::Found(found) => found,
        Repository::None => return Ok((None, None)),
        Repository::Doubtful(why) => return Ok((None, Some(why))),
    };
    let setting = |args: &[&str]| git(&root, &[&["config"], args].concat()).ok();
    let in_head = |inside: &&Path| {
        let path = format!("HEAD:{}", inside.display());
        git(&root, &["cat-file", "-t", &path]).is_ok_and(|kind| kind == "tree")
    };
    // No rule is about them for a clone, which cannot reach the project.
    let leads = if clone { Vec::new() } else { gitconfig::leads(&root, &dir, &common_dir)? };
    let git = Git {
        dir,
        common_dir,
        leads,
        head: git(&root, &["rev-parse", "--verify", "HEAD"]).ok(),
        start_in_head: start.strip_prefix(&root).ok().filter(in_head).map(Path::to_path_buf),
        author_name: setting(&["user.name"]),
        author_email: setting(&["user.email"]),
        root,
    };
    Ok((Some(git), None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// Each path of up to four parts through a folder with links of every kind.
    #[test]
    fn follows_a_path_as_the_system_does_and_names_each_link() {
        let root = env::temp_dir().join(format!("fsb-follow-{}", std::process::id()));
        fs::create_dir_all(root.join("a/b")).unwrap();
        let root = root.canonicalize().unwrap();
        for folder in [root.clone(), root.join("a"), root.join("a/b")] {
            fs::write(folder.join("file"), "").unwrap();
            symlink("..", folder.join("up")).unwrap();
            symlink("file", folder.join("near")).unwrap();
            symlink(root.join("a/up/a"), folder.join("far")).unwrap();
            symlink("circle", folder.join("circle")).unwrap();
        }
        const PARTS: &[&str] = &["a", "b", "file", "up", "near", "far", "circle", "..", "."];
        let mut paths = vec![root.clone()];
        let mut found = 0;
        for _ in 0..4 {
            paths = paths.iter().flat_map(|p| PARTS.iter().map(|part| p.join(part))).collect();
            // Above the root there are other files than the test's.
            paths.retain(|path| path.canonicalize().map_or(true, |real| real.starts_with(&root)));
            for path in &paths {
                let Ok(real) = path.canonicalize() else { continue };
                found += 1;
                let socket = follow(path).unwrap();
                assert_eq!(socket.path, real, "{path:?}");
                for link in &socket.links {
                    assert!(fs::read_link(link).is_ok(), "{link:?} in {path:?}");
                    assert_eq!(
                        link.parent().unwrap().canonicalize().unwrap(),
                        link.parent().unwrap()
                    );
                }
                // Without links on the way it is the path itself, but for "." and "..".
                let named = ["up", "near", "far"];
                let named = |p: &Component| named.iter().any(|n| p.as_os_str() == *n);
                let direct = path.strip_prefix(&root).unwrap().components().filter(named).count();
                assert!(socket.links.len() >= direct, "{path:?} {:?}", socket.links);
                assert_eq!(socket.links.is_empty(), direct == 0, "{path:?} {:?}", socket.links);
            }
        }
        assert!(found > 400, "{found}");
        assert!(follow(&root.join("circle")).is_err());
        fs::remove_dir_all(&root).unwrap();
    }
}

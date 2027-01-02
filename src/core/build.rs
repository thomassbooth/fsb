//! Decides what a run may do.
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use super::{
    Access, Facts, Followed, LocalServers, Network, OPTIONS_FILE, Options, Policy, Result, Sites,
    Workspace, join, one_line, protected,
};

const DOMAINS: &[&str] = &[
    "github.com",
    "api.github.com",
    "codeload.github.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "registry.npmjs.org",
    "index.crates.io",
    "static.crates.io",
    "pypi.org",
    "files.pythonhosted.org",
    "proxy.golang.org",
    "sum.golang.org",
];

const PASSED_ENV: &[&str] = &[
    "PATH",
    "TERM",
    "COLORTERM",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "USER",
    "LOGNAME",
    // Without these, a shell on a system with Nix makes a new PATH, with less in it.
    "__NIX_DARWIN_SET_ENVIRONMENT_DONE",
    "__NIXOS_SET_ENVIRONMENT_DONE",
];

/// `dir` is a folder for this run alone.
pub fn build(options: &Options, facts: &Facts, dir: &Path) -> Result<Policy> {
    let own = facts.home.join(".fsb");
    let project = project(facts);
    let folder = own.join("projects").join(project_name(project));
    let (home, state) = (folder.join("home"), folder.join("state"));
    let temp = dir.join("tmp");
    let (workspace, start) = workspace(options, facts, dir)?;

    let mut files: Vec<_> =
        facts.reads.iter().chain(&facts.installed).cloned().map(Access::Read).collect();
    files.extend([Access::Write(dir.to_path_buf()), Access::Write(home.clone())]);
    // A clone is in the run's own folder, and nothing outside reads it.
    if let Workspace::Live { root } = &workspace {
        files.push(Access::Write(root.clone()));
        match &facts.git {
            Some(git) => files.extend(protected::git(root, git)),
            None => files.push(protected::no_git(root)),
        }
        files.extend(protected::settings(root));
        if let Some(git) = &facts.git {
            protected::leads(&mut files, git)?;
        }
    }

    let command = command(options, facts);
    let mut notes = Vec::new();
    if options.command.is_empty() {
        let root = workspace.root().display();
        notes.push(format!("this terminal can change only {root}. To leave it: exit"));
    }
    if let Some(doubt) = &facts.doubt {
        notes.push(doubt.clone());
    } else if facts.git.is_none() && !options.clone {
        notes.push(
            "this is not a git repository. If you want one, run git init first: the sandbox cannot"
                .into(),
        );
    }
    for line in &options.environment.lines {
        notes.push(format!("FSB_OPTIONS in the environment added {line}"));
    }
    let written = written(facts, &own);
    if let Some((path, folder)) = passes(&facts.options, &written) {
        return Err(format!(
            "a sandbox can write to {}, and the file with your options has its place in it, at \
             {}. Keep that file, and what it is a link to, somewhere else",
            folder.display(),
            path.display()
        )
        .into());
    }
    let sockets = sockets(options, facts, &written)?;
    for path in &sockets {
        notes.push(format!(
            "the sandbox can connect to {}: whatever listens there decides what the sandbox may do",
            path.display()
        ));
    }
    join::keep_out_of(&facts.runs, &files)?;
    let (env, passed) = env(options, facts, &home, &temp, &workspace);
    let system = facts.system.clone();
    Ok(Policy {
        command,
        start,
        project: project.into(),
        workspace,
        home,
        setup: own.join("setup"),
        state,
        temp,
        system,
        files,
        network: network(options, facts),
        sockets,
        env,
        passed,
        own_terminal: options.own_terminal,
        notes,
    })
}

/// By its path, so that what the shell would find is what runs.
pub fn command(options: &Options, facts: &Facts) -> Vec<OsString> {
    let arguments = options.command.iter().skip(1).cloned();
    [facts.program.clone().into()].into_iter().chain(arguments).collect()
}

/// What has a home of its own. Worktrees of a repository share its git folder, so they can
/// affect each other anyway, and one home does for all of them.
fn project(facts: &Facts) -> &Path {
    match &facts.git {
        Some(git) if git.common_dir.ends_with(".git") => {
            git.common_dir.parent().unwrap_or(&git.common_dir)
        }
        Some(git) => &git.common_dir,
        None => &facts.start,
    }
}

/// Where a sandbox of this project, or of another, can write. What it leaves there must not
/// decide what its next run may do.
fn written(facts: &Facts, own: &Path) -> Vec<PathBuf> {
    let root = facts.git.as_ref().map_or(&facts.start, |git| &git.root);
    [own.join("projects"), project(facts).into(), root.clone()]
        .into_iter()
        // No sandbox is ever given the folder around your home: see `workspace`.
        .filter(|folder| !facts.home.starts_with(folder))
        .collect()
}

/// The first place on the way to something that is in one of the folders.
fn passes<'a>(to: &'a Followed, folders: &'a [PathBuf]) -> Option<(&'a Path, &'a Path)> {
    to.links.iter().chain([&to.path]).find_map(|path| {
        let folder = folders.iter().find(|folder| path.starts_with(folder))?;
        Some((path.as_path(), folder.as_path()))
    })
}

/// The sockets that are let in. None may be where a sandbox can write: it could have put a
/// link there that leads its next run to any other socket.
fn sockets(options: &Options, facts: &Facts, written: &[PathBuf]) -> Result<Vec<PathBuf>> {
    for Followed { path, .. } in &facts.environment_sockets {
        // By where it really is, so no link leads out of the folder.
        if !options.may.sockets.iter().any(|folder| path.starts_with(folder)) {
            return Err(format!(
                "FSB_OPTIONS may not add --socket for {}: ~/{OPTIONS_FILE} has no line \"may \
                 --socket FOLDER\" for a folder that it is in, with links followed",
                one_line(&path.to_string_lossy())
            )
            .into());
        }
    }
    let mut sockets = Vec::new();
    for socket in facts.sockets.iter().chain(&facts.environment_sockets) {
        if let Some((path, folder)) = passes(socket, written) {
            return Err(format!(
                "--socket {}: a sandbox can write to {}, so it could lead to another socket. Use \
                 one that is somewhere else",
                path.display(),
                folder.display()
            )
            .into());
        }
        if socket.path.starts_with(&facts.runs) {
            return Err(format!(
                "--socket {}: that lets others join a run, so it would lead out of this one",
                socket.path.display()
            )
            .into());
        }
        if !sockets.contains(&socket.path) {
            sockets.push(socket.path.clone());
        }
    }
    Ok(sockets)
}

/// A folder name for a project, which is the same each time.
pub fn project_name(project: &Path) -> String {
    let name = project.file_name().unwrap_or_default().to_string_lossy();
    let plain = |c: &char| c.is_ascii_alphanumeric() || *c == '-' || *c == '_';
    let name: String = name.chars().filter(plain).take(24).collect();
    // FNV-1a, to tell apart projects of one name.
    let bytes = project.as_os_str().as_encoded_bytes().iter();
    let hash = bytes
        .fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193));
    format!("{name}-{hash:08x}")
}

/// Where the command works, and the folder in it where it starts.
fn workspace(options: &Options, facts: &Facts, dir: &Path) -> Result<(Workspace, PathBuf)> {
    if options.clone {
        let root = dir.join("work");
        let Some(git) = &facts.git else {
            return Ok((Workspace::Empty { root: root.clone() }, root));
        };
        let base = git.head.clone().ok_or("this repository has no commits to clone yet")?;
        let start = git.start_in_head.as_ref().map_or(root.clone(), |inside| root.join(inside));
        return Ok((
            Workspace::Clone { repo: git.root.clone(), store: git.common_dir.clone(), base, root },
            start,
        ));
    }
    let root = facts.git.as_ref().map_or(&facts.start, |git| &git.root).clone();
    if facts.home.starts_with(&root) {
        return Err(format!(
            "this would open up all of {}: go to a project's folder first, or use --clone",
            root.display()
        )
        .into());
    }
    Ok((Workspace::Live { root }, facts.start.clone()))
}

fn network(options: &Options, facts: &Facts) -> Network {
    let sites = if options.only_listed {
        let usual = DOMAINS.iter().map(|domain| domain.to_string());
        Sites::Listed(usual.chain(options.domains.clone()).collect())
    } else {
        Sites::Public
    };
    let mut servers = match &options.local_servers {
        LocalServers::Only(ports) => ports.clone(),
        LocalServers::All => facts.busy_ports.clone(),
    };
    servers.sort_unstable();
    servers.dedup();
    let closed = facts.busy_ports.iter().copied().filter(|port| !servers.contains(port)).collect();
    Network { sites, servers, closed }
}

fn env(
    options: &Options,
    facts: &Facts,
    home: &Path,
    temp: &Path,
    workspace: &Workspace,
) -> (BTreeMap<OsString, OsString>, BTreeSet<OsString>) {
    let mut env = BTreeMap::new();
    let mut passed: BTreeSet<OsString> = PASSED_ENV
        .iter()
        .copied()
        .chain(options.env.iter().map(String::as_str))
        .map(Into::into)
        .collect();
    for name in PASSED_ENV.iter().copied().chain(options.env.iter().map(String::as_str)) {
        if let Some((name, value)) = facts.env.get_key_value(name.as_ref() as &OsStr) {
            env.insert(name.clone(), value.clone());
        }
    }
    // After those, as a variable that is passed in must not replace any of these.
    let mut set = |name: &str, value: OsString| {
        passed.remove(OsStr::new(name));
        env.insert(name.into(), value);
    };
    set("HOME", home.into());
    set("TMPDIR", temp.into());
    // Claude Code does not go by TMPDIR, and /tmp is shut.
    set("CLAUDE_CODE_TMPDIR", temp.into());
    set("SHELL", facts.shell.clone().into());
    if let Some(rustup) = &facts.rustup {
        set("RUSTUP_HOME", rustup.into());
    }
    for (name, value) in &facts.tool_env {
        set(name, value.clone());
    }
    // Your git settings are out of reach, and the commits in your own folder are to be yours.
    if let (Workspace::Live { .. }, Some(git)) = (workspace, &facts.git) {
        for (value, names) in [
            (&git.author_name, ["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"]),
            (&git.author_email, ["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"]),
        ] {
            if let Some(value) = value {
                for name in names {
                    set(name, value.into());
                }
            }
        }
    }
    (env, passed)
}

#[cfg(test)]
mod tests {
    use super::super::{Git, policy};
    use super::*;

    fn options() -> Options {
        Options { command: vec!["tool".into(), "-p".into()], ..Default::default() }
    }

    fn facts() -> Facts {
        Facts {
            home: "/home/me".into(),
            start: "/home/me/app/src".into(),
            program: "/usr/bin/tool".into(),
            runs: "/home/me/.fsb/runs".into(),
            doubt: None,
            git: Some(Git {
                root: "/home/me/app".into(),
                dir: "/home/me/app/.git".into(),
                common_dir: "/home/me/app/.git".into(),
                head: Some("abc".into()),
                start_in_head: Some("src".into()),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn policy(options: &Options, facts: &Facts) -> Policy {
        build(options, facts, Path::new("/run")).unwrap()
    }

    #[test]
    fn writes_only_to_the_project_and_its_own_folders() {
        let policy = policy(&options(), &facts());
        let writes = policy.files.iter().filter_map(|access| match access {
            Access::Write(path) => path.to_str(),
            _ => None,
        });
        assert_eq!(
            writes.collect::<Vec<_>>(),
            ["/run", policy.home.to_str().unwrap(), "/home/me/app", "/home/me/app/.git"]
        );
        let projects = Path::new("/home/me/.fsb/projects");
        assert!(policy.home.starts_with(projects) && policy.home.ends_with("home"));
        assert_eq!(policy.start, Path::new("/home/me/app/src"));
        assert_eq!(policy.command, ["/usr/bin/tool", "-p"]);
        let terminal = Options { command: vec![], ..options() };
        assert_eq!(
            build(&terminal, &facts(), Path::new("/run")).unwrap().command,
            ["/usr/bin/tool"]
        );
    }

    /// Only what shares a git folder shares a home.
    #[test]
    fn each_project_has_a_home_of_its_own() {
        let home = |(root, git): &(&str, Option<(&str, &str)>)| {
            let git = git.map(|(dir, common_dir)| Git {
                root: root.into(),
                dir: dir.into(),
                common_dir: common_dir.into(),
                ..Default::default()
            });
            policy(&options(), &Facts { start: root.into(), git, ..facts() }).home
        };
        let git = |layout: &(&str, Option<(&'static str, &'static str)>)| layout.1.map(|git| git.1);
        for (a, b) in LAYOUTS.iter().flat_map(|a| LAYOUTS.iter().map(move |b| (a, b))) {
            // A folder keeps its home if it becomes a repository.
            let same =
                git(a).unwrap_or("/home/me/app/.git") == git(b).unwrap_or("/home/me/app/.git");
            assert_eq!(home(a) == home(b), same, "{a:?} {b:?}");
        }
        assert_ne!(home(&("/a/app", None)), home(&("/b/app", None)));
    }

    #[test]
    fn never_opens_a_folder_around_the_home() {
        for root in ["/", "/home", "/home/me"] {
            let mut facts = facts();
            facts.git.as_mut().unwrap().root = root.into();
            assert!(build(&options(), &facts, Path::new("/run")).is_err(), "{root}");
            let cloning = Options { clone: true, ..options() };
            assert!(build(&cloning, &facts, Path::new("/run")).is_ok(), "{root}");
        }
    }

    #[test]
    fn a_clone_starts_in_the_same_folder_if_it_has_that() {
        let cloning = Options { clone: true, ..options() };
        let mut facts = facts();
        assert_eq!(policy(&cloning, &facts).start, Path::new("/run/work/src"));
        facts.git.as_mut().unwrap().start_in_head = None;
        assert_eq!(policy(&cloning, &facts).start, Path::new("/run/work"));
    }

    #[test]
    fn passes_in_only_what_is_named_and_shows_no_values() {
        let mut facts = facts();
        for name in ["TERM", "HOME", "TOKEN", "OTHER"] {
            facts.env.insert(name.into(), "leaked".into());
        }
        let policy =
            policy(&Options { env: vec!["TOKEN".into(), "HOME".into()], ..options() }, &facts);
        let value = |name: &str| policy.env.get(std::ffi::OsStr::new(name));
        assert!(value("TERM").is_some() && value("TOKEN").is_some() && value("OTHER").is_none());
        assert_eq!(value("HOME").unwrap(), policy.home.as_os_str());
        let shown = policy.to_string();
        assert!(shown.contains("TOKEN") && !shown.contains("leaked"), "{shown}");
    }

    fn writable(files: &[Access], path: &str) -> bool {
        policy::writable(files, Path::new(path))
    }

    fn reachable(files: &[Access], path: &str) -> bool {
        files.iter().any(|access| match access {
            Access::Read(folder) | Access::Write(folder) => Path::new(path).starts_with(folder),
            Access::Keep(_) | Access::KeepAll(_) => false,
        })
    }

    /// A project's folder, its git folder, and the one that its worktrees share.
    const LAYOUTS: &[(&str, Option<(&str, &str)>)] = &[
        ("/home/me/app", None),
        ("/home/me/app", Some(("/home/me/app/.git", "/home/me/app/.git"))),
        ("/home/me/tree", Some(("/home/me/app/.git/worktrees/tree", "/home/me/app/.git"))),
        ("/home/me/app/tree", Some(("/home/me/app/.git/worktrees/tree", "/home/me/app/.git"))),
        (
            "/home/me/app/sub",
            Some(("/home/me/app/.git/modules/sub", "/home/me/app/.git/modules/sub")),
        ),
        ("/home/me/tree", Some(("/home/me/app.git/worktrees/tree", "/home/me/app.git"))),
        ("/home/me/two", Some(("/home/me/app.git/worktrees/two", "/home/me/app.git"))),
    ];

    #[test]
    fn every_project_is_open_but_for_what_runs_outside() {
        for (root, git) in LAYOUTS {
            for read in [None, Some(*root), Some("/data")] {
                let facts = Facts {
                    start: root.into(),
                    reads: read.iter().map(PathBuf::from).collect(),
                    git: git.map(|(dir, common_dir)| Git {
                        root: root.into(),
                        dir: dir.into(),
                        common_dir: common_dir.into(),
                        head: Some("abc".into()),
                        ..Default::default()
                    }),
                    ..facts()
                };
                let Policy { files, home, setup, state, .. } = policy(&options(), &facts);
                let case = format!("{root} {git:?} {read:?}");
                let is = |path: &str, expected: bool| {
                    assert_eq!(writable(&files, path), expected, "{path} in {case}");
                };
                for path in ["main.rs", ".claude/skills/a", ".github/a"] {
                    is(&format!("{root}/{path}"), true);
                }
                for path in [
                    ".git",
                    ".claude",
                    ".claude/settings.json",
                    ".claude/settings.local.json",
                    ".claude/hooks/a",
                    ".mcp.json",
                    ".envrc",
                    ".vscode/tasks.json",
                    ".idea/a",
                    ".codex/config.toml",
                    ".cursor/mcp.json",
                    ".gemini/settings.json",
                ] {
                    is(&format!("{root}/{path}"), false);
                }
                if git.is_none() {
                    is(&format!("{root}/.git/config"), false);
                }
                if let Some((dir, common)) = git {
                    is(&format!("{dir}/index"), true);
                    is(&format!("{common}/objects/ab/c"), true);
                    for folder in [dir, common] {
                        for kept in ["hooks/a", "config", "config.worktree", "commondir"] {
                            is(&format!("{folder}/{kept}"), false);
                        }
                    }
                    is(&format!("{common}/worktrees/other/config.worktree"), false);
                    if dir != common {
                        is(&format!("{dir}/gitdir"), false);
                    }
                }
                is(home.join("a").to_str().unwrap(), true);
                let other = home.parent().unwrap().with_file_name("other-1/home");
                let file = setup.with_file_name("options");
                let own = [setup, state, other, file].map(|path| path.join("a"));
                let cloned = policy(&Options { clone: true, ..options() }, &facts).files;
                for files in [&files, &cloned] {
                    for path in ["/home/me/.ssh/id", "/etc/a"] {
                        assert!(!reachable(files, path), "{path} in {case}");
                    }
                    for path in &own {
                        let path = path.to_str().unwrap();
                        assert!(!reachable(files, path), "{path} in {case}");
                    }
                }
                assert!(!writable(&cloned, &format!("{root}/main.rs")), "{case}");
                assert!(read == Some(root) || !reachable(&cloned, root), "{case}");
            }
        }
    }

    /// Each set of paths that git's config can lead to, in two orders, in each repository.
    #[test]
    fn what_git_config_leads_to_is_kept_and_nothing_else() {
        for (root, git) in LAYOUTS {
            let Some((dir, common)) = *git else { continue };
            let here =
                ["conf", "conf/git", "conf/git/a", "conf/b", ".vscode/c", ".claude/hooks/d/e"];
            let mut all: Vec<_> = here.iter().map(|path| format!("{root}/{path}")).collect();
            all.extend([format!("{dir}/f"), format!("{common}/hooks/g/h"), "/home/me/i".into()]);
            let with = |leads: Vec<PathBuf>| {
                let (root, dir, common_dir) = (root.into(), dir.into(), common.into());
                let git = Some(Git { root, dir, common_dir, leads, ..Default::default() });
                policy(&options(), &Facts { start: "/start".into(), git, ..facts() }).files
            };
            let without = with(Vec::new());
            let beside = ["main.rs", "conf/new", "conf/git/new", ".claude/new"];
            let paths: Vec<_> = beside.iter().map(|path| format!("{root}/{path}")).collect();
            let paths = [&all[..], &paths, &[format!("{dir}/index")]].concat();
            for bits in 0..1 << all.len() {
                let mut leads: Vec<PathBuf> = (0..all.len())
                    .filter(|i| bits & (1 << i) != 0)
                    .map(|i| all[i].clone().into())
                    .collect();
                for _ in 0..2 {
                    let files = with(leads.clone());
                    for path in paths.iter().map(Path::new) {
                        let kept = leads.iter().any(|lead| path.starts_with(lead));
                        // A folder on the way to one is kept itself, but not what is in it.
                        let on_the_way = leads.iter().any(|lead| lead.starts_with(path));
                        let expected = policy::writable(&without, path) && !kept && !on_the_way;
                        let found = policy::writable(&files, path);
                        assert_eq!(found, expected, "{path:?} in {root} with {leads:?}");
                    }
                    // To keep a path is to show it on Linux, and to open a folder again there
                    // would undo that one around it is kept.
                    let (before, added) = files.split_at(without.len());
                    assert_eq!(before, without);
                    for (i, access) in added.iter().enumerate() {
                        let (Access::Keep(path) | Access::KeepAll(path)) = access else {
                            panic!("{access:?}");
                        };
                        assert!(policy::open(&files[..before.len() + i], path), "{path:?}");
                    }
                    leads.reverse();
                }
            }
        }
    }

    #[test]
    fn does_not_start_if_git_config_leads_to_the_project_itself() {
        let mut facts = facts();
        for (path, starts) in
            [("/home/me/app", false), ("/home/me/app/.git", false), ("/home/me", true)]
        {
            facts.git.as_mut().unwrap().leads = vec![path.into()];
            assert_eq!(build(&options(), &facts, Path::new("/run")).is_ok(), starts, "{path}");
        }
    }

    /// A socket at each place, got to straight, or by links at one or two others.
    #[test]
    fn no_socket_is_let_in_by_way_of_what_a_sandbox_can_write() {
        for (root, git) in LAYOUTS {
            let facts = |sockets| Facts {
                start: root.into(),
                sockets,
                git: git.map(|(dir, common_dir)| Git {
                    root: root.into(),
                    dir: dir.into(),
                    common_dir: common_dir.into(),
                    head: Some("abc".into()),
                    ..Default::default()
                }),
                ..facts()
            };
            let live = policy(&options(), &facts(vec![])).files;
            let other = "/home/me/.fsb/projects/other-1/home/s".to_string();
            let inside = [format!("{root}/s"), format!("{root}/.vscode/s"), other];
            let shared = git.map(|(_, common)| format!("{common}/s"));
            let main = git.and_then(|(_, common)| common.strip_suffix("/.git"));
            let main = main.map(|main| format!("{main}/s"));
            let outside = ["/home/me/app-not/s", "/srv/s", "/home/me/.fsb/s"].map(String::from);
            let places: Vec<_> =
                inside.iter().chain(&shared).chain(&main).chain(&outside).collect();
            assert!(outside.iter().all(|path| !writable(&live, path)), "{root}");
            let all = || places.iter().copied();
            for (path, a, b) in
                all().flat_map(|p| all().flat_map(move |a| all().map(move |b| (p, a, b))))
            {
                for links in [vec![], vec![a], vec![a, b]] {
                    let passed = links.iter().chain([&path]);
                    let safe = passed.clone().all(|place| outside.contains(place));
                    let socket = Followed {
                        path: path.into(),
                        links: links.iter().map(PathBuf::from).collect(),
                    };
                    let facts = facts(vec![socket.clone(), socket]);
                    for clone in [false, true] {
                        let options = Options { clone, ..options() };
                        match build(&options, &facts, Path::new("/run")) {
                            Ok(policy) => {
                                assert!(safe, "{root} {path} {links:?}");
                                assert_eq!(policy.sockets, [PathBuf::from(path)]);
                                let said = |note: &&String| note.contains(path.as_str());
                                assert_eq!(policy.notes.iter().filter(said).count(), 1);
                            }
                            Err(error) => assert!(!safe, "{root} {path} {links:?}: {error}"),
                        }
                    }
                }
            }
        }
    }

    /// As one run could then decide what the next may do.
    #[test]
    fn does_not_start_where_a_sandbox_can_write_the_users_options() {
        let home = "/home/me/.fsb/options";
        for (root, git) in LAYOUTS {
            for (path, link, safe) in [
                (home, None, true),
                ("/home/me/other/options", Some(home), true),
                (&*format!("{root}/options"), Some(home), false),
                ("/srv/options", Some(&*format!("{root}/options")), false),
                ("/home/me/.fsb/projects/other-1/home/options", Some(home), false),
            ] {
                let facts = Facts {
                    start: root.into(),
                    options: Followed {
                        path: path.into(),
                        links: link.iter().map(PathBuf::from).collect(),
                    },
                    git: git.map(|(dir, common_dir)| Git {
                        root: root.into(),
                        dir: dir.into(),
                        common_dir: common_dir.into(),
                        ..Default::default()
                    }),
                    ..facts()
                };
                let built = build(&options(), &facts, Path::new("/run"));
                assert_eq!(built.is_ok(), safe, "{root} {path} {link:?}");
            }
        }
        let facts = Facts {
            start: "/home/me/.fsb".into(),
            git: None,
            options: Followed { path: home.into(), links: vec![] },
            ..facts()
        };
        assert!(build(&options(), &facts, Path::new("/run")).is_err());
    }

    /// Settings kept in a repository at the home are no reason to refuse all sockets there.
    #[test]
    fn a_clone_of_the_home_itself_can_have_a_socket_in_it() {
        let mut facts = facts();
        let git = facts.git.as_mut().unwrap();
        (git.root, git.dir) = ("/home/me".into(), "/home/me/.git".into());
        git.common_dir = git.dir.clone();
        facts.sockets = vec![Followed { path: "/home/me/run/s".into(), links: vec![] }];
        let cloning = Options { clone: true, ..options() };
        assert_eq!(policy(&cloning, &facts).sockets, [Path::new("/home/me/run/s")]);
    }

    /// Each set of ports in use, with each that can be asked for, in any order and twice.
    #[test]
    fn a_server_here_is_open_only_if_asked_for() {
        const PORTS: [u16; 5] = [22, 80, 443, 5432, 11434];
        let subset = |bits: u32| -> Vec<u16> {
            (0..5).filter(|i| bits & (1 << i) != 0).map(|i| PORTS[i as usize]).collect()
        };
        for (busy, asked) in (0..32).flat_map(|busy| (0..32).map(move |asked| (busy, asked))) {
            let (busy, asked) = (subset(busy), subset(asked));
            let twice = asked.iter().rev().chain(&asked).copied().collect();
            let facts = Facts { busy_ports: busy.clone(), ..facts() };
            for (local_servers, open) in
                [(LocalServers::Only(twice), &asked), (LocalServers::All, &busy)]
            {
                let network = policy(&Options { local_servers, ..options() }, &facts).network;
                assert_eq!(network.sites, Sites::Public);
                assert_eq!(&network.servers, open, "busy {busy:?}");
                for port in PORTS {
                    let closed = busy.contains(&port) && !open.contains(&port);
                    assert_eq!(network.closed.contains(&port), closed, "{port}, busy {busy:?}");
                }
            }
        }
    }

    #[test]
    fn no_variable_passed_in_replaces_one_that_fsb_sets() {
        let mut facts = facts();
        facts.rustup = Some("/home/me/.rustup".into());
        facts.tool_env = vec![("PATH", "/tools".into()), ("SDKROOT", "/sdk".into())];
        let git = facts.git.as_mut().unwrap();
        (git.author_name, git.author_email) = (Some("Me".into()), Some("me@x".into()));
        let without = policy(&options(), &facts).env;
        for name in without.keys() {
            facts.env.insert(name.clone(), "outside".into());
        }
        let names = without.keys().map(|name| name.to_str().unwrap().to_string()).collect();
        assert_eq!(policy(&Options { env: names, ..options() }, &facts).env, without);
        assert!(without.len() > 10, "{without:?}");
    }
}

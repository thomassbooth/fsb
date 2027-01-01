//! Decides whether a command may join a run that is up. It gets what the run has, and no more:
//! so what was asked for beside that is refused, never added.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::{Access, Facts, LocalServers, Options, Policy, Result, Workspace, one_line};

/// What an fsb that joins says of itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Joining {
    pub name: String,
    /// What was asked for, as `asked` says it. None takes the run as it is.
    pub asked: Option<Vec<String>>,
    pub start: PathBuf,
    /// What must be readable to run the command, if it is not one of the system's.
    pub installed: Vec<PathBuf>,
}

/// The options that decide what a run may do, in a form that is the same for two that ask for
/// the same, in whatever order and by whatever links.
pub fn asked(options: &Options, facts: &Facts) -> Vec<String> {
    // Taken apart, so that a new option cannot be left out here.
    let Options {
        clone,
        only_listed,
        own_terminal: _, // of one command, not of the run
        dry_run: _,
        help: _,
        version: _,
        name: _,
        join: _,
        local_servers,
        domains,
        reads: _,   // as facts have them
        sockets: _, // these too
        env,
        may: _,
        environment: _,
        command: _,
    } = options;
    let mut asked = BTreeSet::new();
    let mut add = |option: &str, value: &str| asked.insert(one_line(&format!("{option} {value}")));
    if *clone {
        add("--clone", "");
    }
    if *only_listed {
        add("--only-listed", "");
    }
    for domain in domains {
        add("--allow", domain);
    }
    for path in &facts.reads {
        add("--read", &path.to_string_lossy());
    }
    for socket in facts.sockets.iter().chain(&facts.environment_sockets) {
        add("--socket", &socket.path.to_string_lossy());
    }
    for name in env {
        add("--env", name);
    }
    match local_servers {
        LocalServers::All => {
            add("--local", "");
        }
        LocalServers::Only(ports) => {
            for port in ports {
                add("--local", &port.to_string());
            }
        }
    }
    asked.iter().map(|option| option.trim_end().into()).collect()
}

/// Returns the folder that the command starts in. `name` and `has` are of the run, and `has`
/// is what `asked` said of it.
pub fn admit(policy: &Policy, name: &str, has: &[String], joining: &Joining) -> Result<PathBuf> {
    // Where upper and lower case are the same to the system, another name can lead here.
    if joining.name != name {
        return Err(format!("the run that is up has the name {name}").into());
    }
    if let Some(asked) = &joining.asked
        && asked != has
    {
        let list = |options: &[String]| match options.is_empty() {
            true => "none".into(),
            false => options.join(" "),
        };
        return Err(format!(
            "{name} was started with other options, and a run keeps those it has. It has: {}. \
             Asked for now: {}. Leave all of them out to take the run as it is, or start one \
             with another name",
            list(has),
            list(asked)
        )
        .into());
    }
    let (project, start) = match &policy.workspace {
        Workspace::Live { root } => (root, joining.start.clone()),
        Workspace::Clone { repo, root, .. } => (repo, root.clone()),
        Workspace::Empty { root } => (&policy.project, root.clone()),
    };
    if !joining.start.starts_with(project) {
        return Err(format!(
            "{name} is a run in {}, and this is another folder: go there, or start a run here",
            project.display()
        )
        .into());
    }
    let can_read = |path: &PathBuf| {
        let mut opened = policy.files.iter().filter_map(|access| match access {
            Access::Read(folder) | Access::Write(folder) => Some(folder),
            _ => None,
        });
        opened.any(|folder| path.starts_with(folder))
            || policy.system.iter().any(|folder| path.starts_with(folder))
    };
    if let Some(path) = joining.installed.iter().find(|path| !can_read(path)) {
        return Err(format!(
            "{name} cannot read {}, which the command is in. Start the run with --read for that",
            path.display()
        )
        .into());
    }
    Ok(start)
}

/// No sandbox may reach the sockets on which runs let others join: on Linux one that it can
/// see it can connect to, and so get into the run of another project.
pub fn keep_out_of(runs: &Path, files: &[Access]) -> Result<()> {
    for access in files {
        let (Access::Read(path) | Access::Write(path)) = access else { continue };
        if runs.starts_with(path) || path.starts_with(runs) {
            return Err(format!(
                "this would open up {}, and with it {}, from where other runs of fsb can be \
                 joined: name only the folders in it that are needed",
                path.display(),
                runs.display()
            )
            .into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{Followed, build};
    use super::*;

    const LINES: &[&[&str]] = &[
        &[],
        &["clone"],
        &["only"],
        &["only", "a.com"],
        &["only", "b.com"],
        &["read", "/data"],
        &["read", "/data/in"],
        &["socket", "/srv/s"],
        &["env", "A"],
        &["env", "TERM"],
        &["local", "80"],
        &["local", "5432"],
        &["local"],
        &["own"],
        &["name"],
    ];

    /// What up to three of the lines ask for, with the facts that go with them.
    fn asks(lines: &[usize]) -> (Options, Facts) {
        let mut options = Options::default();
        let mut facts = Facts {
            home: "/home/me".into(),
            start: "/home/me/app".into(),
            program: "/bin/sh".into(),
            runs: "/home/me/.fsb/runs".into(),
            options: Followed { path: "/home/me/.fsb/options".into(), links: vec![] },
            env: ["A", "TERM"].map(|name| (name.into(), "x".into())).into(),
            busy_ports: vec![80, 5432],
            ..Default::default()
        };
        for line in lines.iter().map(|line| LINES[*line]) {
            match *line {
                ["clone"] => options.clone = true,
                ["only"] => options.only_listed = true,
                ["only", site] => {
                    options.only_listed = true;
                    options.domains.push(site.into());
                }
                ["read", path] => facts.reads.push(path.into()),
                ["socket", path] => {
                    facts.sockets.push(Followed { path: path.into(), links: vec![] });
                }
                ["env", name] => options.env.push(name.into()),
                ["local", port] => {
                    if let LocalServers::Only(ports) = &mut options.local_servers {
                        ports.push(port.parse().unwrap());
                    }
                }
                ["local"] => options.local_servers = LocalServers::All,
                ["own"] => options.own_terminal = true,
                ["name"] => options.name = Some("a".into()),
                _ => {}
            }
        }
        (options, facts)
    }

    /// Each two lists of up to two options: what says the same allows the same, so nobody is
    /// let into a run that allows other things than were asked for.
    #[test]
    fn who_asks_for_the_same_is_allowed_the_same() {
        let all = 0..LINES.len();
        let lists: Vec<Vec<usize>> =
            all.clone().flat_map(|a| all.clone().map(move |b| vec![a, b])).collect();
        let sorted = |mut list: Vec<String>| {
            list.sort();
            list.dedup();
            list
        };
        let runs: Vec<_> = lists
            .iter()
            .map(|lines| {
                let (options, facts) = asks(lines);
                let policy = build(&options, &facts, Path::new("/run")).unwrap();
                let mut env: Vec<_> =
                    policy.passed.iter().map(|name| format!("{name:?}")).collect();
                env.extend(policy.sockets.iter().map(|path| format!("socket {path:?}")));
                env.extend(policy.files.iter().map(|access| format!("{access:?}")));
                let sites = format!("{:?}", policy.network.sites);
                let allows = (sites, policy.network.servers, policy.workspace, sorted(env));
                (lines, asked(&options, &facts), allows)
            })
            .collect();
        let mut same = 0;
        for (a, asked_a, allows_a) in &runs {
            for (b, asked_b, allows_b) in &runs {
                if asked_a == asked_b {
                    same += 1;
                    // Sites are listed as they were given, so twice the same is another list.
                    assert!(a.len() != b.len() || allows_a.1 == allows_b.1, "{a:?} {b:?}");
                    assert_eq!(
                        (&allows_a.2, &allows_a.3),
                        (&allows_b.2, &allows_b.3),
                        "{a:?} {b:?}"
                    );
                    let sites = |allows: &String, site| allows.contains(site);
                    for site in ["Public", "a.com", "b.com"] {
                        let (a_has, b_has) = (sites(&allows_a.0, site), sites(&allows_b.0, site));
                        assert_eq!(a_has, b_has, "{a:?} {b:?}");
                    }
                }
            }
        }
        // More than each with itself: the order does not matter, nor what is given twice.
        assert!(same > runs.len() * 2, "{same}");
    }

    /// Each folder to start in and program to run, in each kind of run.
    #[test]
    fn a_join_stays_in_the_project_and_runs_what_the_run_can_read() {
        for clone in [0, 1] {
            let (options, facts) = asks(&[clone, 5]);
            let policy = build(&options, &facts, Path::new("/run")).unwrap();
            for (start, is_in) in [
                ("/home/me/app", true),
                ("/home/me/app/src", true),
                ("/home/me/app-not", false),
                ("/home/me", false),
                ("/run/work", false),
            ] {
                for (installed, can_read) in
                    [(None, true), (Some("/data/tool"), true), (Some("/home/me/bin/tool"), false)]
                {
                    let joining = Joining {
                        name: "a".into(),
                        asked: None,
                        start: start.into(),
                        installed: installed.iter().map(PathBuf::from).collect(),
                    };
                    let admitted = admit(&policy, "a", &[], &joining);
                    assert_eq!(admitted.is_ok(), is_in && can_read, "{start} {installed:?}");
                    if let Ok(folder) = admitted {
                        let root = policy.workspace.root();
                        assert!(folder.starts_with(root), "{folder:?}");
                        assert!(clone == 1 || folder == Path::new(start), "{folder:?}");
                    }
                    assert!(admit(&policy, "A", &[], &joining).is_err());
                }
            }
        }
    }

    /// Each folder around, at, in and beside the one with the sockets.
    #[test]
    fn nothing_that_is_opened_leads_to_the_sockets_of_runs() {
        let runs = Path::new("/home/me/.fsb/runs");
        for (path, safe) in [
            ("/", false),
            ("/home/me", false),
            ("/home/me/.fsb", false),
            ("/home/me/.fsb/runs", false),
            ("/home/me/.fsb/runs/a/socket", false),
            ("/home/me/.fsb/runs-not", true),
            ("/home/me/.fsb/setup", true),
            ("/data", true),
        ] {
            for access in [Access::Read(path.into()), Access::Write(path.into())] {
                let files = [Access::Read("/usr".into()), access];
                assert_eq!(keep_out_of(runs, &files).is_ok(), safe, "{files:?}");
            }
        }
    }
}

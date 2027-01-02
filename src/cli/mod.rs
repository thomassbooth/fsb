//! The options: from the user's file, the environment and the command line.
use std::ffi::OsString;
use std::iter::Peekable;
use std::path::Path;

use crate::core::{LocalServers, OPTIONS_FILE, Options, Result, one_line};

/// The variable with options of the environment's.
pub const VARIABLE: &str = "FSB_OPTIONS";

pub const USAGE: &str = "\
usage: fsb [OPTIONS] [--] [COMMAND [ARGS...]]

Opens a terminal, or runs COMMAND, with this project and the internet, and nothing else
of yours: not your other files, keys, environment, local servers or network. All that it
sends goes through a proxy, so what does not use one has no internet.

It works in this very folder, or all of the git repository that it is in. Git's hooks
and config, and settings of editors and coding agents, cannot be changed.

Each project has a home folder of its own, which lasts. What you put in ~/.fsb/setup is
copied to all of them. Options that you always want go in ~/.fsb/options, one on each line.
FSB_OPTIONS can hold more in the same way, but only to allow less, or what that file lets it.

  --clone          work in a clone, and bring changes back as a branch, fsb/<id>
  --only-listed    allow only HTTPS to common package registries and GitHub
  --allow DOMAIN   as --only-listed, with DOMAIN too, or *.DOMAIN for its subdomains
  --read PATH      also allow reading PATH
  --socket PATH    also allow connecting to the Unix socket PATH outside. Whatever listens
                   there decides what the sandbox may do with it
  --env NAME       pass the environment variable NAME in
  --local [PORT]   also allow connecting to the server on PORT of this machine, such as
                   a local model, or without PORT to all that run now
  --own-terminal   hand fsb's own terminal to COMMAND, for a program that opens a terminal
                   only to run fsb in it. Refused in a shell, which COMMAND could type into
  --name NAME      give this run a name, by which others can join it
  --join NAME      run COMMAND in the run of that name, which has to be up, with the options
                   that it has. It ends with the last command in it
  --dry-run        show what would be allowed, without running it
  --version        show the version
  --help           show this
";

/// Adds the command line to the options of the user's file.
pub fn parse(args: impl Iterator<Item = OsString>, mut options: Options) -> Result<Options> {
    let mut args = args.peekable();
    while let Some(flag) = args.next_if(|a| a.as_encoded_bytes().starts_with(b"-")) {
        if flag == "--" {
            break;
        }
        option(&mut options, &flag.to_string_lossy(), &mut args)?;
    }
    options.command = args.collect();
    if options.join.is_some() && options.name.is_some() {
        return Err("--join takes the name of a run that is up, so --name cannot be with it".into());
    }
    if options.join.is_some() && options.dry_run {
        return Err(
            "--dry-run shows what a new run would be allowed, so it cannot be with --join".into()
        );
    }
    Ok(options)
}

/// A name that can be that of a folder on any system, and no option or hidden file.
fn run_name(name: String) -> Result<String> {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte);
    if name.len() > 64
        || !name.bytes().all(plain)
        || name.starts_with(['-', '.'])
        || name.is_empty()
    {
        return Err("the name of a run has up to 64 letters, digits, - _ or ., and begins with a \
                    letter, a digit or _"
            .into());
    }
    Ok(name)
}

/// Adds one option, with its value if it takes one.
fn option(
    options: &mut Options,
    flag: &str,
    args: &mut Peekable<impl Iterator<Item = OsString>>,
) -> Result<()> {
    let switch = match flag {
        "--clone" => Some(&mut options.clone),
        "--only-listed" => Some(&mut options.only_listed),
        "--own-terminal" => Some(&mut options.own_terminal),
        "--dry-run" => Some(&mut options.dry_run),
        "--version" => Some(&mut options.version),
        "--help" => Some(&mut options.help),
        _ => None,
    };
    if let Some(switch) = switch {
        *switch = true;
        return Ok(());
    }
    if flag == "--local" {
        // No command is named by digits alone, so those are a port.
        let digits = |arg: &OsString| arg.as_encoded_bytes().iter().all(u8::is_ascii_digit);
        match args.next_if(|arg| !arg.is_empty() && digits(arg)) {
            Some(port) => add_port(&mut options.local_servers, &port.to_string_lossy())?,
            None => options.local_servers = LocalServers::All,
        }
        return Ok(());
    }
    if !["--allow", "--read", "--socket", "--env", "--name", "--join"].contains(&flag) {
        return Err(format!("unknown option {flag}. fsb --help shows them all").into());
    }
    let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
    let value = value.into_string().map_err(|_| format!("{flag} needs UTF-8 text"))?;
    match flag {
        "--allow" => {
            options.only_listed = true;
            options.domains.push(value.to_ascii_lowercase());
        }
        "--read" => options.reads.push(value.into()),
        "--socket" => options.sockets.push(value.into()),
        "--name" => options.name = Some(run_name(value)?),
        "--join" => options.join = Some(run_name(value)?),
        _ => options.env.push(value),
    }
    Ok(())
}

/// The options in the user's own file. It may hold any, and says with `may` which of those
/// that allow more the environment can add.
pub fn file(text: &str, home: &Path) -> Result<Options> {
    let mut options = Options::default();
    for (number, line) in lines(text) {
        let added = match line.split_once(char::is_whitespace) {
            Some(("may", rest)) => may(&mut options, rest.trim_start()),
            _ => add(&mut options, line),
        };
        added.map_err(|error| format!("~/{OPTIONS_FILE}, line {number}: {error}"))?;
    }
    if options.help || options.version || options.name.is_some() || options.join.is_some() {
        return Err(format!(
            "~/{OPTIONS_FILE}: --help, --version, --name and --join cannot be in it"
        )
        .into());
    }
    let paths = options.reads.iter_mut().chain(&mut options.sockets);
    for path in paths.chain(&mut options.may.sockets) {
        if let Ok(inside) = path.strip_prefix("~") {
            *path = home.join(inside);
        }
        // Else it would be another in each project, and there a sandbox could make it.
        if !path.is_absolute() {
            let path = path.display();
            return Err(format!("~/{OPTIONS_FILE}: {path} has to begin with / or ~/").into());
        }
    }
    Ok(options)
}

fn may(options: &mut Options, line: &str) -> Result<()> {
    let mut named = Options::default();
    add(&mut named, line)?;
    let Options { sockets, env, .. } = named.clone();
    if named != (Options { sockets, env, ..Default::default() }) {
        return Err("only --socket FOLDER or --env NAME can follow may".into());
    }
    options.may.sockets.extend(named.sockets);
    options.may.env.extend(named.env);
    Ok(())
}

/// Adds the options of the environment, which something in a project can have set, such as
/// a `.env` that the last run wrote. So they may only allow less, or what the file lets them.
/// Whether a socket is one of those is known only once links are followed: see `core::build`.
pub fn environment(mut options: Options, text: &str) -> Result<Options> {
    let only_listed = options.only_listed;
    for (_, line) in lines(text) {
        let shown = one_line(line);
        let mut added = Options::default();
        add(&mut added, line).map_err(|error| one_line(&format!("{VARIABLE}: {error}")))?;
        // Taken apart, so that a new option cannot be left out here.
        let Options {
            clone,
            only_listed: lists,
            own_terminal,
            dry_run,
            help,
            version,
            name,
            join,
            local_servers,
            domains,
            reads,
            sockets,
            env,
            may: _,
            environment: _,
            command: _,
        } = added;
        if own_terminal
            || dry_run
            || help
            || version
            || name.is_some()
            || join.is_some()
            || local_servers != LocalServers::default()
            || !reads.is_empty()
        {
            return Err(format!(
                "{VARIABLE} may not add {shown}. Put it in ~/{OPTIONS_FILE} or on the command line"
            )
            .into());
        }
        if env.iter().any(|name| !options.may.env.contains(name)) {
            return Err(format!(
                "{VARIABLE} may not add {shown}: ~/{OPTIONS_FILE} has no line \"may --env NAME\" \
                 for that name"
            )
            .into());
        }
        if only_listed && domains.iter().any(|domain| !options.domains.contains(domain)) {
            return Err(format!(
                "{VARIABLE} may not add {shown}, as your own options allow only listed sites. \
                 Put it in ~/{OPTIONS_FILE} or on the command line"
            )
            .into());
        }
        options.clone |= clone;
        options.only_listed |= lists;
        options.domains.extend(domains);
        options.env.extend(env);
        options.environment.sockets.extend(sockets);
        options.environment.lines.push(line.into());
    }
    Ok(options)
}

/// The lines that hold something, with their numbers. One that begins with # is a comment.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let lines = text.lines().enumerate().map(|(i, line)| (i + 1, line.trim()));
    lines.filter(|(_, line)| !line.is_empty() && !line.starts_with('#'))
}

/// Adds the option on a line. Its value is all that follows, as a path can have spaces.
fn add(options: &mut Options, line: &str) -> Result<()> {
    let (flag, value) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let value = value.trim_start();
    let spaces = value.contains(char::is_whitespace) && ["--allow", "--env"].contains(&flag);
    let mut args = Some(value).filter(|v| !v.is_empty()).map(OsString::from).into_iter().peekable();
    option(options, flag, &mut args)?;
    if spaces || args.next().is_some() {
        return Err(format!("{line}: put each option on a line of its own").into());
    }
    Ok(())
}

fn add_port(servers: &mut LocalServers, port: &str) -> Result<()> {
    let port = port.parse().ok().filter(|port| *port != 0);
    let port = port.ok_or("--local needs a port from 1 to 65535")?;
    if let LocalServers::Only(ports) = servers {
        ports.push(port);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{Access, Facts, Followed, Git, Policy, Sites, build};
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    const WORDS: &[&str] = &[
        "--clone",
        "--dry-run",
        "--allow",
        "--env",
        "--socket",
        "--local",
        "--",
        "5432",
        "tool",
        "-x",
    ];

    fn parsed(words: &[&str]) -> Option<Options> {
        parse(words.iter().map(OsString::from), Options::default()).ok()
    }

    /// Tries each line of up to five words, with one more word after it.
    #[test]
    fn what_follows_the_command_is_the_commands_own() {
        let mut lines = vec![Vec::new()];
        let mut accepted = 0;
        for _ in 0..5 {
            lines = lines
                .iter()
                .flat_map(|line| WORDS.iter().map(move |word| [&line[..], &[*word]].concat()))
                .collect();
            for line in &lines {
                let Some(options) = parsed(line) else { continue };
                accepted += 1;
                let command: Vec<_> = options.command.iter().map(|w| w.to_str().unwrap()).collect();
                let before = &line[..line.len() - command.len()];
                assert!(line.ends_with(&command), "{line:?}");
                if command.is_empty() {
                    continue;
                }
                assert!(!command[0].starts_with('-') || before.last() == Some(&"--"), "{line:?}");
                for word in WORDS {
                    let mut longer = options.clone();
                    longer.command.push(word.into());
                    assert_eq!(parsed(&[&line[..], &[*word]].concat()), Some(longer), "{line:?}");
                }
            }
        }
        assert!(accepted > 1000, "{accepted}");
        assert_eq!(parsed(&["--", "-x"]).unwrap().command, ["-x"]);
    }

    #[test]
    fn local_takes_a_port_if_one_follows() {
        let servers = |words: &[&str]| parsed(words).map(|options| options.local_servers);
        assert_eq!(servers(&["--local", "tool"]), Some(LocalServers::All));
        assert_eq!(servers(&["--local", "65535", "tool"]), Some(LocalServers::Only(vec![65535])));
        for port in ["0", "65536"] {
            assert_eq!(servers(&["--local", port, "tool"]), None);
        }
    }

    /// Where a path leads, with a link in the folder of gates that goes out of it, one that
    /// goes in, and one that the sandbox left in the project.
    fn follow(path: &Path) -> Followed {
        let (real, links) = match path.to_str().unwrap() {
            "/gates/out" => ("/run/docker", vec!["/gates/out"]),
            "/in" => ("/gates/a b", vec!["/in"]),
            "/app/link" => ("/gates/a b", vec!["/app/link"]),
            path => (path, vec![]),
        };
        Followed { path: real.into(), links: links.into_iter().map(PathBuf::from).collect() }
    }

    fn policy(options: &Options) -> Option<Policy> {
        let facts = Facts {
            home: "/home/me".into(),
            start: "/app".into(),
            program: "/bin/sh".into(),
            runs: "/home/me/.fsb/runs".into(),
            doubt: None,
            git: Some(Git {
                root: "/app".into(),
                dir: "/app/.git".into(),
                common_dir: "/app/.git".into(),
                head: Some("abc".into()),
                ..Default::default()
            }),
            reads: options.reads.clone(),
            sockets: options.sockets.iter().map(|path| follow(path)).collect(),
            environment_sockets: options
                .environment
                .sockets
                .iter()
                .map(|path| follow(path))
                .collect(),
            env: ["A", "B", "TERM"].map(|name| (name.into(), "x".into())).into(),
            busy_ports: vec![80, 5432],
            ..Default::default()
        };
        build(options, &facts, Path::new("/run")).ok()
    }

    /// Up to `most` of the lines, in any order and also twice.
    fn texts(lines: &[&str], most: usize) -> Vec<String> {
        let mut all = vec![String::new()];
        let mut last = all.clone();
        for _ in 0..most {
            last =
                last.iter().flat_map(|t| lines.iter().map(move |l| format!("{t}{l}\n"))).collect();
            all.extend(last.clone());
        }
        all
    }

    /// Each file, command line and environment of a few options, against the same run
    /// without the environment.
    #[test]
    fn the_environment_never_widens_beyond_the_file() {
        const FILE: &[&str] = &[
            "--only-listed",
            "--allow a.com",
            "--socket /run/docker",
            "--env A",
            "may --socket /gates",
            "may --socket /in",
            "may --env A",
        ];
        const ENVIRONMENT: &[&str] = &[
            "--clone",
            "--only-listed",
            "--allow a.com",
            "--allow b.com",
            "--socket /gates/a b",
            "--socket /gates/out",
            "--socket /gates-not/a",
            "--socket /in",
            "--socket /app/link",
            "--socket /run/docker",
            "--env A",
            "--env B",
            "--env A B",
            "--read /home/me",
            "--local",
            "--local 80",
            "--own-terminal",
            "--name a",
            "--join a",
            "--dry-run",
            "--version",
            "--help",
            "may --env B",
            "may --socket /run",
            "--",
            "tool",
            "--clone --read /home/me",
            "# --env B",
        ];
        const LINES: &[&[&str]] = &[&[], &["--clone"], &["--allow", "b.com"], &["--local", "80"]];
        let environments = texts(ENVIRONMENT, 2);
        let mut added = BTreeSet::new();
        for text in texts(FILE, 2) {
            let may = |what: &str| text.lines().any(|line| line == format!("may {what}"));
            for words in LINES {
                let words = words.iter().chain(&["tool"]).map(OsString::from);
                let own = parse(words, file(&text, Path::new("/home/me")).unwrap()).unwrap();
                let without = policy(&own).unwrap();
                for environment in &environments {
                    let Ok(options) = super::environment(own.clone(), environment) else {
                        continue;
                    };
                    let Some(with) = policy(&options) else { continue };
                    let case = format!("{text}{words:?}\n{environment}", words = own.command);
                    let lines = environment.lines().filter(|line| !line.starts_with('#'));
                    added.extend(lines.clone());
                    for line in lines {
                        let note = format!("FSB_OPTIONS in the environment added {line}");
                        assert!(with.notes.contains(&note), "{case}");
                    }
                    match (&with.network.sites, &without.network.sites) {
                        (_, Sites::Public) => {}
                        (Sites::Listed(with), Sites::Listed(without)) => {
                            assert!(with.iter().all(|site| without.contains(site)), "{case}");
                        }
                        (Sites::Public, _) => panic!("{case}"),
                    }
                    assert_eq!(with.network.servers, without.network.servers, "{case}");
                    for socket in with.sockets.iter().filter(|s| !without.sockets.contains(s)) {
                        assert!(may("--socket /gates") && socket.starts_with("/gates"), "{case}");
                    }
                    for name in with.env.keys().filter(|name| !without.env.contains_key(*name)) {
                        assert!(may("--env A") && name == "A", "{case}");
                    }
                    let opens = |policy: &Policy| -> Vec<Access> {
                        let opens = |a: &&Access| matches!(a, Access::Read(_) | Access::Write(_));
                        policy.files.iter().filter(opens).cloned().collect()
                    };
                    let before = opens(&without);
                    assert!(opens(&with).iter().all(|access| before.contains(access)), "{case}");
                    if with.workspace == without.workspace {
                        assert_eq!(with.files, without.files, "{case}");
                    }
                    assert_eq!(with.command, without.command, "{case}");
                    assert_eq!(with.own_terminal, without.own_terminal, "{case}");
                    assert_eq!(options.dry_run, own.dry_run, "{case}");
                    assert_eq!((&options.name, &options.join), (&None, &None), "{case}");
                }
            }
        }
        // And all that it may add can be added.
        let expected = [
            "--allow a.com",
            "--allow b.com",
            "--clone",
            "--env A",
            "--only-listed",
            "--socket /gates/a b",
            "--socket /in",
        ];
        assert_eq!(added.into_iter().collect::<Vec<_>>(), expected);
    }

    #[test]
    fn the_file_takes_each_option_on_a_line_of_its_own() {
        let file = |text: &str| file(text, Path::new("/home/me"));
        let text =
            "# mine\r\n\n  --read ~/two words \n--local 80\n--env\tA\nmay --socket ~/gates\n";
        let expected = Options {
            reads: vec!["/home/me/two words".into()],
            local_servers: LocalServers::Only(vec![80]),
            env: vec!["A".into()],
            may: crate::core::May { sockets: vec!["/home/me/gates".into()], env: vec![] },
            ..Default::default()
        };
        assert_eq!(file(text).unwrap(), expected);
        for wrong in [
            "--read here",
            "--socket ../s",
            "may --socket gates",
            "--only-listed --clone",
            "--clone tool",
            "--local x",
            "--env A B",
            "--allow",
            "--",
            "tool",
            "may",
            "may --read /a",
            "may --clone",
            "may --allow a.com",
            "may may --env A",
            "--help",
            "--version",
            "--name a",
            "--join a",
            "may --name a",
        ] {
            assert!(file(wrong).is_err(), "{wrong}");
        }
    }
}

//! The command line.
use std::ffi::OsString;

use crate::core::{LocalServers, Options, Result};

pub const USAGE: &str = "\
usage: fsb [OPTIONS] [--] [COMMAND [ARGS...]]

Opens a terminal, or runs COMMAND, with this project and the internet, and nothing else
of yours: not your other files, keys, environment, local servers or network. All that it
sends goes through a proxy, so what does not use one has no internet.

It works in this very folder, or all of the git repository that it is in. Git's hooks
and config, and settings of editors and coding agents, cannot be changed.

Each project has a home folder of its own, which lasts. What you put in ~/.fsb/setup is
copied to all of them.

  --clone          work in a clone, and bring changes back as a branch, fsb/<id>
  --only-listed    allow only HTTPS to common package registries and GitHub
  --allow DOMAIN   as --only-listed, with DOMAIN too, or *.DOMAIN for its subdomains
  --read PATH      also allow reading PATH
  --socket PATH    also allow connecting to the Unix socket PATH outside. Whatever listens
                   there decides what the sandbox may do with it
  --env NAME       pass the environment variable NAME in
  --local [PORT]   also allow connecting to the server on PORT of this machine, such as
                   a local model, or without PORT to all that run now
  --dry-run        show what would be allowed, without running it
  --help           show this
";

pub fn parse(args: impl Iterator<Item = OsString>) -> Result<Options> {
    let mut args = args.peekable();
    let mut options = Options::default();
    while let Some(flag) = args.next_if(|a| a.as_encoded_bytes().starts_with(b"-")) {
        if flag == "--" {
            break;
        }
        let flag = flag.to_string_lossy().into_owned();
        let switch = match flag.as_str() {
            "--clone" => Some(&mut options.clone),
            "--only-listed" => Some(&mut options.only_listed),
            "--dry-run" => Some(&mut options.dry_run),
            "--help" => Some(&mut options.help),
            _ => None,
        };
        if let Some(switch) = switch {
            *switch = true;
            continue;
        }
        if flag == "--local" {
            // No command is named by digits alone, so those are a port.
            let digits = |arg: &OsString| arg.as_encoded_bytes().iter().all(u8::is_ascii_digit);
            match args.next_if(|arg| !arg.is_empty() && digits(arg)) {
                Some(port) => add_port(&mut options.local_servers, &port.to_string_lossy())?,
                None => options.local_servers = LocalServers::All,
            }
            continue;
        }
        if !["--allow", "--read", "--socket", "--env"].contains(&flag.as_str()) {
            return Err(format!("unknown option {flag}\n\n{USAGE}").into());
        }
        let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
        let value = value.into_string().map_err(|_| format!("{flag} needs UTF-8 text"))?;
        match flag.as_str() {
            "--allow" => {
                options.only_listed = true;
                options.domains.push(value.to_ascii_lowercase());
            }
            "--read" => options.reads.push(value.into()),
            "--socket" => options.sockets.push(value.into()),
            _ => options.env.push(value),
        }
    }
    options.command = args.collect();
    Ok(options)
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
        parse(words.iter().map(OsString::from)).ok()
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
}

//! Compares what a run needs with what this machine can enforce, so that no protection is
//! ever weaker without a word.
use std::fmt;

use super::{Access, LocalServers, Network, Policy, Result};

/// How well this machine can enforce one protection. The text says what is wrong, and what
/// to do about it if there is something.
#[derive(Clone, Debug, Default, PartialEq)]
#[allow(dead_code, reason = "not every system needs each of them")]
pub enum Support {
    #[default]
    Full,
    /// Always weaker on this system, whatever its user does.
    Limited(String),
    /// Weaker because of how this machine is.
    Weaker(String),
    /// Without it the command could get out.
    Missing(String),
}

#[derive(Clone, Debug, Default)]
pub struct Capabilities {
    /// Whether programs can be locked in at all.
    pub isolation: Support,
    /// Ending all that a run has started.
    pub leftovers: Support,
    /// With an open network: closing the ports of this machine's servers.
    pub local_servers: Support,
    /// With an open network: closing sockets that have no file.
    pub abstract_sockets: Support,
    /// With listed domains only: opening a server of this machine all the same.
    pub listed_and_local: Support,
    /// Keeping files from being made.
    pub kept_files: Support,
    /// Keeping a repository from being made.
    pub repository_place: Support,
}

/// Where a run is less protected than its policy says.
#[derive(Debug, Default, PartialEq)]
pub struct Shortfalls {
    pub limited: Vec<String>,
    pub weaker: Vec<String>,
}

impl fmt::Display for Shortfalls {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for (name, all) in [("weaker", &self.weaker), ("limit", &self.limited)] {
            for why in all {
                writeln!(f, "{name:<9} {why}")?;
            }
        }
        Ok(())
    }
}

/// Fails if something that the policy needs is missing.
pub fn compare(policy: &Policy, capabilities: &Capabilities) -> Result<Shortfalls> {
    let open = matches!(policy.network, Network::Open { .. });
    let listed_and_local = matches!(&policy.network, Network::Listed { local_servers, .. }
        if *local_servers != LocalServers::default());
    let keeps = policy.files.iter().any(|a| matches!(a, Access::Keep(_) | Access::KeepAll(_)));
    let keeps_repository = policy
        .files
        .iter()
        .any(|access| matches!(access, Access::KeepAll(path) if path.ends_with(".git")));

    // Taken apart, so that a new protection cannot be left out here.
    let Capabilities {
        isolation,
        leftovers,
        local_servers,
        abstract_sockets,
        listed_and_local: both,
        kept_files,
        repository_place,
    } = capabilities;
    let needs = [
        (true, isolation),
        (true, leftovers),
        (open, local_servers),
        (open, abstract_sockets),
        (listed_and_local, both),
        (keeps, kept_files),
        (keeps_repository, repository_place),
    ];
    let (mut shortfalls, mut missing) = (Shortfalls::default(), Vec::new());
    for (_, support) in needs.into_iter().filter(|(needed, _)| *needed) {
        match support {
            Support::Full => {}
            Support::Limited(why) => shortfalls.limited.push(why.clone()),
            Support::Weaker(why) => shortfalls.weaker.push(why.clone()),
            Support::Missing(why) => missing.push(why.as_str()),
        }
    }
    if missing.is_empty() { Ok(shortfalls) } else { Err(missing.join("\nfsb: ").into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: [&str; 7] =
        ["isolation", "leftovers", "ports", "sockets", "both", "files", "repository"];

    fn support(kind: usize, name: &str) -> Support {
        match kind {
            0 => Support::Full,
            1 => Support::Limited(name.into()),
            2 => Support::Weaker(name.into()),
            _ => Support::Missing(name.into()),
        }
    }

    /// Each kind of support for each protection, with each kind of policy.
    #[test]
    fn nothing_that_is_needed_falls_short_without_a_word() {
        let open = || Network::Open { closed: vec![] };
        let listed = |local_servers| Network::Listed { domains: vec![], local_servers };
        let none = LocalServers::default;
        let settings = || vec![Access::KeepAll("/app/.vscode".into())];
        let no_git = || vec![Access::KeepAll("/app/.git".into())];
        // The network, the files, and which protections a run needs then.
        let policies = [
            (open(), vec![], "isolation leftovers ports sockets"),
            (open(), settings(), "isolation leftovers ports sockets files"),
            (open(), no_git(), "isolation leftovers ports sockets files repository"),
            (listed(none()), settings(), "isolation leftovers files"),
            (listed(LocalServers::All), vec![], "isolation leftovers both"),
            (
                listed(LocalServers::Only(vec![1])),
                no_git(),
                "isolation leftovers both files repository",
            ),
        ];
        for (network, files, needed) in policies {
            let policy = Policy::example(network, files);
            for code in 0..4usize.pow(7) {
                let kind = |i: usize| code / 4usize.pow(i as u32) % 4;
                let at = |i: usize| support(kind(i), NAMES[i]);
                let capabilities = Capabilities {
                    isolation: at(0),
                    leftovers: at(1),
                    local_servers: at(2),
                    abstract_sockets: at(3),
                    listed_and_local: at(4),
                    kept_files: at(5),
                    repository_place: at(6),
                };
                let of = |wanted: usize| -> Vec<&str> {
                    (0..7)
                        .filter(|i| kind(*i) == wanted && needed.split(' ').any(|n| n == NAMES[*i]))
                        .map(|i| NAMES[i])
                        .collect()
                };
                match compare(&policy, &capabilities) {
                    Ok(found) => {
                        assert!(of(3).is_empty(), "started without {:?}", of(3));
                        assert_eq!((found.limited, found.weaker), (own(of(1)), own(of(2))));
                    }
                    Err(error) => {
                        let error = error.to_string();
                        let named: Vec<_> = error.split("\nfsb: ").collect();
                        assert!(!of(3).is_empty() && named == of(3), "{error}");
                    }
                }
            }
        }
    }

    fn own(names: Vec<&str>) -> Vec<String> {
        names.into_iter().map(String::from).collect()
    }
}

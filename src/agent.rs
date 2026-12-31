//! What fsb knows of the coding agents. Any other can be named with --agent.
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// An agent's name, its programs if they have other names, and its services.
type Entry = (&'static str, &'static [&'static str], &'static [&'static str]);

const ANTHROPIC: &[&str] = &["api.anthropic.com", "platform.claude.com", "claude.ai"];
const OPENAI: &[&str] = &["api.openai.com", "auth.openai.com", "chatgpt.com"];
const GOOGLE: &[&str] =
    &["generativelanguage.googleapis.com", "cloudcode-pa.googleapis.com", "oauth2.googleapis.com"];

#[rustfmt::skip]
const AGENTS: &[Entry] = &[
    ("claude", &[], ANTHROPIC),
    ("codex", &[], OPENAI),
    ("gemini", &[], GOOGLE),
    ("antigravity", &["agy", "antigravity-cli"], GOOGLE),
    ("copilot", &[], &["api.githubcopilot.com", "*.githubcopilot.com"]),
    ("cursor", &["cursor-agent"], &["cursor.com", "*.cursor.sh"]),
    ("droid", &[], &["*.factory.ai"]),
    ("opencode", &[], &["opencode.ai", "*.opencode.ai", "models.dev"]),
    ("aider", &[], &[]), ("amp", &[], &[]), ("cline", &[], &[]), ("devin", &[], &[]),
    ("grok", &[], &[]), ("hermes", &["hermes-agent"], &[]), ("kilo", &["kilocode"], &[]),
    ("kimi", &["kimi-code"], &[]), ("kiro", &["kiro-cli"], &[]), ("letta", &["letta-code"], &[]),
    ("maki", &[], &[]), ("mastracode", &[], &[]), ("muse", &["muse-code"], &[]), ("omp", &[], &[]),
    ("pi", &[], &[]), ("qoder", &["qodercli"], &[]), ("qwen", &[], &[]),
];

pub fn of_program(program: &OsStr) -> Option<&'static str> {
    let name = Path::new(program).file_name()?.to_str()?;
    AGENTS
        .iter()
        .find(|(agent, programs, _)| *agent == name || programs.contains(&name))
        .map(|(agent, ..)| *agent)
}

pub fn domains(agent: &str) -> &'static [&'static str] {
    AGENTS.iter().find(|(name, ..)| *name == agent).map_or(&[], |(.., domains)| domains)
}

/// Agent names become folder names and arguments.
pub fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && !name.starts_with('-')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Installs whose programs are beside things that must stay out of reach.
const SPREAD_OUT: &[(&str, &[&str])] =
    &[("pi", &[".pi/agent/bin", ".pi/agent/install", ".local/share/pi-node"])];

/// Where in the home folder an agent is installed, if its program does not tell.
pub fn install_folders(agent: &str, home: &Path) -> Vec<PathBuf> {
    let folders = SPREAD_OUT.iter().find(|(name, _)| *name == agent).map_or(&[][..], |(_, f)| f);
    folders.iter().map(|folder| home.join(folder)).filter(|folder| folder.is_dir()).collect()
}

/// What must be readable to run a program that is installed in the home folder.
pub fn install_paths(program: &Path, home: &Path) -> Vec<PathBuf> {
    let Ok(real) = program.canonicalize() else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for path in [program, &real] {
        if path.starts_with(home) {
            paths.push(path.to_path_buf());
        }
    }
    if !real.starts_with(home) {
        return paths;
    }
    // A script in a package needs the packages beside it.
    let modules = real.ancestors().filter(|p| p.ends_with("node_modules")).last();
    // A folder of its own, but never one that is shared, such as ~/.local/bin.
    let own =
        real.parent().filter(|p| !p.ends_with("bin") && *p != home && p.parent() != Some(home));
    paths.extend(modules.or(own).map(Path::to_path_buf));
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_are_known_by_name() {
        for (program, agent) in
            [("claude", "claude"), ("/opt/x/cursor-agent", "cursor"), ("agy", "antigravity")]
        {
            assert_eq!(of_program(OsStr::new(program)), Some(agent));
        }
        assert_eq!(of_program(OsStr::new("npm")), None);
    }

    #[test]
    fn names_cannot_be_paths_or_options() {
        assert!(is_name("my-agent_2"));
        for name in ["", "..", "a/b", "-x", "a b"] {
            assert!(!is_name(name), "{name}");
        }
    }
}

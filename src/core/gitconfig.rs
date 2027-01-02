//! What git's config leads to: other config, hooks, and programs that git runs by itself.

/// The settings of `git config -z --list`. One without a value leads nowhere.
pub fn settings(list: &str) -> impl Iterator<Item = (&str, &str)> {
    list.split('\0').filter_map(|setting| setting.split_once('\n'))
}

#[derive(Debug, PartialEq)]
pub enum Lead {
    /// A file of more config.
    Config(String),
    /// A folder of hooks, or of what git puts in new repositories.
    Folder(String),
    /// A command, of which these words could be files.
    Command(Vec<String>),
}

/// The last part of the names of settings that hold a command. In which section it is does
/// not matter: a word that names no file of the project changes nothing.
const COMMANDS: &[&str] = &[
    "alternaterefscommand",
    "askpass",
    "clean",
    "cmd",
    "command",
    "defaultkeycommand",
    "difffilter",
    "driver",
    "editor",
    "external",
    "fsmonitor",
    "gitproxy",
    "helper",
    "packobjectshook",
    "pager",
    "process",
    "program",
    "receivepack",
    "smudge",
    "sshcommand",
    "textconv",
    "update",
    "uploadpack",
];

/// Where a setting leads, if it is one that leads somewhere. Git writes the section and the
/// last part of a name in lower case.
pub fn lead(name: &str, value: &str) -> Option<Lead> {
    let (section, _) = name.split_once('.')?;
    let (_, last) = name.rsplit_once('.')?;
    // Newer versions of git take a path that may be missing this way.
    let path = value.strip_prefix(":(optional)").unwrap_or(value);
    match (section, last) {
        // An empty path turns hooks off.
        ("include" | "includeif", "path") | ("core", "hookspath") | ("init", "templatedir")
            if path.is_empty() =>
        {
            None
        }
        ("include" | "includeif", "path") => Some(Lead::Config(path.into())),
        ("core", "hookspath") | ("init", "templatedir") => Some(Lead::Folder(path.into())),
        // An alias runs only when the user types it, like a script of the project.
        ("alias", _) => None,
        _ if section == "pager" || COMMANDS.contains(&last) => {
            let mut found = Vec::new();
            words(value, &mut found);
            Some(Lead::Command(found))
        }
        _ => None,
    }
}

/// What ends a word in a shell, and quotes.
const SPECIAL: &str = "!;|&()<>=`'\"";

/// The words of a shell command, also those of a command in quotes. It does not have to be
/// exact: it finds files that are named as they are, not those that a shell would work out.
fn words(command: &str, found: &mut Vec<String>) {
    let mut word = String::new();
    let mut quote = None;
    let mut letters = command.chars();
    loop {
        let letter = letters.next();
        match (letter, quote) {
            (Some('\\'), None | Some('"')) => word.extend(letters.next()),
            (Some(c), Some(open)) if c == open => quote = None,
            (Some(c), Some(_)) => word.push(c),
            (Some(c @ ('"' | '\'')), None) => quote = Some(c),
            (Some(c), None) if !c.is_whitespace() && !SPECIAL.contains(c) => word.push(c),
            _ => {
                let word = std::mem::take(&mut word);
                // What was in quotes can be a command too. It is shorter without them, so
                // this ends.
                let plain = |c: char| !c.is_whitespace() && !SPECIAL.contains(c) && c != '\\';
                if !word.chars().all(plain) && word.len() < command.len() {
                    words(&word, found);
                }
                if !word.is_empty() {
                    found.push(word);
                }
            }
        }
        if letter.is_none() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_settings_that_lead_somewhere() {
        let config = |path: &str| Some(Lead::Config(path.into()));
        let folder = |path: &str| Some(Lead::Folder(path.into()));
        let command =
            |words: &[&str]| Some(Lead::Command(words.iter().map(|w| w.to_string()).collect()));
        for (name, value, expected) in [
            ("include.path", "../a b", config("../a b")),
            ("include.path", "", None),
            ("includeif.gitdir:~/x.y/.path", "a", config("a")),
            ("core.hookspath", ".husky", folder(".husky")),
            ("core.hookspath", ":(optional)x", folder("x")),
            ("core.hookspath", "", None),
            ("init.templatedir", "t", folder("t")),
            ("submodule.x.path", "a", None),
            ("user.name", "./a", None),
            ("alias.clean", "!./a", None),
            ("pager.log", "./a", command(&["./a"])),
            ("filter.a.b.clean", "sh ./a %f", command(&["sh", "./a", "%f"])),
            ("submodule.x.update", "!./a", command(&["./a"])),
        ] {
            assert_eq!(lead(name, value), expected, "{name} {value}");
        }
        assert_eq!(
            settings("a.b\n1\n2\0c.d\0e.f\n\0").collect::<Vec<_>>(),
            [("a.b", "1\n2"), ("e.f", "")]
        );
    }

    /// Each way to write a path in a command, in each place in it.
    #[test]
    fn finds_a_path_however_it_is_quoted() {
        for path in ["./a", "a/b.sh", "/x/my tools/a", "it's/a", "a\"b/c", "a\\b/c", "ü/a"] {
            let single = format!("'{}'", path.replace('\'', "'\\''"));
            let double = format!("\"{}\"", path.replace('\\', "\\\\").replace('"', "\\\""));
            let bare: String = path
                .chars()
                .flat_map(|c| [" '\"\\".contains(c).then_some('\\'), Some(c)])
                .flatten()
                .collect();
            for written in [single, double, bare] {
                let nested = format!("sh -c '{}' -", written.replace('\'', "'\\''"));
                for command in [
                    written.clone(),
                    format!("!{written} --x"),
                    format!("A=1 sh {written} %f"),
                    format!("cat|{written}>out;true"),
                    format!("x --config={written}"),
                    nested,
                ] {
                    let Some(Lead::Command(found)) = lead("diff.external", &command) else {
                        panic!("{command}");
                    };
                    assert!(found.iter().any(|word| word == path), "{command}: {found:?}");
                }
            }
        }
    }
}
